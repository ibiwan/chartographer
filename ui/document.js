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
const backdrop = $("backdrop");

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

// Save unsaved edits, or retry a failed commit. With `commit`, also commit a file
// that was changed outside this window and has no edits here. Resolves to false if edits
// are still unsaved; they stay in the editor.
function save({ commit = false } = {}) {
  return queue(async () => {
    clearTimeout(idleTimer);
    const text = editor.value;
    try {
      if (isDirty()) {
        const before = savedText;
        const { commitError } = await invoke("save_document", { text });
        savedText = text;
        // Changed alt text renames the matching tag on the embedded file.
        if (entry?.kind === "document") {
          for (const change of altChanges(before, text)) {
            emitTo(HOME, "rename-tag", change).catch((e) => setMessage(`Renaming a tag: ${e}`, true));
          }
        }
        setProblem("save", null);
        setProblem("changed", null);
        noteCommit(commitError);
      } else if (commitFailed || (commit && entry != null)) {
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
    if (picked) drawPicked();
  }
  preview.classList.remove("stale");
  clearMessage("render");
});

// ================================================================ references

// An embed's reference in the source: ![alt](id).
const REFERENCE = /!\[([^\]\n]*)\]\(\s*([0-9a-z]{6})\s*\)/g;

// The picked reference: its id and which occurrence of that id it is (the
// nth reference in the source is the nth embed of that id in the preview),
// or, for an embed nested inside another, that element.
let picked = null;

function references() {
  return referencesIn(editor.value);
}

function referencesIn(text) {
  return [...text.matchAll(REFERENCE)].map((m) => ({ alt: m[1], id: m[2], start: m.index, end: m.index + m[0].length }));
}

// Alt text changed between two versions of the source: references paired by
// id and order (the nth reference to an id before with the nth after).
function altChanges(before, after) {
  const byId = (refs) => {
    const map = new Map();
    for (const r of refs) map.set(r.id, [...(map.get(r.id) ?? []), r.alt]);
    return map;
  };
  const old = byId(referencesIn(before));
  const changes = [];
  for (const [id, alts] of byId(referencesIn(after))) {
    alts.forEach((alt, i) => {
      const was = old.get(id)?.[i];
      if (was != null && was !== alt) changes.push({ id, from: was, to: alt });
    });
  }
  return changes;
}

// Embeds placed by this document itself, not by documents it embeds.
const ownEmbeds = () => [...markdown.querySelectorAll(".embed")].filter((el) => !el.parentElement.closest(".embed"));

function pick(p) {
  picked = p;
  drawPicked();
  const el = markdown.querySelector(".embed.picked");
  el?.scrollIntoView({ block: "nearest" });
}

function drawPicked() {
  // The source: a box around the reference, drawn on the backdrop.
  const ref = picked && !picked.el && references().filter((r) => r.id === picked.id)[picked.n];
  if (ref) {
    const mark = document.createElement("mark");
    mark.textContent = editor.value.slice(ref.start, ref.end);
    // A trailing space keeps a final empty line the same height as the editor's.
    backdrop.replaceChildren(editor.value.slice(0, ref.start), mark, editor.value.slice(ref.end) + " ");
    backdrop.scrollTop = editor.scrollTop;
  } else {
    backdrop.replaceChildren();
  }
  // The preview: an outline around the embed.
  for (const el of markdown.querySelectorAll(".embed.picked")) el.classList.remove("picked");
  if (!picked) return;
  const el = picked.el?.isConnected ? picked.el : ownEmbeds().filter((e) => e.dataset.id === picked.id)[picked.n];
  el?.classList.add("picked");
}

function referenceAtCaret() {
  const at = editor.selectionStart;
  const refs = references();
  const ref = refs.find((r) => r.start <= at && at <= r.end);
  return ref && { ...ref, n: refs.filter((r) => r.id === ref.id).indexOf(ref) };
}

function openSnippet(id) {
  invoke("open_snippet", { id }).catch((e) => setMessage(`Opening ${id}: ${e}`, true));
}

editor.addEventListener("click", () => {
  if (entry?.kind === "document") pick(referenceAtCaret() ?? null);
});
// A double-click on a reference's alt text, `![alt]`, selects all of it to
// type over; on the rest, `(id)`, opens the snippet.
editor.addEventListener("dblclick", () => {
  const ref = entry?.kind === "document" && referenceAtCaret();
  if (!ref) return;
  const alt = ref.start + "![".length;
  const altEnd = alt + ref.alt.length;
  if (editor.selectionStart <= altEnd) return editor.setSelectionRange(alt, altEnd);
  // Undo the word selection a double-click makes, so typing cannot replace it.
  editor.setSelectionRange(editor.selectionEnd, editor.selectionEnd);
  openSnippet(ref.id);
});
editor.addEventListener("scroll", () => {
  backdrop.scrollTop = editor.scrollTop;
});
new ResizeObserver(drawPicked).observe(editor);

// Source beside the rendering, or above it in a narrow window (see style.css).
const narrow = window.matchMedia("(max-width: 559px)");
makeSplitter($("splitter"), view, () =>
  narrow.matches ? { name: "source-height", stacked: true } : { name: "source-width" },
);

// Pick the embed `el` (none if null).
function pickEmbed(el) {
  if (!el) return pick(null);
  const own = ownEmbeds();
  if (own.includes(el)) {
    const id = el.dataset.id;
    pick({ id, n: own.filter((x) => x.dataset.id === id).indexOf(el) });
  } else {
    pick({ id: el.dataset.id, el });
  }
}

preview.addEventListener("click", (e) => pickEmbed(e.target.closest(".embed")));
// Right-click: a menu of the snippets here, from the nearest embed out to the
// one this document embeds itself. The choice comes back as "open-snippet".
preview.addEventListener("contextmenu", (e) => {
  const nearest = e.target.closest(".embed");
  if (!nearest) return;
  e.preventDefault();
  pickEmbed(nearest);
  const ids = new Set(); // each once: a circular reference repeats one
  for (let el = nearest; el; el = el.parentElement.closest(".embed")) ids.add(el.dataset.id);
  invoke("snippet_menu", { ids: [...ids] }).catch((err) => setMessage(`Snippet menu: ${err}`, true));
});
on("open-snippet", openSnippet);
preview.addEventListener("dblclick", (e) => {
  const el = e.target.closest(".embed");
  if (el) {
    window.getSelection()?.removeAllRanges();
    openSnippet(el.dataset.id);
  }
});

// ================================================================ wiring

// ================================================================ @@ commands

const COMMAND_AT_CARET = new RegExp(`@@(${Object.keys(COMMANDS).join("|")})$`);

function commandAtCaret() {
  if (entry?.kind !== "document" || editor.selectionStart !== editor.selectionEnd) return null;
  const end = editor.selectionStart;
  const match = COMMAND_AT_CARET.exec(editor.value.slice(Math.max(0, end - 12), end));
  return match && { ...COMMANDS[match[1]], text: match[0], start: end - match[0].length };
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

const tagText = (tag) => (tag.value == null ? tag.key : `${tag.key}=${tag.value}`);

// Create a file and put its embed in place of `text`, at `start`. The file is
// opened, unless `content` says what it holds already.
async function runCommand({ kind, role, text, start, content = null }) {
  const tags = [...(entry.parsed?.tags ?? []).map(tagText), role];
  let made;
  try {
    made = await invoke("create_file", { kind, tags, text: content });
  } catch (e) {
    return setMessage(`${content == null ? text : "Math snippet"}: could not create the file: ${e}`, true);
  }
  const { entry: file, commitError, tagError } = made;
  const id = file.parsed?.id ?? file.name;
  const embed = `![${role}](${id})`;
  // Typing may have gone on meanwhile: replace the text if it is still where
  // it was, otherwise insert at the caret.
  if (editor.value.slice(start, start + text.length) === text) replaceText(start, start + text.length, embed);
  else replaceText(editor.selectionEnd, editor.selectionEnd, embed);
  if (tagError) setMessage(`Created ${file.name} without tags: ${tagError}`, true);
  if (commitError) setMessage(`Created ${file.name} but did not commit it: ${commitError}`, true);
  if (content != null) return;
  try {
    await invoke("open_document", { name: file.name });
  } catch (e) {
    setMessage(`Created ${file.name} but could not open it: ${e}`, true);
  }
}

// Move the selected text to a new math snippet, embedded in its place. Spaces
// at its ends stay in the document; an $equation$ loses its dollars. With nothing selected, the same as @@math.
function mathFromSelection() {
  if (entry?.kind !== "document") {
    return setMessage("Math snippets can only be made in a Markdown document", true);
  }
  const selected = editor.value.slice(editor.selectionStart, editor.selectionEnd);
  const text = selected.trim();
  const start = editor.selectionStart + (text ? selected.indexOf(text) : 0);
  runCommand({ ...COMMANDS.math, text, start, content: text.replace(/^(\$\$?)([^$]+)\1$/, "$2").trim() || null });
}

// ================================================================ @ snippets

// Typing "@" and part of an id or tag lists the snippets that match, to embed one.
const suggestView = $("suggest");
const MOST_SUGGESTED = 50;

let suggesting = null;     // { start, end, found, at }: the text to replace, and the list
let snippets = null;       // the corpus's files, read again for each "@"
let snippetsFor = null;    // where the "@" is that they were read for
let dismissedAt = null;    // an "@" whose list was closed with Escape

function queryAtCaret() {
  if (entry?.kind !== "document" || editor.selectionStart !== editor.selectionEnd) return null;
  const end = editor.selectionStart;
  const query = QUERY_AT_CARET.exec(editor.value.slice(Math.max(0, end - 70), end))?.[1];
  return query == null ? null : { query, start: end - query.length - 1, end };
}

async function updateSuggestions() {
  const at = queryAtCaret();
  if (!at) {
    snippetsFor = dismissedAt = null;
    return closeSuggestions();
  }
  if (at.start === dismissedAt) return;
  if (snippetsFor !== at.start) {
    snippetsFor = at.start;
    snippets = null;
    try {
      const read = await invoke("list_snippets");
      if (snippetsFor !== at.start) return; // another "@" by now
      snippets = read;
    } catch (e) {
      snippetsFor = null;
      return setMessage(`Listing snippets: ${e}`, true);
    }
    return updateSuggestions(); // more may have been typed meanwhile
  }
  if (!snippets) return; // still reading
  const others = snippets.filter((s) => s.name !== entry.name);
  const found = suggestions(others, at.query, (entry.parsed?.tags ?? []).map(tagText));
  if (found.length === 0) return closeSuggestions();
  suggesting = { ...at, found, at: 0 };
  drawSuggestions();
}

function closeSuggestions() {
  suggesting = null;
  suggestView.hidden = true;
}

function drawSuggestions() {
  const { found, start } = suggesting;
  const rows = found.slice(0, MOST_SUGGESTED).map(({ entry: file, tags, own }, i) => {
    const row = document.createElement("div");
    row.className = "option";
    row.setAttribute("role", "option");
    row.setAttribute("aria-selected", String(i === suggesting.at));
    const names = document.createElement("span");
    names.className = "tags";
    tags.forEach((tag, n) => {
      const el = document.createElement("span");
      el.textContent = tag;
      if (n >= own) el.className = "shared";
      names.append(...(n ? [" · "] : []), el);
    });
    const meta = document.createElement("span");
    meta.className = "meta";
    meta.textContent = `${file.parsed.id} ${file.name.slice(file.name.lastIndexOf("."))}`;
    row.append(names, meta);
    row.title = file.name;
    row.addEventListener("click", () => embedSuggestion(i));
    return row;
  });
  if (found.length > MOST_SUGGESTED) {
    const more = document.createElement("div");
    more.className = "more";
    more.textContent = `${found.length - MOST_SUGGESTED} more: keep typing`;
    rows.push(more);
  }
  suggestView.replaceChildren(...rows);
  suggestView.hidden = false;
  suggestView.scrollTop = 0;
  // Below the "@", or above it where there is more room.
  const mark = document.createElement("mark");
  mark.textContent = "@";
  backdrop.replaceChildren(editor.value.slice(0, start), mark, editor.value.slice(start + 1) + " ");
  backdrop.scrollTop = editor.scrollTop;
  const box = mark.getBoundingClientRect();
  drawPicked(); // what the backdrop is for
  const below = window.innerHeight - 26 - box.bottom - 8;
  const above = box.top - 8;
  const up = below < 160 && above > below;
  suggestView.style.maxHeight = `${Math.max(60, Math.min(260, up ? above : below))}px`;
  suggestView.style.top = up ? "auto" : `${box.bottom + 3}px`;
  suggestView.style.bottom = up ? `${window.innerHeight - box.top + 3}px` : "auto";
  suggestView.style.left = `${Math.max(4, Math.min(box.left, window.innerWidth - suggestView.offsetWidth - 4))}px`;
}

function selectSuggestion(i) {
  const rows = suggestView.querySelectorAll(".option");
  rows[suggesting.at].setAttribute("aria-selected", "false");
  suggesting.at = (i + rows.length) % rows.length;
  rows[suggesting.at].setAttribute("aria-selected", "true");
  rows[suggesting.at].scrollIntoView({ block: "nearest" });
}

function embedSuggestion(i) {
  const { start, end, found } = suggesting;
  const { entry: file, alt } = found[i];
  closeSuggestions();
  replaceText(start, end, `![${alt}](${file.parsed.id})`);
}

editor.addEventListener("keydown", (e) => {
  if (!suggesting || e.isComposing || e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return;
  if (e.key === "Enter" || e.key === "Tab") embedSuggestion(suggesting.at);
  else if (e.key === "ArrowDown") selectSuggestion(suggesting.at + 1);
  else if (e.key === "ArrowUp") selectSuggestion(suggesting.at - 1);
  else if (e.key === "Escape") {
    dismissedAt = suggesting.start;
    closeSuggestions();
  } else return;
  e.preventDefault();
  e.stopPropagation();
});
// The caret left the "@…", by a click or the arrow keys.
document.addEventListener("selectionchange", () => {
  if (suggesting && queryAtCaret()?.end !== suggesting.end) closeSuggestions();
});
// A click in the list must not take the caret from the editor.
suggestView.addEventListener("mousedown", (e) => e.preventDefault());
editor.addEventListener("blur", closeSuggestions);
editor.addEventListener("scroll", closeSuggestions);

editor.addEventListener("input", (e) => {
  if (picked) drawPicked();
  // Undo and redo can bring a command's text back; that must not run it again.
  const typed = !e.isComposing && !e.inputType?.startsWith("history");
  const command = typed && commandAtCaret();
  if (command) runCommand(command);
  if (typed) updateSuggestions();
  else closeSuggestions();
  updateState();
  requestRender();
  clearTimeout(idleTimer);
  idleTimer = setTimeout(save, IDLE_SAVE_MS);
});

// Copy with nothing selected takes the caret's whole line, line break included.
// On a blank line it does nothing, keeping what was copied before.
function lineToCopy() {
  if (editor.selectionStart !== editor.selectionEnd) return null;
  const at = editor.selectionStart;
  const start = editor.value.lastIndexOf("\n", at - 1) + 1;
  const end = editor.value.indexOf("\n", at);
  const line = editor.value.slice(at === 0 ? 0 : start, end < 0 ? undefined : end);
  return line.trim() ? `${line}\n` : null;
}

// WebKit turns Copy off when nothing is selected, unless this is canceled.
editor.addEventListener("beforecopy", (e) => {
  if (lineToCopy() != null) e.preventDefault();
});
editor.addEventListener("copy", (e) => {
  const line = lineToCopy();
  if (line == null) return;
  e.preventDefault();
  e.clipboardData.setData("text/plain", line);
});

document.addEventListener("keydown", (e) => {
  const mac = /Mac/.test(navigator.platform || navigator.userAgent);
  const mod = mac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
  if (e.key === "Escape" && picked) pick(null);
  if (mod && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "s") {
    e.preventDefault();
    save({ commit: true });
  }
  // By position: with Option held, the M key types "µ".
  if (mod && e.altKey && !e.shiftKey && e.code === "KeyM") {
    e.preventDefault();
    if (!e.repeat) mathFromSelection();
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
