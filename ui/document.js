// A document window: one file, source | rendered (source alone when there is
// nothing to render). A snippet the page embeds can be edited in place too, in an
// inset below the line that embeds it.
//
// Edits are saved when the window loses focus or closes, on Cmd/Ctrl+S, and
// after 30 seconds without edits; every save commits to the corpus repo.
// Nothing unsaved is ever discarded without asking. The backend knows which
// file this window shows, so nothing here depends on the file's name.

const view = $("document-view");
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

// A file being edited here. `id` is null for the page, and the snippet's id in an
// inset, which is how the backend tells which file is meant.
function makeFile(parent, id = null) {
  const file = {
    id,
    entry: null,         // the file, once loaded
    savedText: "",       // its contents on disk, as far as this window knows
    reportedDirty: false,
    commitFailed: false, // the last save is not committed; retried on each save
    unnamed: new Map(),  // id -> alt text, for snippets created since the last save
  };
  file.editor = makeEditor({
    parent,
    onChange: (change) => edited(file, change),
    onSelect: () => caretMoved(file),
    onOpen: () => openInset(file),
    onEscape: () => id != null && (closeInset(file), true),
  });
  const { contentDOM } = file.editor.view;
  contentDOM.addEventListener("dblclick", (e) => {
    if (file.editor.ownEvent(e)) openReference(file);
  });
  contentDOM.addEventListener("blur", closeSuggestions);
  return file;
}

function showFile(file, { text, ...entry }) {
  file.entry = entry;
  file.savedText = text;
  file.editor.setText(text);
  file.editor.unlock(PLACEHOLDER[entry.kind] ?? "", entry.kind);
}

const insets = new Map(); // id -> the file in that inset, see openInset
const page = makeFile($("source"));
const files = () => [page, ...insets.values()];
// The one with the caret in it.
const active = () => files().find((f) => f.editor.view.hasFocus) ?? page;

let idleTimer = null;
let working = Promise.resolve(); // saves and reloads, one at a time
let renderSeq = 0;        // last render requested
let shownSeq = 0;         // last render received
let drawnSeq = 0;         // last render drawn, once its pictures had loaded

const isDirty = (file) => file.entry != null && file.editor.text !== file.savedText;

function updateState() {
  const all = files();
  saveState.textContent =
    page.entry == null ? "" : all.some(isDirty) ? "Edited" : all.some((f) => f.commitFailed) ? "Saved, not committed" : "Saved";
  for (const file of all) {
    const dirty = isDirty(file);
    if (dirty === file.reportedDirty) continue;
    file.reportedDirty = dirty;
    invoke("set_dirty", { id: file.id, dirty }).catch((e) => setMessage(`Reporting unsaved changes: ${e}`, true));
  }
}

// ================================================================ saving

function queue(task) {
  const result = working.then(task);
  working = result.catch(() => {}); // a failed task must not block later ones
  return result;
}

// Show or clear an ongoing problem with a file.
function setFileProblem(file, what, text) {
  setProblem(`${what}:${file.id ?? ""}`, text && (file.id ? `${file.id}: ${text}` : text));
}

// Save unsaved edits to the page and in its insets, or retry a failed commit. With `commit`, also commit a file
// that was changed outside this window and has no edits here. Resolves to false if edits
// are still unsaved; they stay in the editor.
function save({ commit = false } = {}) {
  return queue(async () => {
    clearTimeout(idleTimer);
    for (const file of files()) await saveFile(file, commit);
    updateState();
    return !files().some(isDirty);
  });
}

async function saveFile(file, commit) {
  const { id } = file;
  const text = file.editor.text;
  try {
    if (isDirty(file)) {
      const before = file.savedText;
      const { commitError } = await invoke("save_document", { id, text });
      file.savedText = text;
      // Changed alt text renames the matching tag on the embedded file.
      if (file.entry.kind === "document") {
        for (const change of altChanges(before, text, file.unnamed)) {
          emitTo(HOME, "rename-tag", change).catch((e) => setMessage(`Renaming a tag: ${e}`, true));
        }
        for (const { id: named } of referencesIn(text)) file.unnamed.delete(named);
      }
      setFileProblem(file, "save", null);
      setFileProblem(file, "changed", null);
      noteCommit(file, commitError);
    } else if (file.commitFailed || (commit && file.entry != null)) {
      noteCommit(file, (await invoke("commit_document", { id })).commitError);
    }
  } catch (e) {
    setFileProblem(file, "save", `Not saved (your changes are still here): ${e}`);
  }
}

