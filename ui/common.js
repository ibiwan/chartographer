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

function confirmAction(text, title, okLabel) {
  return window.__TAURI__.dialog.ask(text, { title, kind: "warning", okLabel, cancelLabel: "Cancel" });
}

// Anything unexpected: show it rather than fail silently.
window.addEventListener("error", (e) => {
  setMessage(`Unexpected error: ${e.message}`, true, "unexpected");
});
window.addEventListener("unhandledrejection", (e) => {
  setMessage(`Unexpected error: ${e.reason}`, true, "unexpected");
});
