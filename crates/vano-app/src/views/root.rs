//! [`AppView`], the window's root view: the title bar, the current screen (Home, Scanning,
//! Results), the status bar, the toast, and the state that flows between them.
//!
//! The scan runs on `vano-scan`'s own threads. While it runs, one task polls it ten times a
//! second (progress, the folders that finished, the live recommendations) and notifies; when it
//! is done nothing polls any more, so an idle window does no work.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::*;
use gpui_kit::prelude::*;
use gpui_kit::*;
use vano_core::{NodeId, ROOT, Tree};
use vano_rules::{Context as RulesContext, LiveRules, Recommendation, Status};
use vano_scan::{DiskUsage, Progress, ScanHandle, ScanOptions};

use crate::actions::{
    ChooseFolder, CloseDetail, OpenSettings, OpenShortcuts, StartScan, ZoomForward, ZoomOut,
};
use crate::state::about::AboutInfo;
use crate::state::debug_open::DebugOpenTarget;
use crate::state::motion::{LIVE_SPRING, Motion, SPRING};
use crate::state::recents::{self, Recent};
use crate::state::results::Results;
use crate::state::settings::{LiveView, Settings, SettingsCategory};
use crate::state::target::{Target, TargetKind};
use crate::state::treemap::TileKey;
use crate::state::update::UpdateState;
use crate::state::{AppState, delete, format, trash};
use crate::theme::PaletteExt;

use super::settings::SettingsSelects;
use super::treemap_view::TileView;

/// How often a running scan is polled.
const POLL_INTERVAL: Duration = Duration::from_millis(100);
/// How long the toast stays.
const TOAST_DURATION: Duration = Duration::from_secs(8);

/// The screen the window shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Home,
    Scanning,
    Results,
}

/// How the explorer colors its tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorBy {
    #[default]
    Category,
    Cleanup,
}

/// What the right panel of the results shows instead of the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detail {
    Rec(&'static str),
    Node(NodeId),
}

/// A running (or just finished) scan.
pub struct ScanSession {
    pub target: Target,
    pub handle: Arc<ScanHandle>,
    pub progress: Progress,
    /// Bytes the scan is expected to count, for the percentage: the disk's used space, or the
    /// previous scan of the same folder.
    pub estimate: Option<u64>,
    pub rules: LiveRules,
    pub found: Vec<Recommendation>,
    /// Status of every node a found recommendation covers, for the live tile colors.
    pub found_status: HashMap<NodeId, Status>,
    /// Bumped on every poll, so the live views lay out again.
    pub generation: u64,
    /// The finished tree, once the scan is done and before the results take it.
    pub tree: Option<Arc<Tree>>,
    pub finished: bool,
    _poll: Task<()>,
}

impl ScanSession {
    /// Runs `f` with the live tree, or the finished one.
    pub fn with_tree<R>(&self, f: impl FnOnce(&Tree) -> R) -> R {
        match &self.tree {
            Some(tree) => f(tree),
            None => self.handle.read_tree(f),
        }
    }

    /// The fraction done, when there is an estimate.
    pub fn fraction(&self) -> Option<f32> {
        if self.finished {
            return Some(1.0);
        }
        let estimate = self.estimate.filter(|e| *e > 0)?;
        Some((self.progress.bytes as f64 / estimate as f64).min(0.99) as f32)
    }
}

/// The treemap's animation state, shared by the live view and the explorer.
pub struct TreemapState {
    pub motion: Motion<TileKey, TileView>,
    /// The size of the area the tiles fill, measured while painting.
    pub bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// What the current layout was computed for: area size, focus, data generation.
    pub laid_out: Option<(gpui_kit::Size<Pixels>, NodeId, u64)>,
    /// A zoom waiting for the next layout to animate from.
    pub pending: Option<Transition>,
    pub last_frame: Option<Instant>,
    /// When the running animation started and how many frames it drew, for the debug log.
    pub animation: Option<(Instant, u32)>,
}

impl TreemapState {
    pub fn new() -> Self {
        Self {
            motion: Motion::new(SPRING),
            bounds: Rc::new(Cell::new(None)),
            laid_out: None,
            pending: None,
            last_frame: None,
            animation: None,
        }
    }
}

/// How the next layout of the explorer moves from the previous one.
#[derive(Debug, Clone, Copy)]
pub enum Transition {
    /// Zoomed into the node whose tile was at this rectangle.
    In(vano_core::treemap::Rect),
    /// Zoomed out of `child`: the old tiles shrink into its new tile.
    Out(NodeId),
}

/// The explorer of the results screen.
pub struct Explorer {
    pub focus: NodeId,
    /// Treemap, Rings or Ranking, like the live view of the scan.
    pub view: LiveView,
    /// What the rings or the ranking last showed: focus, generation and view.
    pub views_key: Option<(NodeId, u64, LiveView)>,
    pub color_by: ColorBy,
    pub treemap: TreemapState,
    /// Bumped when the tree changes (items moved to the Trash or put back).
    pub generation: u64,
    /// The folders zoomed out of, the next one to go back into last (the mouse forward
    /// button). Opening any other folder clears it.
    pub forward: Vec<NodeId>,
}

