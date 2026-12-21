// A document window: one file, source | rendered (source alone when there is
// nothing to render).
//
// Edits are saved when the window loses focus or closes, on Cmd/Ctrl+S, and
// after 30 seconds without edits; every save commits to the corpus repo.
// Nothing unsaved is ever discarded without asking. The backend knows which
// file this window shows, so nothing here depends on the file's name.

const view = $("document-view");
const editor = $("editor");
const preview = $("preview");
const formula = $("formula");
const markdown = $("markdown");

const IDLE_SAVE_MS = 30_000;
const PLACEHOLDER = {
  formula: "Typst math, e.g.  integral_0^1 x^2 dif x = 1/3",
  document: "Markdown",
  text: "Plain text",
  settings: "[math]\nprelude = '''\n#let up = $smile #h(-.75em) arrow.t$\n'''",
};

let entry = null;         // the file, once loaded
let savedText = "";       // its contents on disk, as far as this window knows
let reportedDirty = false;
let commitFailed = false; // the last save is not committed; retried on each save
let idleTimer = null;
let working = Promise.resolve(); // saves and reloads, one at a time
let renderSeq = 0;        // last render requested
let shownSeq = 0;         // last render shown

const isDirty = () => entry != null && editor.value !== savedText;

function updateState() {
  const dirty = isDirty();
  saveState.textContent = entry == null ? "" : dirty ? "Edited" : commitFailed ? "Saved, not committed" : "Saved";
  if (dirty === reportedDirty) return;
  reportedDirty = dirty;
  invoke("set_dirty", { dirty }).catch((e) => setMessage(`Reporting unsaved changes: ${e}`, true));
}

// ================================================================ saving

function queue(task) {
  const result = working.then(task);
  working = result.catch(() => {}); // a failed task must not block later ones
  return result;
}

// Save unsaved edits, or retry a failed commit. Resolves to false if edits
// are still unsaved; they stay in the editor.
function save() {
  return queue(async () => {
    clearTimeout(idleTimer);
    const text = editor.value;
    try {
      if (isDirty()) {
        const { commitError } = await invoke("save_document", { text });
        savedText = text;
        setProblem("save", null);
        setProblem("changed", null);
        noteCommit(commitError);
      } else if (commitFailed) {
        noteCommit((await invoke("commit_document")).commitError);
      }
    } catch (e) {
      setProblem("save", `Not saved (your changes are still here): ${e}`);
    }
    updateState();
    return !isDirty();
  });
}

function noteCommit(error) {
  commitFailed = Boolean(error);
  setProblem("commit", error && `Saved but not committed: ${error}`);
}

// Pick up changes made to the file outside this window. Unsaved edits here
// are never replaced.
function reload() {
  return queue(async () => {
    try {
      const { text } = await invoke("read_document");
      setProblem("read", null);
      if (text === savedText) return setProblem("changed", null);
      if (isDirty()) {
        setProblem("changed", "The file also changed outside this window; saving will replace that version.");
        return;
      }
      savedText = text;
      const { selectionStart, selectionEnd, scrollTop } = editor;
      editor.value = text;
      editor.setSelectionRange(selectionStart, selectionEnd);
      editor.scrollTop = scrollTop;
    } catch (e) {
      setProblem("read", `Could not check the file: ${e}`);
    }
  });
}

// ================================================================ rendering

function requestRender() {
  if (entry == null || PLAIN.has(entry.kind)) return;
  renderSeq += 1;
  invoke("request_render", { seq: renderSeq, kind: entry.kind, text: editor.value })
    .catch((e) => setMessage(`Requesting a render: ${e}`, true, "render"));
}

on("render", (result) => {
  if (result.seq <= shownSeq) return;
  shownSeq = result.seq;
  if (result.kind === "err") {
    // Keep the last good rendering, dimmed, and say what went wrong.
    preview.classList.add("stale");
    setMessage(result.errors[0]?.message ?? "render failed", true, "render");
    return;
  }
  if (result.kind === "formula") {
    formula.querySelector("source").srcset = svgUrl(result.dark);
    formula.querySelector("img").src = svgUrl(result.light);
    formula.hidden = false;
  } else {
    markdown.innerHTML = result.html; // backend escapes raw HTML in Markdown
    markdown.hidden = false;
  }
  preview.classList.remove("stale");
  clearMessage("render");
});

