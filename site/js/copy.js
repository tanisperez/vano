// Copy buttons on the command blocks of the download page. Shell prompts are not part of the
// command. Without the Clipboard API (an insecure context, an old browser) no button is added.
// The labels follow the page's language (the lang of <html>, set by i18n/build.py).
(function () {
    if (!navigator.clipboard) {
        return;
    }
    var labels = {
        en: { copy: "Copy", copied: "Copied", aria: "Copy the commands" },
        es: { copy: "Copiar", copied: "Copiado", aria: "Copiar los comandos" },
        gl: { copy: "Copiar", copied: "Copiado", aria: "Copiar os comandos" },
        it: { copy: "Copia", copied: "Copiato", aria: "Copia i comandi" },
    };
    var text = labels[document.documentElement.lang] || labels.en;
    document.querySelectorAll(".channel .code").forEach(function (block) {
        var pre = block.querySelector("pre");
        if (!pre) {
            return;
        }
        var button = document.createElement("button");
        button.type = "button";
        button.className = "copy-code";
        button.textContent = text.copy;
        button.setAttribute("aria-label", text.aria);
        button.addEventListener("click", function () {
            var clone = pre.cloneNode(true);
            clone.querySelectorAll(".prompt").forEach(function (prompt) {
                prompt.remove();
            });
            navigator.clipboard.writeText(clone.textContent).then(function () {
                button.textContent = text.copied;
                setTimeout(function () {
                    button.textContent = text.copy;
                }, 1500);
            });
        });
        block.appendChild(button);
    });
})();