/// A batch of items moved to the Trash (kept for Undo) or deleted for good.
#[derive(Debug, Clone)]
pub struct TrashBatch {
    pub nodes: Vec<NodeId>,
    pub paths: Vec<PathBuf>,
    pub size: u64,
    pub count: usize,
    pub at: i64,
}

/// An item of a batch that could not be moved, for the report.
#[derive(Debug, Clone)]
pub struct LeftItem {
    pub name: String,
    pub path: String,
    pub size: u64,
    pub reason: String,
}

/// How a batch that failed in part, or was stopped, ended.
#[derive(Debug, Clone)]
pub struct TrashReport {
    /// Items moved, and their bytes.
    pub moved: usize,
    pub freed: u64,
    /// Items in the batch.
    pub total: usize,
    pub left: Vec<LeftItem>,
    pub undo: Option<TrashBatch>,
    pub mode: trash::DeleteMode,
}

/// The toast at the bottom of the window.
pub struct Toast {
    pub text: SharedString,
    pub undo: Option<TrashBatch>,
    pub error: bool,
    _hide: Task<()>,
}

/// What the confirmation dialog would move.
#[derive(Debug, Clone)]
pub struct TrashRequest {
    pub rules: Vec<&'static str>,
    pub nodes: Vec<NodeId>,
}

/// The window's root view.
pub struct AppView {
    pub(crate) state: AppState,
    pub(crate) screen: Screen,
    /// The place the next scan reads, picked on the home screen.
    pub(crate) target: Target,
    pub(crate) recents: Vec<Recent>,
    pub(crate) disk: Option<DiskUsage>,
    pub(crate) scan: Option<ScanSession>,
    pub(crate) results: Option<Results>,
    pub(crate) explorer: Explorer,
    pub(crate) detail: Option<Detail>,
    pub(crate) live_view: LiveView,
    pub(crate) live_treemap: TreemapState,
    pub(crate) ranking: Motion<NodeId, super::live_views::RankRow>,
    pub(crate) ring: super::live_views::RingState,
    pub(crate) toast: Option<Toast>,
    pub(crate) trashing: bool,
    /// The batch running in the confirmation, moved to the Trash or deleted for good.
    pub(crate) trash_progress: Option<Arc<trash::TrashProgress>>,
    /// What the confirmation offers first: the last choice of this session.
    pub(crate) delete_mode: trash::DeleteMode,
    /// Why the confirmation is still open after a batch: where a permanent deletion stopped.
    pub(crate) batch_note: Option<String>,
    pub(crate) settings_category: SettingsCategory,
    pub(crate) settings_selects: Option<SettingsSelects>,
    pub(crate) about_info: AboutInfo,
    pub(crate) rules_ctx: RulesContext,
    pub(crate) home: Option<PathBuf>,
    /// The connected disks, the system one first, read in the background when the home screen
    /// shows or the window gets the focus.
    pub(crate) drives: Vec<vano_system::Drive>,
    /// The WSL 2 distributions (Windows only), read with the disks.
    pub(crate) distros: Vec<vano_system::wsl::Distro>,
    focus_handle: FocusHandle,
    _evaluation: Option<Task<()>>,
    _places: Option<Task<()>>,
}

impl AppView {
    pub fn new(
        settings: Settings,
        debug: Option<DebugOpenTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        // The modal backdrop is painted from `has_active_dialog`, which no event of this view
        // reports: re-rendering when the focus leaves for a dialog and comes back keeps it in step.
        cx.on_focus_out(&focus_handle, window, |_, _, _, cx| cx.notify())
            .detach();
        cx.on_focus_in(&focus_handle, window, |_, _, cx| cx.notify())
            .detach();
        cx.on_focus_lost(window, |view, window, cx| {
            if !window.has_active_dialog(cx) {
                view.focus_handle.focus(window, cx);
                cx.defer_in(window, |_, window, _| window.refresh());
            }
        })
        .detach();
        focus_handle.focus(window, cx);

        let target = Target::home().unwrap_or_else(Target::disk);
        let live_view = settings.live_view;
        let mut view = Self {
            state: AppState {
                settings,
                update: UpdateState::default(),
            },
            screen: Screen::Home,
            target,
            recents: recents::load(),
            disk: vano_scan::root_filesystem_usage(&crate::state::target::system_root()),
            scan: None,
            results: None,
            explorer: Explorer {
                focus: ROOT,
                view: live_view,
                views_key: None,
                color_by: ColorBy::Category,
                treemap: TreemapState::new(),
                generation: 0,
                forward: Vec::new(),
            },
            detail: None,
            live_view,
            live_treemap: TreemapState::new(),
            ranking: Motion::new(LIVE_SPRING),
            ring: Default::default(),
            toast: None,
            trashing: false,
            trash_progress: None,
            delete_mode: trash::DeleteMode::default(),
            batch_note: None,
            settings_category: SettingsCategory::default(),
            settings_selects: None,
            about_info: AboutInfo::detect(),
            rules_ctx: RulesContext::current(),
            home: dirs::home_dir(),
            drives: Vec::new(),
            distros: Vec::new(),
            focus_handle,
            _evaluation: None,
            _places: None,
        };
        // Disks come and go: read them again whenever the window comes back to the front.
        cx.observe_window_activation(window, |view, window, cx| {
            if window.is_window_active() && view.screen == Screen::Home {
                view.refresh_places(cx);
            }
        })
        .detach();
        view.refresh_places(cx);
        view.live_treemap.motion.set_spring(LIVE_SPRING);
        view.schedule_startup_update_check(cx);
        view.prune_saved_scans(cx);
        if let Some(debug) = debug {
            view.apply_debug_open(debug, window, cx);
        }
        view
    }