function noteCommit(file, error) {
  file.commitFailed = Boolean(error);
  setFileProblem(file, "commit", error && `Saved but not committed: ${error}`);
}

// Pick up changes made to the files outside this window. Unsaved edits here
// are never replaced.
function reload() {
  return queue(async () => {
    for (const file of files()) await reloadFile(file);
  });
}

async function reloadFile(file) {
  try {
    const { text } = await invoke("read_document", { id: file.id });
    setFileProblem(file, "read", null);
    if (text === file.savedText) return setFileProblem(file, "changed", null);
    if (isDirty(file)) {
      setFileProblem(file, "changed", "The file also changed outside this window; saving will replace that version.");
      return;
    }
    file.savedText = text;
    file.editor.setText(text);
  } catch (e) {
    setFileProblem(file, "read", `Could not check the file: ${e}`);
  }
}

// ================================================================ rendering

function requestRender() {
  if (page.entry == null || PLAIN.has(page.entry.kind) || creating > 0) return;
  renderSeq += 1;
  const unsaved = Object.fromEntries([...insets.values()].filter(isDirty).map((f) => [f.id, f.editor.text]));
  invoke("request_render", { seq: renderSeq, kind: page.entry.kind, text: page.editor.text, unsaved })
    .catch((e) => setMessage(`Requesting a render: ${e}`, true, "render"));
}

on("render", async (result) => {
  if (result.seq <= shownSeq) return;
  shownSeq = result.seq;
  const fresh = document.createElement("div");
  if (result.kind === "document") {
    fresh.innerHTML = result.html; // backend escapes raw HTML in Markdown
    for (const inset of insets.values()) keepLastGood(inset, fresh);
    await picturesIn(fresh);
    if (result.seq < drawnSeq) return; // a later one was ready first
  }
  drawnSeq = result.seq;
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
    noteSidebars();
    keepScroll(() => {
      markdown.replaceChildren(...fresh.childNodes);
      markdown.hidden = false;
      restoreSidebars();
    });
    if (picked) drawPicked();
  }
  preview.classList.remove("stale");
  clearMessage("render");
  // Drawn, but something is wrong with it.
  setProblem("drawn", (result.warnings ?? []).join("\n"));
});

// A picture has no size until it has loaded. Drawn before that, the page would be
// shorter for a moment, and scroll up. One that takes long is not waited for.
function picturesIn(el) {
  const loading = [...el.querySelectorAll("img")].filter((img) => !img.complete);
  const loaded = loading.map((img) => new Promise((done) => (img.onload = img.onerror = done)));
  return Promise.race([Promise.all(loaded), new Promise((done) => setTimeout(done, 500))]);
}

// Redraw the page without scrolling it. If it gets too short for that, as when an
// equation being typed has an error, it scrolls back once it is long enough,
// unless it was scrolled since.
let cutShort = null; // { top, to }: where it was, and where it had to scroll to
function keepScroll(redraw) {
  const now = preview.scrollTop;
  const top = cutShort?.to === now ? cutShort.top : now;
  redraw();
  preview.scrollTop = top;
  const to = preview.scrollTop;
  cutShort = to < top ? { top, to } : null;
}

// Sidebars come closed: ![alt](id "sidebar"). Those opened here stay open as the
// page is drawn again, even if a reference is broken for a while as it is typed.
const openSidebars = new Set();
// Each sidebar in the page, by what it is in: the nth embed of an id, in the nth
// embed of another.
function sidebars() {
  const counts = new Map();
  const paths = new Map();
  for (const el of markdown.querySelectorAll(".embed")) { // outer ones first
    const place = `${paths.get(el.parentElement.closest(".embed")) ?? ""}/${el.dataset.id}`;
    const n = counts.get(place) ?? 0;
    counts.set(place, n + 1);
    paths.set(el, `${place}.${n}`);
  }
  return [...paths].filter(([el]) => el.matches(".sidebar")).map(([el, path]) => [path, el.querySelector("details")]);
}
function noteSidebars() {
  for (const [path, details] of sidebars()) {
    if (details.open) openSidebars.add(path);
    else openSidebars.delete(path);
  }
}
function restoreSidebars() {
  for (const [path, details] of sidebars()) details.open = openSidebars.has(path);
}

