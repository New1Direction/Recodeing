// The landing page. Sends old links to the browser app (it used to live here, opened with
// ?mode=web) on to ./app/, and wires the Copy button for the install command.
(function (win) {
  const RESET_AFTER_MS = 2000;

  if (new URLSearchParams(win.location.search).get("mode") === "web") {
    win.location.replace(`./app/${win.location.search}${win.location.hash}`);
    return;
  }

  function wireCopy() {
    const doc = win.document;
    const button = doc.getElementById("copy");
    const command = doc.getElementById("command");
    const status = doc.getElementById("copy-status");
    if (!button || !command || !status) return;
    let timer = 0;

    button.addEventListener("click", async () => {
      const text = command.textContent.trim();
      try {
        await win.navigator.clipboard.writeText(text);
        button.textContent = "Copied";
        button.dataset.state = "copied";
        status.textContent = "Copied the install command.";
      } catch {
        // No clipboard access (an insecure page or a refused permission): select the command so
        // it can be copied by hand.
        const range = doc.createRange();
        range.selectNodeContents(command);
        const selection = win.getSelection();
        selection.removeAllRanges();
        selection.addRange(range);
        button.textContent = "Selected";
        status.textContent = "Couldn't copy. The command is selected: copy it from there.";
      }
      win.clearTimeout(timer);
      timer = win.setTimeout(() => {
        button.textContent = "Copy";
        delete button.dataset.state;
      }, RESET_AFTER_MS);
    });
  }

  if (win.document.readyState === "loading") {
    win.document.addEventListener("DOMContentLoaded", wireCopy);
  } else {
    wireCopy();
  }
})(window);