    fn apply_debug_open(
        &mut self,
        debug: DebugOpenTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match debug {
            DebugOpenTarget::Settings(category) => {
                self.settings_category = category;
                cx.defer_in(window, |view, window, cx| view.open_settings(window, cx));
            }
            DebugOpenTarget::ScanHome => self.start_scan(cx),
            DebugOpenTarget::Scan(path) => {
                self.target = Target::folder(path);
                self.start_scan(cx);
            }
            DebugOpenTarget::Results => {
                if let Some(recent) = self.recents.first().cloned() {
                    self.open_recent(recent, cx);
                }
            }
        }
    }

    /// Strings cached outside `render`: none so far, the views rebuild every text each frame.
    pub(crate) fn relocalize(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {}

    /// Whether files are being moved to the Trash or put back right now.
    pub(crate) fn trash_job_running(&self) -> bool {
        self.trashing
    }

    /// Reads the disks and the WSL distributions again, in the background: `wsl.exe` takes tens
    /// of milliseconds. Never on a timer, see the performance rules.
    pub(crate) fn refresh_places(&mut self, cx: &mut Context<Self>) {
        let job = cx
            .background_executor()
            .spawn(async move { (vano_system::list_drives(), vano_system::wsl::list_distros()) });
        self._places = Some(cx.spawn(async move |view, cx| {
            let (drives, distros) = job.await;
            let _ = view.update(cx, |view, cx| {
                if view.drives != drives || view.distros != distros {
                    log::debug!(
                        "places: {} disks, {} WSL distributions",
                        drives.len(),
                        distros.len()
                    );
                    view.drives = drives;
                    view.distros = distros;
                    cx.notify();
                }
            });
        }));
    }

    /// The rules context of a scan of `target`: a WSL distribution is a Linux system with its
    /// own home folder.
    pub(crate) fn rules_ctx_for(&self, target: &Target) -> RulesContext {
        if target.kind == TargetKind::Wsl {
            RulesContext {
                home: target.home.clone(),
                os: vano_rules::Os::Linux,
                ..self.rules_ctx.clone()
            }
        } else {
            self.rules_ctx.clone()
        }
    }

    /// What the next deletion does: the Recycle Bin cannot take the files of a WSL distribution,
    /// so there it is always for good.
    pub(crate) fn effective_delete_mode(&self) -> trash::DeleteMode {
        match &self.results {
            Some(results) if results.target.kind == TargetKind::Wsl => trash::DeleteMode::Permanent,
            _ => self.delete_mode,
        }
    }

    /// Picks what the next scan reads.
    pub(crate) fn set_target(&mut self, target: Target, cx: &mut Context<Self>) {
        self.target = target;
        cx.notify();
    }

    /// Opens the system folder picker and selects the folder chosen, scanning it right away when
    /// `scan` is set.
    pub(crate) fn choose_folder(&mut self, scan: bool, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |view, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = view.update(cx, |view, cx| {
                view.set_target(Target::folder(path), cx);
                if scan {
                    view.start_scan(cx);
                }
            });
        })
        .detach();
    }

    /// Starts scanning [`Self::target`].
    pub(crate) fn start_scan(&mut self, cx: &mut Context<Self>) {
        if self.trashing {
            return;
        }
        let target = self.target.clone();
        log::info!("scan started: {}", target.path.display());
        let handle = Arc::new(match target.kind {
            TargetKind::Wsl => start_wsl_scan(target.label()),
            _ => vano_scan::start(ScanOptions::new(target.path.clone())),
        });
        let distro_used = (target.kind == TargetKind::Wsl)
            .then(|| {
                self.distros
                    .iter()
                    .find(|distro| Some(&distro.name) == target.name.as_ref())
                    .and_then(|distro| distro.used_inside)
            })
            .flatten();
        let drive_used = (target.kind == TargetKind::Drive)
            .then(|| {
                self.drives
                    .iter()
                    .find(|drive| drive.mount_point == target.path)
                    .map(vano_system::Drive::used)
            })
            .flatten();
        let estimate = match target.kind {
            TargetKind::Disk => self.disk.map(|usage| usage.used()),
            _ if distro_used.or(drive_used).is_some() => distro_used.or(drive_used),
            _ => self
                .recents
                .iter()
                .find(|recent| recent.target.path == target.path)
                .map(|recent| recent.size),
        };
        let poll = cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(POLL_INTERVAL).await;
                let done = view
                    .update(cx, |view, cx| view.poll_scan(cx))
                    .unwrap_or(true);
                if done {
                    break;
                }
            }
        });
        let rules = LiveRules::new(self.rules_ctx_for(&target));
        self.scan = Some(ScanSession {
            target,
            handle,
            progress: Progress {
                files: 0,
                dirs: 0,
                bytes: 0,
                errors: 0,
                elapsed: Duration::ZERO,
                current: None,
                finished: false,
                cancelled: false,
            },
            estimate,
            rules,
            found: Vec::new(),
            found_status: HashMap::new(),
            generation: 0,
            tree: None,
            finished: false,
            _poll: poll,
        });
        self.live_treemap.motion.clear();
        self.live_treemap.laid_out = None;
        self.ranking.clear();
        self.ring = Default::default();
        self.live_view = self.state.settings.live_view;
        self.detail = None;
        self.screen = Screen::Scanning;
        self._evaluation = None;
        cx.notify();
    }

    /// One poll of the running scan. Returns whether polling should stop.
    fn poll_scan(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(session) = self.scan.as_mut() else {
            return true;
        };
        session.progress = session.handle.progress();
        let completed = session.handle.drain_completed();
        if !completed.is_empty() {
            let rules = &mut session.rules;
            session
                .handle
                .read_tree(|tree| rules.on_completed(tree, &completed));
            let found: Vec<Recommendation> = session
                .rules
                .found()
                .into_iter()
                .filter(|rec| rec.size >= crate::state::results::MIN_REC_SIZE)
                .collect();
            if found.len() != session.found.len() {
                session.found_status = found
                    .iter()
                    .flat_map(|rec| rec.nodes.iter().map(move |node| (*node, rec.status)))
                    .collect();
                session.found = found;
            }
        }
        session.generation += 1;
        let finished = session.handle.is_finished();
        if finished {
            self.finish_scan(cx);
        }
        cx.notify();
        finished
    }

    /// The scan is done: keep its tree, evaluate it in the background, save it, and open the
    /// results as soon as the rules are evaluated.
    fn finish_scan(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.scan.as_mut() else {
            return;
        };
        if session.progress.cancelled {
            let failure = session.handle.failure();
            let name = session.target.label();
            log::info!("scan cancelled");
            self.scan = None;
            self.screen = Screen::Home;
            if let Some(error) = failure {
                let text = rust_i18n::t!("toast.scan_failed", target = name, error = error);
                self.show_toast(text.into_owned(), None, true, cx);
            }
            return;
        }
        if session.target.kind == TargetKind::Wsl {
            session.target.home = session.handle.home().or(session.target.home.take());
        }
        let Some(tree) = session.handle.take_tree() else {
            return;
        };
        session.finished = true;
        let tree = Arc::new(tree);
        session.tree = Some(tree.clone());
        let progress = session.progress.clone();
        log::info!(
            "scan finished: {} files, {} dirs, {}, {} errors in {:.2} s",
            progress.files,
            progress.dirs,
            vano_core::size::format_plain(progress.bytes),
            progress.errors,
            progress.elapsed.as_secs_f64(),
        );
        let target = session.target.clone();
        let ctx = self.rules_ctx_for(&target);
        let started = Instant::now();
        let evaluate = cx.background_executor().spawn({
            let tree = tree.clone();
            async move {
                let categories = vano_rules::categorize(&tree, &ctx);
                let recs = vano_rules::evaluate(&tree, &ctx);
                (categories, recs)
            }
        });
        let task = cx.spawn(async move |view, cx| {
            let (categories, recs) = evaluate.await;
            log::debug!("rules evaluated in {:?}", started.elapsed());
            let _ = view.update(cx, |view, cx| {
                view.show_scan_results(target, categories, recs, progress, cx);
            });
        });
        self._evaluation = Some(task);
        let _ = tree;
    }

    /// Builds the results of the finished scan and switches to them.
    fn show_scan_results(
        &mut self,
        target: Target,
        categories: Vec<vano_core::Category>,
        recs: Vec<Recommendation>,
        progress: Progress,
        cx: &mut Context<Self>,
    ) {
        let Some(session) = self.scan.take() else {
            return;
        };
        let Some(tree) = session.tree else {
            return;
        };
        let tree = Arc::try_unwrap(tree).unwrap_or_else(|shared| (*shared).clone());
        let scanned_at = format::now();
        let seconds = progress.elapsed.as_secs_f64();
        let recent = Recent {
            target: target.clone(),
            size: tree.node(ROOT).size,
            files: u64::from(tree.node(ROOT).files),
            scanned_at,
            seconds,
            cache: recents::cache_name(&target),
        };
        // Saving the tree runs in the background: a few tens of milliseconds for millions of
        // nodes, but never on the UI thread.
        if let Some(path) = recent.cache_path() {
            let bytes = vano_core::persist::encode(&tree);
            cx.background_executor()
                .spawn(async move {
                    if let Some(parent) = path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    if let Err(error) = std::fs::write(&path, bytes) {
                        log::warn!("could not save the scan to {}: {error}", path.display());
                    }
                })
                .detach();
        }
        self.recents = recents::record(recent);
        self.prune_saved_scans(cx);
        self.results = Some(Results::with(target, tree, categories, recs, seconds));
        self.open_results_screen(cx);
    }

    fn open_results_screen(&mut self, cx: &mut Context<Self>) {
        self.explorer.focus = ROOT;
        self.explorer.forward.clear();
        // The results keep the view the scan was showing.
        self.explorer.view = self.live_view;
        self.explorer.views_key = None;
        self.explorer.generation += 1;
        self.explorer.treemap.laid_out = None;
        self.explorer.treemap.pending = None;
        // The explorer starts from where the live treemap left its tiles, so the results grow
        // out of the scan instead of popping in.
        self.explorer.treemap.motion =
            std::mem::replace(&mut self.live_treemap.motion, Motion::new(LIVE_SPRING));
        self.explorer.treemap.motion.set_spring(SPRING);
        // Same area as the live treemap, so the first frame of the results is already laid out
        // for it, with the results' data.
        if self.explorer.treemap.bounds.get().is_none() {
            self.explorer
                .treemap
                .bounds
                .set(self.live_treemap.bounds.get());
        }
        self.detail = None;
        self.screen = Screen::Results;
        self.disk =
            vano_scan::root_filesystem_usage(&crate::state::target::system_root()).or(self.disk);
        cx.notify();
    }

    /// Opens a remembered scan from its saved tree, or scans again when the tree is gone.
    pub(crate) fn open_recent(&mut self, recent: Recent, cx: &mut Context<Self>) {
        let Some(path) = recent.cache_path() else {
            self.target = recent.target;
            self.start_scan(cx);
            return;
        };
        let ctx = self.rules_ctx_for(&recent.target);
        let load = cx.background_executor().spawn(async move {
            let tree = vano_scan::cache::load(&path).ok()?;
            let categories = vano_rules::categorize(&tree, &ctx);
            let recs = vano_rules::evaluate(&tree, &ctx);
            Some((tree, categories, recs))
        });
        cx.spawn(async move |view, cx| {
            let loaded = load.await;
            let _ = view.update(cx, |view, cx| match loaded {
                Some((tree, categories, recs)) => {
                    view.target = recent.target.clone();
                    view.results = Some(Results::with(
                        recent.target,
                        tree,
                        categories,
                        recs,
                        recent.seconds,
                    ));
                    view.explorer.treemap.motion.clear();
                    view.open_results_screen(cx);
                }
                None => {
                    view.target = recent.target;
                    view.start_scan(cx);
                }
            });
        })
        .detach();
    }

    /// Removes a scan from the recent list and deletes its saved tree. The scanned folder is
    /// not touched.
    pub(crate) fn forget_recent(&mut self, recent: &Recent, cx: &mut Context<Self>) {
        self.recents = recents::forget(&recent.target);
        self.prune_saved_scans(cx);
        cx.notify();
    }

    /// Removes the saved trees of the scans no longer in the recent list, in the background.
    fn prune_saved_scans(&self, cx: &mut Context<Self>) {
        let keep: Vec<String> = self
            .recents
            .iter()
            .map(|recent| recent.cache.clone())
            .collect();
        cx.background_executor()
            .spawn(async move { recents::prune_scans(&keep) })
            .detach();
    }

    /// Stops the running scan and goes back home.
    pub(crate) fn cancel_scan(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.scan.take() {
            session.handle.cancel();
        }
        self._evaluation = None;
        self.screen = Screen::Home;
        cx.notify();
    }

    pub(crate) fn go_home(&mut self, cx: &mut Context<Self>) {
        if self.screen == Screen::Scanning {
            self.cancel_scan(cx);
        } else {
            self.screen = Screen::Home;
            self.detail = None;
            cx.notify();
        }
        self.refresh_places(cx);
    }

    /// Shows a short message at the bottom of the window.
    pub(crate) fn show_toast(
        &mut self,
        text: impl Into<SharedString>,
        undo: Option<TrashBatch>,
        error: bool,
        cx: &mut Context<Self>,
    ) {
        let hide = cx.spawn(async move |view, cx| {
            cx.background_executor().timer(TOAST_DURATION).await;
            let _ = view.update(cx, |view, cx| {
                view.toast = None;
                cx.notify();
            });
        });
        self.toast = Some(Toast {
            text: text.into(),
            undo,
            error,
            _hide: hide,
        });
        cx.notify();
    }

    pub(crate) fn close_toast(&mut self, cx: &mut Context<Self>) {
        self.toast = None;
        cx.notify();
    }

    /// Moves what `request` names to the Trash or deletes it for good, as the confirmation
    /// chose, in the background. The confirmation stays open during the batch. Returns whether a
    /// batch started.
    pub(crate) fn trash(
        &mut self,
        request: TrashRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(results) = self.results.as_ref() else {
            return false;
        };
        if self.trashing {
            return false;
        }
        let mut nodes: Vec<NodeId> = request
            .rules
            .iter()
            .filter_map(|rule| results.rec(rule))
            .flat_map(|rec| rec.nodes.iter().copied())
            .chain(request.nodes.iter().copied())
            .filter(|node| *node != ROOT && !results.tree.is_removed(*node))
            .collect();
        nodes.sort_unstable();
        nodes.dedup();
        // A node inside another one of the batch goes with its ancestor.
        let all = nodes.clone();
        nodes.retain(|node| {
            !all.iter()
                .any(|other| other != node && results.tree.is_within(*node, *other))
        });
        if nodes.is_empty() {
            return false;
        }
        let paths: Vec<PathBuf> = nodes.iter().map(|node| results.node_path(*node)).collect();
        // Inside a WSL distribution the paths are its own, built from the names in the tree.
        let wsl = (results.target.kind == TargetKind::Wsl).then(|| {
            let linux: Vec<String> = nodes
                .iter()
                .map(|node| vano_system::wsl::linux_path(&results.tree, *node))
                .collect();
            (results.target.label(), linux)
        });
        let sizes: Vec<u64> = nodes
            .iter()
            .map(|node| results.tree.node(*node).size)
            .collect();
        let size: u64 = sizes.iter().sum();
        let count = request.rules.len() + request.nodes.len();
        let files = nodes
            .iter()
            .map(|node| u64::from(results.tree.node(*node).files))
            .sum();
        let mode = self.effective_delete_mode();
        let progress = Arc::new(trash::TrashProgress::new(mode, paths.len(), files, size));
        // Permanent deletion looks at the tree once more if it ends early: a copy, so the job
        // needs nothing from the view. The tree is one flat buffer, so this is quick. Not inside
        // a WSL distribution, whose paths Windows cannot look at quickly.
        let tree =
            (mode == trash::DeleteMode::Permanent && wsl.is_none()).then(|| results.tree.clone());
        self.batch_note = None;
        self.trashing = true;
        self.trash_progress = Some(progress.clone());
        cx.notify();
        let at = trash::now();
        let job_nodes = nodes.clone();
        let batch = TrashBatch {
            nodes,
            paths: paths.clone(),
            size,
            count,
            at,
        };
        log::info!("{mode:?}: {} items ({} bytes)", paths.len(), size);
        let shared = progress.clone();
        let job = cx.background_executor().spawn(async move {
            let outcome = match (mode, wsl) {
                (_, Some((distro, linux))) => crate::state::wsl::delete(&distro, &linux, &shared),
                (trash::DeleteMode::Trash, None) => {
                    trash::move_each(&paths, &shared.cancel, |index| {
                        shared.done.fetch_add(1, Ordering::Relaxed);
                        shared.bytes.fetch_add(sizes[index], Ordering::Relaxed);
                    })
                }
                (trash::DeleteMode::Permanent, None) => delete::delete_each(&paths, &shared),
            };
            // What is already gone of the items that were not finished.
            let gone: Vec<NodeId> = tree.map_or_else(Vec::new, |tree| {
                outcome
                    .failed
                    .iter()
                    .map(|(index, _)| *index)
                    .chain(outcome.partial.iter().copied())
                    .flat_map(|index| delete::gone_under(&tree, job_nodes[index]))
                    .collect()
            });
            shared.finished.store(true, Ordering::Relaxed);
            (outcome, gone)
        });
        cx.spawn_in(window, async move |view, cx| {
            // Repaint the confirmation's progress while the job runs, a few times a second.
            while !progress.finished.load(Ordering::Relaxed) {
                cx.background_executor().timer(POLL_INTERVAL).await;
                if view.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
            let (outcome, gone) = job.await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.finish_trash(batch, outcome, gone, window, cx);
            });
        })
        .detach();
        true
    }

    /// Stops the running batch before its next item, or its next file when deleting for good.
    pub(crate) fn cancel_trash(&mut self, cx: &mut Context<Self>) {
        if let Some(progress) = &self.trash_progress {
            progress.cancel.store(true, Ordering::Relaxed);
            cx.notify();
        }
    }

    fn finish_trash(
        &mut self,
        batch: TrashBatch,
        outcome: trash::Outcome,
        gone: Vec<NodeId>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.trashing = false;
        let progress = self.trash_progress.take();
        let mode = progress
            .as_ref()
            .map_or(trash::DeleteMode::Trash, |progress| progress.mode);
        let fraction = progress.map_or(0.0, |progress| progress.fraction());
        let home = self.home.clone();
        let Some(results) = self.results.as_mut() else {
            window.close_dialog(cx);
            return;
        };
        for (index, error) in &outcome.failed {
            log::warn!(
                "{mode:?}: could not remove {}: {error:?}",
                batch.paths[*index].display()
            );
        }
        let total = batch.nodes.len();
        let (batch_nodes, batch_paths) = (batch.nodes.clone(), batch.paths.clone());
        // Only what left its place: everything else stays in the tree.
        let complete = outcome.moved.len() == batch.nodes.len();
        let moved = if complete {
            batch
        } else {
            let nodes: Vec<NodeId> = outcome
                .moved
                .iter()
                .map(|index| batch.nodes[*index])
                .collect();
            TrashBatch {
                size: nodes.iter().map(|node| results.tree.node(*node).size).sum(),
                count: nodes.len(),
                paths: outcome
                    .moved
                    .iter()
                    .map(|index| batch.paths[*index].clone())
                    .collect(),
                nodes,
                at: batch.at,
            }
        };
        // Measured before they leave the tree.
        let gone_size: u64 = gone.iter().map(|node| results.tree.node(*node).size).sum();
        if !moved.nodes.is_empty() || !gone.is_empty() {
            results.mark_trashed(&gone);
            if mode == trash::DeleteMode::Permanent {
                results.mark_trashed(&moved.nodes);
            } else {
                results.mark_in_trash(&moved.nodes);
            }
            self.explorer.generation += 1;
            if let Some(Detail::Node(node)) = self.detail
                && results.tree.is_removed(node)
            {
                self.detail = None;
            }
            if let Some(Detail::Rec(rule)) = self.detail
                && results.removed.contains(rule)
            {
                self.detail = None;
            }
            // Zoomed into something that is gone: back to the nearest folder still there.
            while self.explorer.focus != ROOT && results.tree.is_removed(self.explorer.focus) {
                self.explorer.focus = results.tree.node(self.explorer.focus).parent;
            }
            // Read again rather than added: the Trash is on the same disk, so its space only
            // comes back when the user empties it.
            results.fs = crate::state::results::read_fs(&results.target);
            self.disk = vano_scan::root_filesystem_usage(&crate::state::target::system_root());
        }
        // Read after the marks above: a failed item shows what is really left of it.
        let left: Vec<LeftItem> = outcome
            .failed
            .iter()
            .map(|(index, error)| LeftItem {
                name: results.tree.display_name(batch_nodes[*index]),
                path: format::short_path(&batch_paths[*index], home.as_deref()),
                size: results.tree.node(batch_nodes[*index]).size,
                reason: match error {
                    trash::TrashError::Refused => rust_i18n::t!("report.refused").into_owned(),
                    trash::TrashError::OtherFileSystem => {
                        rust_i18n::t!("report.other_file_system").into_owned()
                    }
                    trash::TrashError::ReadOnlyFolder => {
                        rust_i18n::t!(trash::trash_key!("report.read_only")).into_owned()
                    }
                    trash::TrashError::Os(text) => text.clone(),
                },
            })
            .collect();
        let (count, items) = (moved.count, moved.nodes.len());
        let freed = moved.size + gone_size;
        let permanent = mode == trash::DeleteMode::Permanent;
        let undo = (!permanent && trash::can_restore() && items > 0).then_some(moved);
        if permanent && outcome.cancelled && left.is_empty() {
            // Stays open: what is left can still be deleted, or the dialog cancelled.
            self.batch_note = Some(
                rust_i18n::t!(
                    "confirm.stopped",
                    pct = format::count((fraction * 100.0).round() as u64)
                )
                .into_owned(),
            );
            cx.notify();
            return;
        }
        window.close_dialog(cx);
        if left.is_empty() && !outcome.cancelled {
            // Only a deletion frees the space: the Trash holds it until it is emptied.
            let text = if permanent {
                format!(
                    "{} \u{b7} {}",
                    format::counted("toast.deleted", count as u64),
                    rust_i18n::t!("toast.freed", size = format::size(freed)),
                )
            } else {
                format!(
                    "{} \u{b7} {}",
                    format::counted(trash::trash_key!("toast.moved"), count as u64),
                    rust_i18n::t!(
                        trash::trash_key!("toast.in_trash"),
                        size = format::size(freed)
                    ),
                )
            };
            self.show_toast(text, undo, false, cx);
        } else {
            // Something needs explaining: what moved, what stayed and why.
            let report = TrashReport {
                moved: items,
                freed,
                total,
                left,
                undo,
                mode,
            };
            self.open_trash_report(report, window, cx);
        }
        cx.notify();
    }

    /// The toast's Undo: puts the last batch back from the Trash.
    pub(crate) fn undo_trash(&mut self, cx: &mut Context<Self>) {
        let Some(batch) = self.toast.take().and_then(|toast| toast.undo) else {
            return;
        };
        self.restore(batch, cx);
    }

    /// Puts `batch` back from the Trash, in the background.
    pub(crate) fn restore(&mut self, batch: TrashBatch, cx: &mut Context<Self>) {
        if self.trashing {
            return;
        }
        self.trashing = true;
        cx.notify();
        let paths = batch.paths.clone();
        let since = batch.at;
        let job = cx
            .background_executor()
            .spawn(async move { trash::restore(&paths, since) });
        cx.spawn(async move |view, cx| {
            let outcome = job.await;
            let _ = view.update(cx, |view, cx| {
                view.trashing = false;
                match outcome {
                    Ok(()) => {
                        if let Some(results) = view.results.as_mut() {
                            results.mark_restored(&batch.nodes);
                        }
                        if let Some(results) = view.results.as_mut() {
                            results.fs = crate::state::results::read_fs(&results.target);
                        }
                        view.disk =
                            vano_scan::root_filesystem_usage(&crate::state::target::system_root());
                        view.explorer.generation += 1;
                        let text = format::counted("toast.restored", batch.count as u64);
                        view.show_toast(text, None, false, cx);
                    }
                    Err(error) => {
                        log::warn!("could not restore from the Trash: {error}");
                        let text =
                            rust_i18n::t!("toast.restore_failed", error = error).into_owned();
                        view.show_toast(text, None, true, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn on_open_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
    }

    fn on_start_scan(&mut self, _: &StartScan, _window: &mut Window, cx: &mut Context<Self>) {
        if self.screen == Screen::Home {
            self.start_scan(cx);
        }
    }

    fn on_choose_folder(&mut self, _: &ChooseFolder, _: &mut Window, cx: &mut Context<Self>) {
        if self.screen == Screen::Home {
            self.choose_folder(false, cx);
        }
    }

    fn on_zoom_out(&mut self, _: &ZoomOut, _window: &mut Window, cx: &mut Context<Self>) {
        if self.screen == Screen::Results {
            self.zoom_out(cx);
        }
    }

    fn on_open_shortcuts(
        &mut self,
        _: &OpenShortcuts,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_shortcuts(window, cx);
    }

    /// Opens telaio's cheat sheet with Vano's shortcuts.
    pub(crate) fn open_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        telaio_ui::components::open_shortcuts_dialog(crate::state::shortcuts::groups(), window, cx);
    }

    fn on_zoom_forward(&mut self, _: &ZoomForward, _window: &mut Window, cx: &mut Context<Self>) {
        if self.screen == Screen::Results {
            self.zoom_forward(cx);
        }
    }

    fn on_close_detail(&mut self, _: &CloseDetail, _window: &mut Window, cx: &mut Context<Self>) {
        if self.detail.take().is_some() {
            cx.notify();
        } else if self.screen == Screen::Results && self.explorer.focus != ROOT {
            self.zoom_out(cx);
        }
    }

    /// Advances `treemap`'s springs to now and asks for another frame while they move.
    pub(crate) fn tick(treemap: &mut TreemapState, window: &mut Window, reduce_motion: bool) {
        let now = Instant::now();
        let dt = treemap
            .last_frame
            .map(|last| now.duration_since(last).as_secs_f32())
            .unwrap_or(1.0 / 60.0);
        if reduce_motion {
            treemap.motion.snap();
            treemap.last_frame = None;
            return;
        }
        if treemap.motion.step(dt) {
            treemap.last_frame = Some(now);
            let (start, frames) = treemap.animation.get_or_insert((now, 0));
            *frames += 1;
            let _ = start;
            window.request_animation_frame();
        } else {
            treemap.last_frame = None;
            if let Some((start, frames)) = treemap.animation.take() {
                let elapsed = now.duration_since(start);
                log::debug!(
                    "treemap animation: {frames} frames in {:.0} ms ({:.0} fps)",
                    elapsed.as_secs_f64() * 1000.0,
                    f64::from(frames) / elapsed.as_secs_f64().max(0.001),
                );
            }
        }
    }
}

impl Render for AppView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        log::trace!("render");
        let palette = cx.palette();
        let weak = cx.weak_entity();
        let title_bar = self.render_title_bar(weak, window, cx);
        let body = match self.screen {
            Screen::Home => self.render_home(window, cx),
            Screen::Scanning => self.render_scanning(window, cx),
            Screen::Results => self.render_results(window, cx),
        };
        let status_bar = self.render_status_bar(cx);
        let toast = self.render_toast(cx);

        v_flex()
            .size_full()
            .bg(palette.bg)
            .text_color(palette.fg)
            .font_family(cx.theme().font_family.clone())
            .key_context("Vano")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_open_settings))
            .on_action(cx.listener(Self::on_start_scan))
            .on_action(cx.listener(Self::on_choose_folder))
            .on_action(cx.listener(Self::on_zoom_out))
            .on_action(cx.listener(Self::on_zoom_forward))
            .on_action(cx.listener(Self::on_open_shortcuts))
            .child(navigation_buttons(cx.weak_entity()))
            .on_action(cx.listener(Self::on_close_detail))
            .child(title_bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(body)
                    .children(toast),
            )
            .child(status_bar)
            .when(window.has_active_dialog(cx), |this| {
                this.relative()
                    .child(div().absolute().inset_0().bg(palette.scrim))
            })
    }
}

/// Listens to the mouse back and forward buttons over the whole window. An element's own
/// `on_mouse_down` only fires while its hitbox is hovered, and the treemap tiles occlude the
/// explorer under them.
fn navigation_buttons(view: WeakEntity<AppView>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            let view = view.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                let MouseButton::Navigate(direction) = event.button else {
                    return;
                };
                if phase != DispatchPhase::Bubble || window.has_active_dialog(cx) {
                    return;
                }
                let _ = view.update(cx, |view, cx| {
                    if view.screen != Screen::Results {
                        return;
                    }
                    match direction {
                        NavigationDirection::Back => view.zoom_out(cx),
                        NavigationDirection::Forward => view.zoom_forward(cx),
                    }
                });
            });
        },
    )
    .absolute()
    .size_0()
}

/// A scan run inside the WSL distribution `name` by `vano-wsl`, see `vano_system::wsl`.
fn start_wsl_scan(name: String) -> ScanHandle {
    vano_scan::start_external(PathBuf::from("/"), move |scan| {
        let agent = vano_system::wsl::agent()
            .ok_or_else(|| format!("{} is missing", vano_system::wsl::AGENT))?;
        vano_system::wsl::scan(&name, &agent, scan)
    })
}