// While what is typed in an inset has an error, the page goes on showing its last
// good rendering, dimmed, and the inset says what went wrong.
function keepLastGood(inset, root) {
  let problem = "";
  [...root.querySelectorAll(`.embed[data-id="${inset.id}"]`)].forEach((el, i) => {
    if (!el.classList.contains("embed-error")) {
      inset.good[i] = el.outerHTML;
      return;
    }
    problem ||= el.title;
    if (!inset.good[i]) return;
    el.insertAdjacentHTML("afterend", inset.good[i]);
    el.nextElementSibling.classList.add("stale");
    el.nextElementSibling.title = problem;
    el.remove();
  });
  inset.problem.textContent = problem;
  inset.problem.title = problem;
}

// ================================================================ references

// An embed's reference in the source: ![alt](id), or ![alt](id "options").
const REFERENCE = /!\[([^\]\n]*)\]\(\s*([0-9a-z]{6})(\s+(?:"[^"\n]*"|'[^'\n]*'|\([^()\n]*\)))?\s*\)/g;

// The picked reference: its id and which occurrence of that id it is (the
// nth reference in the source is the nth embed of that id in the preview),
// or, for an embed nested inside another, that element.
let picked = null;

function referencesIn(text) {
  return [...text.matchAll(REFERENCE)].map((m) => {
    const end = m.index + m[0].length;
    const options = m[3] ? m.index + m[0].lastIndexOf(m[3]) : end; // where they start
    return { alt: m[1], id: m[2], start: m.index, options, end };
  });
}

// Alt text changed between two versions of the source: references paired by
// id and order (the nth reference to an id before with the nth after). Those created
// in between, in `unnamed`, count from the alt text they were given.
function altChanges(before, after, unnamed) {
  const byId = (refs) => {
    const map = new Map();
    for (const r of refs) map.set(r.id, [...(map.get(r.id) ?? []), r.alt]);
    return map;
  };
  const old = byId(referencesIn(before));
  const changes = [];
  for (const [id, alts] of byId(referencesIn(after))) {
    alts.forEach((alt, i) => {
      const was = old.has(id) ? old.get(id)[i] : i === 0 ? unnamed.get(id) : null;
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
  // The source: a box around the reference.
  const ref = picked && !picked.el && referencesIn(page.editor.text).filter((r) => r.id === picked.id)[picked.n];
  page.editor.box(ref || null);
  // The preview: an outline around the embed.
  for (const el of markdown.querySelectorAll(".embed.picked")) el.classList.remove("picked");
  if (!picked) return;
  const el = picked.el?.isConnected ? picked.el : ownEmbeds().filter((e) => e.dataset.id === picked.id)[picked.n];
  el?.classList.add("picked");
}

function referenceAtCaret({ entry, editor }) {
  if (entry?.kind !== "document") return undefined;
  const at = editor.selection?.from;
  const refs = referencesIn(editor.text);
  const ref = refs.find((r) => r.start <= at && at <= r.end);
  return ref && { ...ref, n: refs.filter((r) => r.id === ref.id).indexOf(ref) };
}

function openSnippet(id) {
  invoke("open_snippet", { id }).catch((e) => setMessage(`Opening ${id}: ${e}`, true));
}

page.editor.view.contentDOM.addEventListener("click", (e) => {
  if (page.editor.ownEvent(e) && page.entry?.kind === "document") pick(referenceAtCaret(page) ?? null);
});
// A double-click on a reference's alt text, `![alt]`, selects all of it to
// type over; on its id opens the snippet; on its options selects a word, as usual.
function openReference(file) {
  const { editor } = file;
  const ref = referenceAtCaret(file);
  if (!ref) return;
  const alt = ref.start + "![".length;
  const altEnd = alt + ref.alt.length;
  if (editor.selection.from <= altEnd) return editor.select(alt, altEnd);
  if (editor.selection.from > ref.options) return;
  // Undo the word selection a double-click makes, so typing cannot replace it.
  editor.select(editor.selection.to);
  openSnippet(ref.id);
}

// ================================================================ insets

// Open the snippet whose reference the caret is in, in an inset below that line.
// Returns whether there is one.
function openInset(host) {
  const ref = referenceAtCaret(host);
  if (!ref) return false;
  // One just created may not be there yet.
  if (creating > 0) {
    queue(() => {}).then(() => openInset(host));
    return true;
  }
  showInset(host, ref).catch((e) => setMessage(`Opening ${ref.id}: ${e}`, true));
  return true;
}

const opening = new Set(); // ids asked for, not here yet

async function showInset(host, ref) {
  const { id } = ref;
  if (insets.has(id)) return focusInset(id);
  if (id === page.entry.parsed?.id) return setMessage(`${id} is the page this window shows`, true);
  if (opening.has(id)) return;
  opening.add(id);
  try {
    // Edits so far are kept up with, wherever the reference has moved to.
    const read = await invoke("hold_snippet", { id });
    if (!read) return; // shown where it was already open
    const inset = makeInset(host, id);
    insets.set(id, inset);
    showFile(inset, read);
    labelInset(inset);
    const now = referencesIn(host.editor.text).filter((r) => r.id === id);
    const at = (now[ref.n] ?? now[0])?.start ?? host.editor.view.state.selection.main.head;
    host.editor.addInset(inset.dom, at);
    if (host === page) pick(ref);
    await focusInset(id);
    requestRender();
    if (isDirty(host)) save(); // a name just given to it becomes its tag
  } finally {
    opening.delete(id);
  }
}

function makeInset(host, id) {
  const make = (tag, className, props = {}) => Object.assign(document.createElement(tag), { className, ...props });
  const dom = make("div", "inset");
  const header = make("div", "inset-header");
  const inset = Object.assign(makeFile(dom, id), {
    host,     // the file it is embedded in
    dom,
    good: [], // the HTML of its embeds in the page when they last rendered
    name: make("span", "inset-name"),
    others: make("span", "inset-others"),
    problem: make("span", "inset-problem"),
  });
  const pop = make("button", "", { type: "button", textContent: "↗", title: "Open in its own window" });
  const close = make("button", "", { type: "button", textContent: "×", title: "Save and close (Escape)" });
  pop.addEventListener("click", async () => {
    if (await closeInset(inset)) openSnippet(id);
  });
  close.addEventListener("click", () => closeInset(inset));
  header.append(inset.name, inset.others, inset.problem, pop, close);
  dom.prepend(header);
  // Editors measure their lines, so they have to know when one in them grows.
  inset.sized = new ResizeObserver(() => host.editor.view.requestMeasure());
  inset.sized.observe(dom);
  return inset;
}

// Say which snippet it is, and which other pages an edit to it will change.
async function labelInset(inset) {
  const { id, entry, host } = inset;
  inset.name.textContent = [id, ...(entry.parsed?.tags ?? []).map(tagText)].join(" · ");
  inset.name.title = entry.name;
  try {
    const { callers, errors } = await invoke("referenced_by", { name: entry.name });
    const others = (callers ?? []).filter((c) => c.entry.name !== host.entry.name);
    inset.others.textContent = others.length === 0 ? "" : `also in ${others.length} other page${others.length === 1 ? "" : "s"}`;
    inset.others.title = others.map((c) => c.entry.name).join("\n");
    if (errors.length > 0) setMessage(`Looking for other pages with ${id}: ${errors.join("; ")}`, true);
  } catch (e) {
    setMessage(`Looking for other pages with ${id}: ${e}`, true);
  }
}

async function focusInset(id) {
  const inset = insets.get(id);
  if (!inset) return;
  const around = [];
  for (let f = inset; f.host; f = f.host) around.unshift(f);
  for (const f of around) await f.host.editor.revealInset(f.dom);
  inset.editor.view.focus();
}

const insetsIn = (host) => [...insets.values()].filter((f) => f.host === host);

// Save, then close it and those in it. Resolves to false, leaving it open, if
// edits in it could not be saved.
async function closeInset(inset) {
  await save();
  if (holdsEdits(inset)) return false;
  const hadFocus = inset.dom.contains(document.activeElement);
  dropInset(inset);
  if (hadFocus) inset.host.editor.view.focus();
  requestRender();
  return true;
}

const holdsEdits = (inset) => (insets.get(inset.id) === inset && isDirty(inset)) || insetsIn(inset).some(holdsEdits);

function dropInset(inset) {
  for (const inner of insetsIn(inset)) dropInset(inner);
  if (insets.get(inset.id) === inset) {
    insets.delete(inset.id);
    invoke("release_snippet", { id: inset.id }).catch((e) => setMessage(`Closing ${inset.id}: ${e}`, true));
  }
  for (const what of ["save", "changed", "read"]) setFileProblem(inset, what, null);
  inset.sized.disconnect();
  inset.host.editor.removeInset(inset.dom);
  inset.editor.view.destroy();
  updateState();
}

// Its file was opened from elsewhere, or is to be shown again.
on("show-inset", (id) => {
  if (insets.has(id)) focusInset(id);
});
// Its file was deleted. Edits to snippets inside it are still saved.
on("inset-deleted", async (id) => {
  const inset = insets.get(id);
  if (!inset) return;
  insets.delete(id);
  await closeInset(inset);
});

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

// A sidebar's title only opens and closes it. A right-click there picks it.
const onSidebarTitle = (e) => e.target.closest("summary") !== null;
preview.addEventListener("click", (e) => {
  if (!onSidebarTitle(e)) pickEmbed(e.target.closest(".embed"));
});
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
  if (onSidebarTitle(e)) return;
  const el = e.target.closest(".embed");
  if (el) {
    window.getSelection()?.removeAllRanges();
    openSnippet(el.dataset.id);
  }
});

// ================================================================ new snippets

// Where the caret is; null with text selected or several carets.
function caret({ editor }) {
  const at = editor.selection;
  return at && at.from === at.to ? at.from : null;
}

const tagText = (tag) => (tag.value == null ? tag.key : `${tag.key}=${tag.value}`);

let creating = 0; // snippets being created, already embedded

// An id for the next snippet, kept ready so that its embed can appear at once.
let nextId = null;
function reserveId() {
  nextId ??= invoke("unused_id");
  nextId.catch(() => (nextId = null)); // said when it is used
  return nextId;
}

// Create a snippet and put its embed in place of `text`, at `start`. `then` says
// what follows: "open" it, "name" it (its alt text is selected, to type over), or
// nothing. `content` is what it holds, if not what a new one starts with.
// The embed is put there first, so that typing can go on while the file is made.
async function createSnippet(file, { type: { name, kind }, text, start, content = null, then }) {
  const { entry, editor } = file;
  const failed = (e) => setMessage(`Could not create the ${name}: ${e}`, true);
  let id;
  try {
    id = await reserveId();
  } catch (e) {
    return failed(e);
  }
  nextId = null;
  reserveId();
  file.unnamed.set(id, name);
  creating += 1;
  editor.replace(start, start + text.length, `![${name}](${id})`);
  if (then === "name") editor.select(start + "![".length, start + "![".length + name.length);
  // Among the saves, so that none has an embed of a file that is not there.
  const made = await queue(async () => {
    try {
      const tags = [...(entry.parsed?.tags ?? []).map(tagText), name];
      return await invoke("create_file", { kind, tags, text: content, id });
    } catch (e) {
      const embed = referencesIn(editor.text).find((r) => r.id === id);
      if (embed) editor.replace(embed.start, embed.end, text);
      closeSuggestions();
      return failed(e);
    }
  });
  creating -= 1;
  requestRender();
  if (!made) return;
  const { entry: created, commitError, tagError } = made;
  if (tagError) setMessage(`Created ${created.name} without tags: ${tagError}`, true);
  if (commitError) setMessage(`Created ${created.name} but did not commit it: ${commitError}`, true);
  if (then !== "open") return;
  try {
    await invoke("open_document", { name: created.name });
  } catch (e) {
    setMessage(`Created ${created.name} but could not open it: ${e}`, true);
  }
}

// Move the selected text to a new math snippet, embedded in its place. Spaces
// at its ends stay in the document; an $equation$ loses its dollars. With nothing
// selected, an empty one is made and opened.
function mathFromSelection() {
  const file = active();
  const { entry, editor } = file;
  if (entry?.kind !== "document") {
    return setMessage("Math snippets can only be made in a Markdown document", true);
  }
  const at = editor.selection;
  if (!at) return setMessage("Math snippets are made from one selection at a time", true);
  const selected = editor.text.slice(at.from, at.to);
  const text = selected.trim();
  const start = at.from + (text ? selected.indexOf(text) : 0);
  const content = text.replace(/^(\$\$?)([^$]+)\1$/, "$2").trim() || null;
  const type = SNIPPET_TYPES.find((t) => t.kind === "formula");
  createSnippet(file, { type, text, start, content, then: content ? null : "open" });
}

// ================================================================ @ lists

// Typing "@" and part of an id or tag lists the snippets that match, to embed one.
// Typing "@@" lists the types of snippet, to create one.
const suggestView = $("suggest");
const MOST_SUGGESTED = 50;

let suggesting = null;     // { file, start, end, at, choose }: the text to replace; the option
                           // highlighted, -1 if none; and what choosing one does
let snippets = null;       // the corpus's files, read again for each "@"
let snippetsFor = null;    // where the "@" is, as { file, start }, that they were read for
let dismissed = null;      // an "@", as { file, start }, whose list was closed with Escape

function queryAtCaret(file) {
  const end = caret(file);
  if (file.entry?.kind !== "document" || end == null) return null;
  const query = QUERY_AT_CARET.exec(file.editor.text.slice(Math.max(0, end - 70), end))?.[1];
  if (query != null) return { file, query, start: end - query.length - 1, end };
  const type = TYPE_AT_CARET.exec(file.editor.text.slice(Math.max(0, end - 20), end))?.[1];
  return type == null ? null : { file, type: type.toLowerCase(), start: end - type.length - 2, end };
}

async function updateSuggestions(file) {
  const at = queryAtCaret(file);
  if (!at) {
    snippetsFor = dismissed = null;
    return closeSuggestions();
  }
  const same = (other) => other?.file === file && other.start === at.start;
  if (same(dismissed)) return;
  if (at.type != null) return suggestTypes(at);
  if (!same(snippetsFor)) {
    const reading = { file, start: at.start };
    snippetsFor = reading;
    snippets = null;
    try {
      const read = await invoke("list_snippets");
      if (snippetsFor !== reading) return; // another "@" by now
      snippets = read;
    } catch (e) {
      snippetsFor = null;
      return setMessage(`Listing snippets: ${e}`, true);
    }
    return updateSuggestions(file); // more may have been typed meanwhile
  }
  if (!snippets) return; // still reading
  const others = snippets.filter((s) => s.name !== file.entry.name);
  const found = suggestions(others, at.query, (file.entry.parsed?.tags ?? []).map(tagText));
  if (found.length === 0) return closeSuggestions();
  const embed = (i) => {
    const { entry: snippet, alt } = found[i];
    file.editor.replace(at.start, at.end, `![${alt}](${snippet.parsed.id})`);
  };
  const more = found.length > MOST_SUGGESTED ? `${found.length - MOST_SUGGESTED} more: keep typing` : "";
  suggesting = { ...at, at: 0, choose: embed };
  drawSuggestions(found.slice(0, MOST_SUGGESTED).map(snippetOption), more);
}

// The types whose names start with what is typed. Nothing is highlighted before
// a letter is, so that a stray key creates nothing.
function suggestTypes({ file, type: typed, start, end }) {
  const found = SNIPPET_TYPES.filter((t) => t.name.startsWith(typed));
  if (found.length === 0) return closeSuggestions();
  reserveId();
  const create = (i, key) => {
    const text = file.editor.text.slice(start, end);
    createSnippet(file, { type: found[i], text, start, then: key === "Enter" ? "open" : "name" });
  };
  suggesting = { file, start, end, at: typed ? 0 : -1, choose: create, space: true };
  drawSuggestions(found.map((t) => {
    const row = document.createElement("div");
    row.textContent = t.name;
    return row;
  }), "↩ new window · ⇥ name it here");
}

function closeSuggestions() {
  suggesting = null;
  suggestView.hidden = true;
}

function snippetOption({ entry: file, tags, own }) {
  const row = document.createElement("div");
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
  return row;
}

// Show the list, with a note under it if there is one.
function drawSuggestions(rows, note) {
  const { file: { editor }, start } = suggesting;
  rows.forEach((row, i) => {
    row.className = "option";
    row.setAttribute("role", "option");
    row.setAttribute("aria-selected", String(i === suggesting.at));
    row.addEventListener("click", () => chooseSuggestion(i, "click"));
  });
  suggestView.replaceChildren(...rows);
  if (note) {
    const last = document.createElement("div");
    last.className = "more";
    last.textContent = note;
    suggestView.append(last);
  }
  suggestView.hidden = false;
  suggestView.scrollTop = 0;
  // Below the "@", or above it where there is more room.
  const box = editor.view.coordsAtPos(start, 1);
  if (!box) return closeSuggestions(); // scrolled out of view
  const below = window.innerHeight - 26 - box.bottom - 8;
  const above = box.top - 8;
  const up = below < 160 && above > below;
  suggestView.style.maxHeight = `${Math.max(60, Math.min(260, up ? above : below))}px`;
  suggestView.style.top = up ? "auto" : `${box.bottom + 3}px`;
  suggestView.style.bottom = up ? `${window.innerHeight - box.top + 3}px` : "auto";
  suggestView.style.left = `${Math.max(4, Math.min(box.left, window.innerWidth - suggestView.offsetWidth - 4))}px`;
}

// Highlight the option `by` from the highlighted one, going around at the ends.
function moveSuggestion(by) {
  const rows = suggestView.querySelectorAll(".option");
  rows[suggesting.at]?.setAttribute("aria-selected", "false");
  const from = suggesting.at < 0 && by < 0 ? 0 : suggesting.at;
  suggesting.at = (from + by + rows.length) % rows.length;
  rows[suggesting.at].setAttribute("aria-selected", "true");
  rows[suggesting.at].scrollIntoView({ block: "nearest" });
}

function chooseSuggestion(i, key) {
  const { choose } = suggesting;
  closeSuggestions();
  choose(i, key);
}

// Before the editor's own keys.
$("source").addEventListener("keydown", (e) => {
  if (!suggesting || e.isComposing || e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return;
  const chooses = e.key === "Enter" || e.key === "Tab" || (e.key === " " && suggesting.space);
  if (chooses && suggesting.at >= 0) chooseSuggestion(suggesting.at, e.key);
  else if (e.key === "ArrowDown") moveSuggestion(1);
  else if (e.key === "ArrowUp") moveSuggestion(-1);
  else if (e.key === "Escape") {
    dismissed = suggesting;
    closeSuggestions();
  } else return;
  e.preventDefault();
  e.stopPropagation();
}, { capture: true });
// The caret left the "@…", by a click or the arrow keys.
function caretMoved(file) {
  if (suggesting?.file === file && queryAtCaret(file)?.end !== suggesting.end) closeSuggestions();
}
// A click in the list must not take the caret from the editor.
suggestView.addEventListener("mousedown", (e) => e.preventDefault());
page.editor.view.scrollDOM.addEventListener("scroll", closeSuggestions);

function edited(file, { typed }) {
  if (picked) drawPicked();
  if (typed && !file.editor.view.composing) updateSuggestions(file);
  else closeSuggestions();
  updateState();
  requestRender();
  clearTimeout(idleTimer);
  idleTimer = setTimeout(save, IDLE_SAVE_MS);
}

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
on("export", async () => {
  if (page.entry?.kind !== "document") return setMessage("Only Markdown pages can be exported", true);
  if (!(await save())) return setMessage("Not exported: some changes here could not be saved", true);
  await exportPdf(page.entry.name);
});
on("prelude-changed", requestRender);
// Another file was saved, created or deleted: embeds may show it.
on("snippets-changed", () => {
  if (page.entry?.kind === "document") requestRender();
});
on("renamed", (renamed) => {
  const inset = insets.get(renamed.parsed?.id);
  if (!inset) return void (page.entry = renamed);
  inset.entry = renamed;
  labelInset(inset);
});

onClose(async () => {
  if (await save()) return true;
  return confirmAction(
    `${insets.size > 0 ? "Some changes here" : "This file"} could not be saved. Close anyway and lose the unsaved changes?`,
    "Unsaved changes",
    "Close Anyway",
  );
});

invoke("read_document")
  .then((read) => {
    showFile(page, read);
    view.classList.toggle("plain", PLAIN.has(read.kind));
    updateState();
    requestRender();
    if (read.kind === "document") reserveId();
    page.editor.view.focus();
  })
  .catch((e) => setFileProblem(page, "read", `Could not open the file: ${e}`));
