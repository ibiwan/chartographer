// Shared by the home window (home.js) and document windows (document.js),
// and loaded before them: the status bar, and talking to the backend.

const { invoke } = window.__TAURI__.core;
const { emitTo } = window.__TAURI__.event;
const { getCurrentWebviewWindow } = window.__TAURI__.webviewWindow;

const thisWindow = getCurrentWebviewWindow();
const HOME = "main"; // the home window's label

const $ = (id) => document.getElementById(id);
const message = $("message");
const problemsView = $("problems");
const saveState = $("save-state");

// Kinds edited as plain text, with nothing to render.
const PLAIN = new Set(["text", "settings"]);

const svgUrl = (svg) => "data:image/svg+xml;charset=utf-8," + encodeURIComponent(svg);

// ================================================================ status bar

// The message slot holds one-off notes. Each has a source, so that clearing
// one kind (a successful render clears render errors) never hides another.
let messageSource = "";

function setMessage(text, isError = false, source = "info") {
  message.textContent = text;
  message.title = text;
  message.classList.toggle("error", isError);
  messageSource = text ? source : "";
}

function clearMessage(...sources) {
  if (sources.includes(messageSource)) setMessage("");
}

// Ongoing problems, keyed by what they are about. Each stays visible until
// the condition is gone (a later save, commit or git call succeeds).
const problems = new Map();

function setProblem(key, text) {
  if (text) problems.set(key, text);
  else problems.delete(key);
  const all = [...problems.values()];
  problemsView.hidden = all.length === 0;
  problemsView.textContent =
    all.length > 1 ? `${all.at(-1)} (+${all.length - 1} more)` : all[0] ?? "";
  problemsView.title = all.join("\n");
}

// ================================================================ windows

// Handle an event sent to this window (the global listen would also hear
// events meant for other windows).
function on(event, handler) {
  thisWindow
    .listen(event, ({ payload }) => handler(payload))
    .catch((e) => setProblem(`listen:${event}`, `Cannot receive "${event}" events: ${e}`));
}

function onFocusChange(handler) {
  thisWindow
    .onFocusChanged(({ payload: focused }) => handler(focused))
    .catch((e) => setProblem("focus", `Cannot tell when this window gains focus: ${e}`));
}

// `mayClose` resolves to whether the window may close. While it is deciding,
// further attempts to close are ignored.
function onClose(mayClose) {
  let deciding = false;
  thisWindow
    .onCloseRequested(async (event) => {
      if (deciding) return event.preventDefault();
      deciding = true;
      try {
        if (!(await mayClose())) event.preventDefault();
      } catch (e) {
        event.preventDefault();
        setMessage(`Closing: ${e}`, true);
      } finally {
        deciding = false;
      }
    })
    .catch((e) => setProblem("close", `Closing the window will not save first: ${e}`));
}

// What the "@@" list in a Markdown document creates, in its order. A new file gets
// that document's tags plus its type's name, which is also the embed's alt text
// until the user gives it a better one.
const SNIPPET_TYPES = [
  { name: "equation", kind: "formula" },
  { name: "section", kind: "document" },
  { name: "graph", kind: "graph" }, // typed as text
  { name: "drawing", kind: "graphic" }, // an SVG, in an outside app
  { name: "text", kind: "text" },
];

function confirmAction(text, title, okLabel) {
  return window.__TAURI__.dialog.ask(text, { title, kind: "warning", okLabel, cancelLabel: "Cancel" });
}

// Export a page as a PDF, as it is on disk; the backend asks where to.
async function exportPdf(name) {
  try {
    const done = await invoke("export_pdf", { name });
    if (!done) return; // cancelled
    const wrong = [done.errors > 0 && `it shows ${done.errors} error${done.errors === 1 ? "" : "s"}`, ...done.warnings].filter(Boolean);
    if (wrong.length > 0) setMessage(`Exported to ${done.path}, but ${wrong.join("; ")}`, true);
    else setMessage(`Exported to ${done.path}`);
  } catch (e) {
    setMessage(`Not exported: ${e}`, true);
  }
}

// A link in a page, [text](id), opens that snippet in its own window; one to the
// web opens in the browser. Never in this window: that would lose its page.
document.addEventListener("click", (e) => {
  const link = e.target.closest?.("a[href]");
  if (!link) return;
  e.preventDefault();
  const to = link.getAttribute("href");
  const opened = /^[0-9a-z]{6}$/.test(to) ? invoke("open_snippet", { id: to }) : invoke("open_link", { url: to });
  opened.catch((err) => setMessage(`Opening ${to}: ${err}`, true));
});

// A divider that drags to resize the pane before it; double-click resets it.
// The pane's size is a share of the window, so it keeps its proportion when the
// window is resized, held in the CSS variable `--<name>` on `container` and
// remembered under `name` between runs. `layout()` gives the name for the
// layout showing now, and whether it is `stacked` (one pane above the other).
function makeSplitter(splitter, container, layout) {
  const set = (name, share) => {
    if (share > 0 && share < 1) container.style.setProperty(`--${name}`, `${(share * 100).toFixed(2)}%`);
    else container.style.removeProperty(`--${name}`);
  };
  const restore = () => set(layout().name, Number(localStorage.getItem(layout().name)));
  restore();
  window.addEventListener("resize", restore);

  let dragged = null; // { name, share } once the pointer has moved
  splitter.addEventListener("pointerdown", (e) => {
    e.preventDefault();
    dragged = null;
    splitter.setPointerCapture(e.pointerId);
    splitter.classList.add("dragging");
    document.body.classList.add(layout().stacked ? "resizing-rows" : "resizing");
  });
  splitter.addEventListener("pointermove", (e) => {
    if (!splitter.hasPointerCapture(e.pointerId)) return;
    const { name, stacked } = layout();
    const at = stacked ? e.clientY / window.innerHeight : e.clientX / window.innerWidth;
    dragged = { name, share: Math.min(0.9, Math.max(0.1, at)) };
    set(name, dragged.share);
  });
  // The drag ended, or was cut short.
  splitter.addEventListener("lostpointercapture", () => {
    splitter.classList.remove("dragging");
    document.body.classList.remove("resizing", "resizing-rows");
    if (dragged) localStorage.setItem(dragged.name, String(dragged.share));
    dragged = null;
  });
  splitter.addEventListener("dblclick", () => {
    localStorage.removeItem(layout().name);
    set(layout().name, null);
  });
}

// Anything unexpected: show it rather than fail silently.
window.addEventListener("error", (e) => {
  setMessage(`Unexpected error: ${e.message}`, true, "unexpected");
});
window.addEventListener("unhandledrejection", (e) => {
  setMessage(`Unexpected error: ${e.reason}`, true, "unexpected");
});