// ================================================================ wiring

// ================================================================ @@ commands

// Typed in a Markdown document, each creates a new file, embeds it where the
// command was typed, and opens it.
const COMMANDS = { math: "formula", section: "document" };
const COMMAND_AT_CARET = new RegExp(`@@(${Object.keys(COMMANDS).join("|")})$`);

function commandAtCaret() {
  if (entry?.kind !== "document" || editor.selectionStart !== editor.selectionEnd) return null;
  const end = editor.selectionStart;
  const match = COMMAND_AT_CARET.exec(editor.value.slice(Math.max(0, end - 12), end));
  return match && { kind: COMMANDS[match[1]], text: match[0], start: end - match[0].length };
}

// Replace a range of the editor's text, keeping the change undoable.
function replaceText(start, end, text) {
  editor.focus();
  editor.setSelectionRange(start, end);
  if (!document.execCommand("insertText", false, text)) {
    editor.setRangeText(text, start, end, "end");
    editor.dispatchEvent(new Event("input"));
  }
}

async function runCommand({ kind, text, start }) {
  let made;
  try {
    made = await invoke("create_file", { kind });
  } catch (e) {
    return setMessage(`${text}: could not create the file: ${e}`, true);
  }
  const { entry: file, commitError } = made;
  const id = file.parsed?.id ?? file.name;
  const embed = `![](${id})`;
  // Typing may have gone on meanwhile: replace the command if it is still
  // where it was, otherwise insert at the caret.
  if (editor.value.slice(start, start + text.length) === text) replaceText(start, start + text.length, embed);
  else replaceText(editor.selectionStart, editor.selectionEnd, embed);
  if (commitError) setMessage(`Created ${file.name} but did not commit it: ${commitError}`, true);
  try {
    await invoke("open_document", { name: file.name });
  } catch (e) {
    setMessage(`Created ${file.name} but could not open it: ${e}`, true);
  }
}

editor.addEventListener("input", (e) => {
  // Undo and redo can bring a command's text back; that must not run it again.
  const typed = !e.isComposing && !e.inputType?.startsWith("history");
  const command = typed && commandAtCaret();
  if (command) runCommand(command);
  updateState();
  requestRender();
  clearTimeout(idleTimer);
  idleTimer = setTimeout(save, IDLE_SAVE_MS);
});

document.addEventListener("keydown", (e) => {
  const mac = /Mac/.test(navigator.platform || navigator.userAgent);
  const mod = mac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
  if (mod && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "s") {
    e.preventDefault();
    save();
  }
});

onFocusChange(async (focused) => {
  if (!focused) return void save();
  await reload();
  updateState();
  requestRender(); // the math prelude may have changed too
});

// The home window needs this file on disk (tag edit, or closing everything).
on("save-now", async (token) => {
  const ok = await save();
  await emitTo(HOME, "save-done", { token, ok });
});
on("prelude-changed", requestRender);
// Another file was saved, created or deleted: embeds may show it.
on("snippets-changed", () => {
  if (entry?.kind === "document") requestRender();
});
on("renamed", (renamed) => {
  entry = renamed;
});

onClose(async () => {
  if (await save()) return true;
  return confirmAction(
    "This file could not be saved. Close anyway and lose the unsaved changes?",
    "Unsaved changes",
    "Close Anyway",
  );
});

invoke("read_document")
  .then(({ text, ...file }) => {
    entry = file;
    savedText = text;
    editor.value = text;
    editor.placeholder = PLACEHOLDER[file.kind] ?? "";
    editor.disabled = false;
    view.classList.toggle("plain", PLAIN.has(file.kind));
    updateState();
    requestRender();
    editor.focus();
  })
  .catch((e) => setProblem("read", `Could not open the file: ${e}`));
