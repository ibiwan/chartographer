// The home window: the corpus's files on the left, details of the selected
// file on the right. Single-click a file to inspect it; double-click to open
// it in a window of its own (document.js).
//
// Closing this window closes the corpus: every document window saves and
// closes with it.

const corpusName = $("corpus-name");
const fileList = $("file-list");
const newFormula = $("new-formula");
const newDocument = $("new-document");
const inspector = $("inspector");

const PREVIEW_LINES = 20;
const SAVE_TIMEOUT_MS = 10_000;
const EXT = { formula: "typ", document: "md", text: "txt", graphic: "svg" };

let files = [];            // listing from the backend (with commit state)
let tagStats = null;       // tag frequencies across the corpus
let selected = null;       // name of the highlighted file
let selectedKey = null;    // which of its rows was picked (a file can have several)
let marked = new Set();    // names picked together, `selected` last; empty unless several are
let rows = [];             // the file list's rows as drawn, from tree.js
let documents = [];        // open files: { label, name, dirty, inset }, an inset being inside another's window
// Commits made from this window that failed: name -> "created" | "corpus", or
// for a rename { change: "tags" | "moved" | "imported", from }. Retried
// whenever the files are listed. (Documents retry their own saves.)
const failedCommits = new Map();
// Renames this session (old name -> new), so queued tag edits find their file.
const renames = new Map();
let tagOps = Promise.resolve();
let inspectSeq = 0;        // latest inspector refresh; older ones give up

function clearProblems() {
  for (const key of [...problems.keys()]) setProblem(key, null);
}

// ================================================================ marks

const documentFor = (name) => documents.find((d) => d.name === name);

// Unsaved (a full dot): edits exist only in memory (in the file's window).
// Uncommitted (a ring): the file on disk is not in the corpus repo's last commit
//   (per git status, so edits made outside the app count too).
const MARKS = {
  unsaved: "Unsaved changes",
  uncommitted: "Saved, but not committed",
};

function markFor(name) {
  if (documentFor(name)?.dirty) return "unsaved";
  if (files.find((f) => f.name === name)?.uncommitted) return "uncommitted";
  return "";
}

function applyMark(el, name) {
  const state = markFor(name);
  const mark = el.querySelector(".mark");
  mark.className = `mark ${state}`.trim();
  mark.title = MARKS[state] ?? "";
}

function newMark() {
  const mark = document.createElement("span");
  mark.className = "mark";
  return mark;
}

function updateStatus() {
  for (const li of fileList.children) {
    if (!li.dataset.name) continue;
    // The picked row, and the file's other places in the tree more faintly.
    const isSelected = li.dataset.name === selected;
    const isPicked = isSelected && li.dataset.key === selectedKey;
    const on = marked.size > 0 ? marked.has(li.dataset.name) : isPicked;
    li.classList.toggle("selected", on);
    li.classList.toggle("also-selected", isSelected && !on);
    li.setAttribute("aria-selected", String(on));
    li.classList.toggle("open", documentFor(li.dataset.name) != null);
    applyMark(li, li.dataset.name);
  }
  const unsaved = documents.filter((d) => d.dirty).length;
  const windows = documents.filter((d) => !d.inset).length;
  const parts = [windows && `${windows} open`, unsaved && `${unsaved} unsaved`];
  saveState.textContent = parts.filter(Boolean).join(" · ");
}

// The inspector's commit line, kept current without redrawing the rest.
function updateInspectorState() {
  const el = inspector.querySelector(".state");
  if (!el || !selected) return;
  const mark = markFor(selected);
  el.textContent =
    mark === "unsaved" ? "Unsaved changes in its window"
    : mark === "uncommitted" ? "Saved, but not committed"
    : problems.has("git") ? "Commit state unknown"
    : "Committed";
}

on("documents", (open) => {
  documents = open;
  updateStatus();
  updateInspectorState();
});

// ================================================================ layout

makeSplitter($("splitter"), document.querySelector(".app"), () => ({ name: "files-width" }));

// ================================================================ document windows

async function openDocument(entry) {
  if (entry.kind === "other") {
    setMessage(`${entry.name}: only .typ, .md, .txt and .svg files can be opened`, true);
    return;
  }
  try {
    await invoke("open_document", { name: entry.name });
    clearMessage("info");
  } catch (e) {
    setMessage(`Opening ${entry.name}: ${e}`, true);
  }
}

let saveToken = 0;
const saveWaiters = new Map(); // token -> resolve
on("save-done", ({ token, ok }) => saveWaiters.get(token)?.(ok));

// Have a document window save. Resolves to whether its edits are on disk; no
// answer in time counts as not.
async function saveDocument(doc) {
  const token = ++saveToken;
  let timer;
  const answer = new Promise((resolve) => {
    saveWaiters.set(token, resolve);
    timer = setTimeout(() => resolve(false), SAVE_TIMEOUT_MS);
  });
  try {
    await emitTo(doc.label, "save-now", token);
    return await answer;
  } catch (e) {
    setMessage(`Saving ${doc.name}: ${e}`, true);
    return false;
  } finally {
    clearTimeout(timer);
    saveWaiters.delete(token);
  }
}

// Cmd/Ctrl+S here saves the whole corpus: edits in every window, then whatever is
// not committed, such as files changed outside the app.
async function saveAll() {
  await tagOps;
  const dirty = (await invoke("open_documents")).filter((d) => d.dirty);
  const saved = await Promise.all(dirty.map(saveDocument));
  await refreshFiles();
  const waiting = files.filter((f) => f.uncommitted && f.kind !== "other" && !failedCommits.has(f.name));
  for (const { name } of waiting) {
    const { commitError } = await invoke("retry_commit", { name, change: "saved", from: null });
    noteCommit(name, "saved", commitError);
  }
  if (waiting.length > 0) await refreshFiles();
  const unsaved = dirty.filter((_, i) => !saved[i]).map((d) => d.name);
  if (unsaved.length > 0) setMessage(`Could not save ${unsaved.join(", ")}`, true);
  else if (!files.some((f) => f.uncommitted && f.kind !== "other")) setMessage("Everything is saved and committed");
}

document.addEventListener("keydown", (e) => {
  const mac = /Mac/.test(navigator.platform || navigator.userAgent);
  const mod = mac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
  if (!mod || e.altKey || e.shiftKey || e.key.toLowerCase() !== "s") return;
  e.preventDefault();
  if (!e.repeat && !newFormula.disabled) saveAll().catch((err) => setMessage(`Saving: ${err}`, true));
});

// Close every document, asking first if any has unsaved changes, or if `always`, and
// again if any cannot be saved. They open again with the corpus. Resolves to false
// if the user cancelled.
async function closeDocuments(title, action, { always = false } = {}) {
  documents = await invoke("open_documents");
  if (documents.length === 0) return true;
  const windows = documents.filter((d) => !d.inset).length;
  const unsaved = documents.filter((d) => d.dirty).length;
  const text = [
    always && `${windows} other window${windows === 1 ? " is" : "s are"} open and will close too.`,
    unsaved > 0 && `${unsaved} open document${unsaved === 1 ? " has" : "s have"} unsaved changes, which will be saved first.`,
  ].filter(Boolean).join(" ");
  if (text && !(await confirmAction(text, title, action))) return false;
  const open = await invoke("open_documents"); // some may have closed meanwhile
  const saved = await Promise.all(open.map(saveDocument));
  const failed = open.filter((_, i) => !saved[i]).map((d) => d.name);
  if (failed.length > 0) {
    const lose = `Could not save:\n${failed.join("\n")}\n\nContinue anyway and lose those changes?`;
    if (!(await confirmAction(lose, "Unsaved changes", `${action} Anyway`))) return false;
  }
  await invoke("close_documents");
  return true;
}

// ================================================================ corpus

function noteCommit(name, change, commitError) {
  if (commitError) {
    failedCommits.set(name, change);
    const what = change === "deleted" ? "deleted, but the deletion is" : "saved but";
    setProblem(`commit:${name}`, `${name} ${what} not committed: ${commitError}`);
  } else {
    failedCommits.delete(name);
    setProblem(`commit:${name}`, null);
  }
}

function noteListing(listing) {
  setProblem("git", listing.gitError && `Commit state unknown: ${listing.gitError}`);
  // The math prelude may have changed: every formula on screen depends on it.
  const settings = (list) => list.find((f) => f.kind === "settings")?.modified;
  const preludeChanged = files.length > 0 && settings(files) !== settings(listing.files);
  const shown = () => JSON.stringify([files.find((f) => f.name === selected), [...marked]]);
  const before = preludeChanged ? null : shown();
  noteImports(listing.imports ?? []);
  setFiles(listing.files);
  const after = shown();
  // Never redraw under a tag being typed; finishing that edit redraws.
  const typing = inspector.querySelector(".tag-input:not(:disabled)");
  if (before !== after && !typing) renderInspector(selected);
  else updateInspectorState();
  if (preludeChanged) {
    for (const d of documents) {
      emitTo(d.label, "prelude-changed").catch((e) => setMessage(`Updating ${d.name}: ${e}`, true));
    }
  }
}

// Whenever the backend lists the corpus, files with non-conforming names are
// moved to the incoming folder, and everything there is imported (renamed
// into the corpus). Steps arrive in order, so a stray's two steps chain.
function noteImports(steps) {
  for (const key of [...problems.keys()]) if (key.startsWith("import:")) setProblem(key, null);
  const done = [];
  for (const step of steps) {
    if (step.to) {
      // If an earlier step's commit failed, git still knows the older path.
      const from = followRename(step.from, step.to) ?? step.from;
      const change = step.step === "moved" ? "moved" : "imported";
      noteCommit(step.to, { change, from }, step.commitError);
      if (step.step === "imported") done.push(step);
    }
    setProblem(`import:${step.from}`, step.error);
  }
  const base = (path) => path.split("/").pop();
  if (done.length === 1) setMessage(`Imported ${base(done[0].from)} as ${done[0].to}`);
  else if (done.length > 1) setMessage(`Imported ${done.length} files`);
}

// A file was renamed (tags edited, or imported): everything that refers to
// it by name here follows. (The backend tells its window.)
function followRename(from, to) {
  renames.set(from, to);
  renames.delete(to); // a current name again, if it was ever an old one
  if (selected === from) selected = to;
  if (marked.delete(from)) marked.add(to);
  const pending = failedCommits.get(from);
  failedCommits.delete(from);
  setProblem(`commit:${from}`, null);
  // An earlier rename that never got committed: its old name is the one git knows.
  return typeof pending === "object" ? pending.from : null;
}

function currentName(name) {
  const seen = new Set();
  while (renames.has(name) && !seen.has(name)) {
    seen.add(name);
    name = renames.get(name);
  }
  return name;
}

function showCorpus(corpus) {
  if (!corpus) return;
  corpusName.textContent = corpus.name;
  corpusName.title = corpus.root;
  corpusName.classList.remove("muted");
  newFormula.disabled = newDocument.disabled = false;
  failedCommits.clear();
  renames.clear();
  clearProblems();
  selected = null;
  marked.clear();
  files = [];
  loadCollapsed(corpus.root);
  noteListing(corpus);
  inspect(null);
  if (corpus.commitError) noteCommit(corpus.marker, "corpus", corpus.commitError);
}

// Reopen the documents that were open when this corpus was last closed.
async function restoreDocuments() {
  try {
    const problems = await invoke("restore_documents");
    if (problems.length > 0) setMessage(`Not reopened: ${problems.join("; ")}`, true);
  } catch (e) {
    setMessage(`Reopening documents: ${e}`, true);
  }
}
on("placements-saved", (error) => {
  setProblem("placements", error && `Open windows will not be remembered: ${error}`);
});

async function openCorpus() {
  try {
    const picked = await invoke("pick_corpus");
    if (!picked) return;
    if (!(await closeDocuments("Switch corpus?", "Switch"))) return;
    showCorpus(await invoke("switch_corpus", picked));
    await restoreDocuments();
  } catch (e) {
    setMessage(`Opening a corpus: ${e}`, true);
  }
}

async function retryCommits() {
  for (const [name, change] of [...failedCommits]) {
    try {
      const { change: kind, from } = typeof change === "object" ? change : { change };
      const { commitError } = await invoke("retry_commit", { name, change: kind, from: from ?? null });
      noteCommit(name, change, commitError);
    } catch (e) {
      setProblem(`commit:${name}`, `Retrying the commit of ${name}: ${e}`);
    }
  }
}

async function refreshFiles() {
  if (newFormula.disabled) return; // no corpus
  await retryCommits();
  try {
    noteListing(await invoke("list_files"));
    setProblem("list", null);
  } catch (e) {
    setProblem("list", `Could not list files: ${e}`);
  }
}

// ================================================================ tags

// Tags sort by how widely their key is used across the corpus (more files
// first), then by how often the value is used within that key, then by name.
function computeTagStats(entries) {
  const keys = new Map();
  const values = new Map();
  for (const entry of entries) {
    const seen = new Set();
    for (const tag of entry.parsed?.tags ?? []) {
      seen.add(tag.key);
      const v = tagText(tag);
      values.set(v, (values.get(v) ?? 0) + 1);
    }
    for (const key of seen) keys.set(key, (keys.get(key) ?? 0) + 1);
  }
  return { keys, values };
}

function sortedTags(tags) {
  const k = (t) => tagStats.keys.get(t.key) ?? 0;
  const v = (t) => tagStats.values.get(tagText(t)) ?? 0;
  return [...tags].sort(
    (a, b) =>
      k(b) - k(a) ||
      a.key.localeCompare(b.key) ||
      v(b) - v(a) ||
      (a.value ?? "").localeCompare(b.value ?? "", undefined, { numeric: true }),
  );
}

const tagText = (tag) => (tag.value == null ? tag.key : `${tag.key}=${tag.value}`);

function pill(text, className = "") {
  const el = document.createElement("span");
  el.className = `pill ${className}`.trim();
  el.textContent = text;
  return el;
}

// The type pill: the role if the extension has one, else the extension.
function typeLabel(entry) {
  if (entry.kind !== "other") return entry.kind;
  const dot = entry.name.lastIndexOf(".");
  return dot > 0 ? entry.name.slice(dot + 1) : "no extension";
}

// ================================================================ file list

function setFiles(entries) {
  // Leave identical rows alone, so a refresh cannot swallow a click.
  if (files.length > 0 && JSON.stringify(entries) === JSON.stringify(files)) return updateStatus();
  files = entries;
  // Those that are gone are no longer picked.
  const left = [...marked].filter(entryFor);
  marked = new Set(left.length > 1 ? left : []);
  if (left.length > 0 && !left.includes(selected)) selected = left.at(-1);
  tagStats = computeTagStats(files);
  drawFiles();
}

// ---- tree or flat list

const treeToggle = $("tree-toggle");
const VIEW_KEY = "files-view";
let treeView = localStorage.getItem(VIEW_KEY) !== "flat";
let corpusRoot = "";
let collapsed = new Set(); // keys of closed rows; everything else is open

const collapsedKey = () => `files-collapsed:${corpusRoot}`;

function loadCollapsed(root) {
  corpusRoot = root;
  try {
    collapsed = new Set(JSON.parse(localStorage.getItem(collapsedKey()) ?? "[]"));
  } catch {
    collapsed = new Set(); // unreadable: only which rows were closed is lost
  }
}

function setCollapsed(key, closed) {
  if (closed) collapsed.add(key);
  else collapsed.delete(key);
  localStorage.setItem(collapsedKey(), JSON.stringify([...collapsed]));
}

treeToggle.setAttribute("aria-pressed", String(treeView));
treeToggle.addEventListener("click", () => {
  treeView = !treeView;
  localStorage.setItem(VIEW_KEY, treeView ? "tree" : "flat");
  treeToggle.setAttribute("aria-pressed", String(treeView));
  drawFiles();
  showSelectedRow();
});

function drawFiles() {
  const top = fileList.scrollTop;
  rows = treeView ? treeRows(files, collapsed) : flatRows(files);
  if (files.length === 0) {
    const li = document.createElement("li");
    li.className = "empty";
    li.textContent = "No files yet.";
    fileList.replaceChildren(li);
    return;
  }
  fileList.replaceChildren(...rows.map(treeRow));
  fileList.scrollTop = top;
  pickRow();
  updateStatus();
}

// Settle which row stands for the selected file: the one last picked if it is
// still there, else the file's first.
function pickRow() {
  const mine = rows.filter((r) => r.entry && r.entry.name === selected);
  if (!mine.some((r) => r.key === selectedKey)) selectedKey = mine[0]?.key ?? null;
}

// Open whatever hides the selected file, if none of its rows are showing.
function revealSelected() {
  if (!selected || !entryFor(selected) || rows.some((r) => r.entry?.name === selected)) return;
  const row = treeRows(files, new Set()).find((r) => r.entry?.name === selected);
  if (!row) return;
  for (const key of row.ancestors) setCollapsed(key, false);
  drawFiles();
}

function showSelectedRow() {
  fileList.querySelector("li.selected")?.scrollIntoView({ block: "nearest" });
}

// Close or open a row. Closing one above the picked row picks it instead, so
// the selection never disappears.
function toggleRow(row, closed) {
  setCollapsed(row.key, closed);
  const picked = rows.find((r) => r.key === selectedKey);
  const swallowed = closed && picked?.ancestors.includes(row.key);
  drawFiles();
  if (swallowed && row.entry) inspect(row.entry.name, row.key);
}

// One row of the list: a file, a reference with no file, or a group heading.
function treeRow(row) {
  let li;
  if (row.entry) {
    li = fileRow(row.entry, row.hiddenTags);
  } else {
    li = document.createElement("li");
    li.classList.add(row.group ? "group" : "broken");
    li.append(newMark());
    const label = document.createElement("span");
    label.className = "label";
    label.textContent = row.group ?? row.problem;
    if (row.id) {
      const id = document.createElement("span");
      id.className = "id";
      id.textContent = row.id;
      li.append(id);
    }
    li.append(label);
    li.title = row.group ? "Files that embed nothing and that nothing embeds" : [row.id, row.problem].filter(Boolean).join(": ");
  }
  li.dataset.key = row.key;
  li.setAttribute("role", "treeitem");
  li.setAttribute("aria-level", String(row.depth + 1));
  if (treeView && row.entry?.kind !== "settings") {
    li.style.paddingLeft = `${4 + row.depth * 14}px`;
    const twist = document.createElement("span");
    twist.className = "twist";
    if (row.expandable) {
      twist.classList.add("on");
      twist.classList.toggle("down", row.open);
      twist.innerHTML = '<svg viewBox="0 0 12 12"><path d="M3 1.5 L10 6 L3 10.5 Z"/></svg>';
      li.setAttribute("aria-expanded", String(row.open));
    }
    li.prepend(twist);
  }
  const meta = li.querySelector(".meta");
  const badge = (text, title) => {
    const span = document.createElement("span");
    span.className = "count";
    span.textContent = text;
    span.title = title;
    meta.before(span);
  };
  if (row.loop) badge("↺", "Circular reference: this file is already above, so it stops here");
  if (row.callers > 1) badge(`×${row.callers}`, `Embedded by ${row.callers} documents`);
  return li;
}

// Its tags, then in small print its id and extension. `hidden` holds tags not to
// repeat, as text: those the parent row's file has.
function fileRow(entry, hidden = null) {
  const li = document.createElement("li");
  li.dataset.name = entry.name;
  li.title = entry.name;
  li.setAttribute("role", "option");
  li.classList.toggle("other", entry.kind === "other");
  li.append(newMark());
  const meta = document.createElement("span");
  meta.className = "meta";

  if (entry.kind === "settings") {
    // The corpus settings file, pinned above the snippets.
    li.classList.add("settings");
    li.title = `${entry.name}: corpus settings, including the math prelude`;
    const n = document.createElement("span");
    n.className = "settings-name";
    n.textContent = entry.name;
    li.append(n);
  } else if (entry.parsed) {
    const id = document.createElement("span");
    id.className = "id";
    id.textContent = entry.parsed.id;
    // Tags clip where the small print starts.
    const tags = document.createElement("span");
    tags.className = "tags";
    for (const tag of sortedTags(entry.parsed.tags)) {
      if (!hidden?.has(tagText(tag))) tags.append(pill(tagText(tag)));
    }
    // With no tags to show, the id stands in for them.
    if (tags.childElementCount === 0) tags.append(id);
    else meta.append(id);
    li.append(tags);
  } else {
    const n = document.createElement("span");
    n.className = "unparsed";
    n.textContent = entry.name;
    li.append(n);
  }

  const ext = document.createElement("span");
  ext.className = "ext";
  ext.textContent = EXT[entry.kind] ?? "";
  meta.append(ext);
  li.append(meta);
  return li;
}

const rowName = (e) => e.target.closest("li[data-name]")?.dataset.name;
const entryFor = (name) => files.find((f) => f.name === name);
const rowFor = (e) => rows.find((r) => r.key === e.target.closest("li")?.dataset.key);
const onTwist = (e) => e.target.closest(".twist.on") != null;

// Clicking a file inspects it; its triangle (or a group's heading) opens and
// closes it; clicking empty space deselects. Cmd/Ctrl-click adds or takes out one
// file, Shift-click picks all from the last one clicked.
fileList.addEventListener("click", (e) => {
  const row = rowFor(e);
  if (row?.entry && !onTwist(e) && (e.metaKey || e.ctrlKey || e.shiftKey)) {
    if (e.shiftKey) markTo(row);
    else toggleMark(row);
  } else if (row?.expandable && (onTwist(e) || row.group)) toggleRow(row, row.open);
  else if (row?.entry) inspect(row.entry.name, row.key);
  else if (!row) inspect(null);
});

// Several files picked together, to delete at once. The corpus settings cannot be.
const markable = (row) => row.entry && row.entry.kind !== "settings";

// `at` is the row that was clicked, or null to keep the one before.
function mark(names, at = null) {
  marked = new Set(names);
  if (marked.size < 2) return inspect([...marked][0] ?? null);
  if (at) [selected, selectedKey] = [at.entry.name, at.key];
  updateStatus();
  renderInspector(selected);
}

function toggleMark(row) {
  if (!markable(row)) return;
  const names = new Set(marked.size > 0 ? marked : [selected].filter((n) => n && entryFor(n)?.kind !== "settings"));
  const { name } = row.entry;
  if (names.delete(name)) return mark(names, names.has(selected) ? null : rows.find((r) => r.entry && names.has(r.entry.name)));
  mark(names.add(name), row);
}

function markTo(row) {
  const from = rows.findIndex((r) => r.key === selectedKey);
  const to = rows.indexOf(row);
  if (from < 0) return inspect(row.entry.name, row.key);
  mark(rows.slice(Math.min(from, to), Math.max(from, to) + 1).filter(markable).map((r) => r.entry.name));
}

// Every file under a group heading, even if it is closed.
function markGroup(group) {
  const all = treeRows(files, new Set()).filter((r) => r.entry && r.ancestors[0] === group.key);
  mark(all.map((r) => r.entry.name), all[0]);
}

// Right-click: select the file and show its menu (Open, Show in Finder,
// Export PDF, Delete), or one for all that are picked if it is one of them. On a group's
// heading, pick what is in it. The choice comes back as a "file-menu" event.
fileList.addEventListener("contextmenu", (e) => {
  e.preventDefault();
  const row = rowFor(e);
  if (row?.group) markGroup(row);
  const name = row?.group ? selected : rowName(e);
  if (!name) return;
  if (marked.has(name)) {
    invoke("files_menu", { count: marked.size }).catch((err) => setMessage(`File menu: ${err}`, true));
    return;
  }
  inspect(name, row?.group ? null : row?.key);
  invoke("file_menu", { name }).catch((err) => setMessage(`File menu: ${err}`, true));
});

on("file-menu", ({ action, name }) => {
  if (action === "delete-all") return deleteFiles([...marked]);
  const entry = entryFor(name);
  if (!entry) return setMessage(`${name} is no longer in the corpus`, true);
  if (action === "open") openDocument(entry);
  else if (action === "reveal") invoke("reveal_file", { name }).catch((e) => setMessage(`Showing ${name}: ${e}`, true));
  else if (action === "export") exportFile(entry);
  else if (action === "delete") deleteFiles([name]);
});

// Export PDF in the menu bar, with this window in front.
on("export", () => {
  const entry = entryFor(selected);
  if (!entry) return setMessage("Select a page to export first", true);
  exportFile(entry);
});

async function exportFile(entry) {
  if (entry.kind !== "document") return setMessage("Only Markdown pages can be exported", true);
  const doc = documentFor(entry.name);
  if (doc && !(await saveDocument(doc))) return setMessage(`Not exported: ${entry.name} has changes that could not be saved`, true);
  await exportPdf(entry.name);
}

// Documents that embed any of `names` and are not among them: their references
// will show an error.
function callersOutside(names) {
  const ids = new Set(names.map((n) => entryFor(n)?.parsed?.id).filter(Boolean));
  return files.filter((f) => !names.includes(f.name) && f.embeds.some((e) => ids.has(e.id)));
}

// A list for a question: the first few, then how many more.
function someNames(names) {
  const SHOWN = 12;
  const more = names.length - SHOWN;
  return names.slice(0, more > 1 ? SHOWN : names.length).join("\n") + (more > 1 ? `\n… and ${more} more` : "");
}

// Delete files, after asking once for all of them. Each one's contents are
// committed first, so the corpus repo's history keeps them; open windows save and
// close first. One that fails does not stop the others.
async function deleteFiles(names) {
  if (names.length === 0) return;
  const one = names.length === 1;
  const its = one ? "Its" : "Their";
  const docs = names.map(documentFor).filter(Boolean);
  const callers = callersOutside(names).map((f) => f.name);
  const ok = await confirmAction(
    [
      one ? `Delete ${names[0]}?` : `Delete these ${names.length} files?\n\n${someNames(names)}`,
      `${its} current contents stay in the corpus repo's history.`,
      docs.length > 0 && (one ? "Its window will save and close." : `${docs.length} of them open here will save and close.`),
      callers.length > 0 && `Still embedded, where an error will show instead, in:\n${someNames(callers)}`,
    ].filter(Boolean).join("\n\n"),
    one ? "Delete file?" : `Delete ${names.length} files?`,
    "Delete",
  );
  if (!ok) return;
  const saved = await Promise.all(docs.map(saveDocument));
  const unsaved = docs.filter((_, i) => !saved[i]).map((d) => d.name);
  if (unsaved.length > 0) {
    const lose = `Could not save:\n${someNames(unsaved)}\n\nDelete anyway, losing the unsaved changes?`;
    if (!(await confirmAction(lose, "Unsaved changes", "Delete Anyway"))) return;
  }

  const deleted = [];
  const failed = []; // "name: why"
  // Resolves to why the contents could not be committed first, if they could not.
  const remove = async (name, force) => {
    try {
      const result = await invoke("delete_file", { name, force });
      if (!result.deleted) return result.keepError;
      deleted.push(name);
      failedCommits.delete(name);
      setProblem(`commit:${name}`, null);
      if (result.commitError) noteCommit(name, "deleted", result.commitError);
    } catch (e) {
      failed.push(`${name}: ${e}`);
    }
    return null;
  };
  const uncommitted = [];
  for (const [i, name] of names.entries()) {
    if (!one) setMessage(`Deleting ${i + 1} of ${names.length}…`);
    const why = await remove(name, false);
    if (why != null) uncommitted.push({ name, why });
  }
  if (uncommitted.length > 0) {
    const lose = `Current contents could not be committed first:\n${someNames(uncommitted.map((u) => `${u.name}: ${u.why}`))}\n\n` +
      "Delete anyway? Changes since the last commit could not be recovered.";
    if (await confirmAction(lose, "Not committed", "Delete Anyway")) {
      for (const { name } of uncommitted) await remove(name, true);
    } else {
      failed.push(...uncommitted.map((u) => `${u.name}: kept`));
    }
  }

  if (deleted.includes(selected)) inspect(null);
  const done = deleted.length === 1 ? `Deleted ${deleted[0]}` : `Deleted ${deleted.length} files`;
  if (failed.length > 0) setMessage(`${deleted.length > 0 ? `${done}. ` : ""}Not deleted: ${failed.join("; ")}`, true);
  else setMessage(done);
  refreshReferencedBy();
  await refreshFiles();
}

fileList.addEventListener("dblclick", (e) => {
  if (onTwist(e) || e.metaKey || e.ctrlKey || e.shiftKey) return;
  const entry = entryFor(rowName(e));
  if (entry) openDocument(entry);
});

// Up and Down move the selection (and the inspector follows); Right opens a
// row, then goes into it; Left closes it, then goes to its parent; Enter opens
// the file.
fileList.addEventListener("keydown", (e) => {
  if (e.metaKey || e.ctrlKey || e.altKey) return;
  if (e.key === "Escape" && marked.size > 0) return inspect(selected, selectedKey);
  const stops = rows.filter((r) => r.entry);
  if (stops.length === 0) return;
  const i = stops.findIndex((r) => r.key === selectedKey && r.entry.name === selected);
  const row = stops[i];
  const go = (to) => {
    if (!to) return;
    inspect(to.entry.name, to.key);
    showSelectedRow();
  };
  if (e.key === "ArrowDown" || e.key === "ArrowUp") {
    e.preventDefault();
    const next = e.key === "ArrowDown" ? Math.min(i + 1, stops.length - 1) : Math.max(i - 1, 0);
    go(stops[i < 0 ? 0 : next]);
  } else if (e.key === "ArrowRight" && row) {
    e.preventDefault();
    if (row.expandable && !row.open) toggleRow(row, false);
    else if (row.expandable) go(stops.find((r) => r.ancestors.at(-1) === row.key));
  } else if (e.key === "ArrowLeft" && row) {
    e.preventDefault();
    if (row.expandable && row.open) toggleRow(row, true);
    else go(stops.find((r) => r.key === row.ancestors.at(-1)));
  } else if (e.key === "Enter" && selected && marked.size === 0) {
    e.preventDefault();
    const entry = entryFor(selected);
    if (entry) openDocument(entry);
  }
});

async function createFile(kind) {
  try {
    const { entry, commitError } = await invoke("create_file", { kind });
    noteCommit(entry.name, "created", commitError);
    await refreshFiles();
    inspect(entry.name);
    await openDocument(entry);
  } catch (e) {
    setMessage(`Creating a ${kind}: ${e}`, true);
  }
}

// ================================================================ inspector

// `key` says which of the file's rows was picked, when one was.
function inspect(name, key = null) {
  marked.clear();
  selected = name;
  if (key) selectedKey = key;
  revealSelected();
  pickRow();
  updateStatus();
  renderInspector(name);
}

// The inspector for several files: what they are, and deleting them.
function markedView() {
  const view = document.createElement("div");
  const h2 = document.createElement("h2");
  h2.className = "several";
  h2.textContent = `${marked.size} files`;
  const list = document.createElement("ul");
  list.className = "file-list callers";
  for (const name of marked) list.append(fileRow(entryFor(name)));
  const remove = document.createElement("button");
  remove.type = "button";
  remove.className = "delete-all";
  remove.textContent = `Delete ${marked.size} Files…`;
  remove.addEventListener("click", () => deleteFiles([...marked]));
  view.append(h2, list, remove);
  return view;
}

async function renderInspector(name) {
  const my = ++inspectSeq;
  const entry = name && entryFor(name);
  const view = document.createElement("div");

  if (marked.size > 0) {
    inspector.replaceChildren(markedView());
    return;
  }
  if (!entry) {
    const empty = document.createElement("p");
    empty.className = "empty";
    empty.textContent = name
      ? `${name} is no longer in the corpus.`
      : "Select a file to see its details. Double-click to open it.";
    view.append(empty);
    inspector.replaceChildren(view);
    return;
  }

  // Heading: the id, or the whole filename when it does not parse.
  const h2 = document.createElement("h2");
  h2.textContent = entry.parsed?.id ?? entry.name;
  h2.classList.toggle("unparsed", !entry.parsed);
  view.append(h2);
  if (entry.parsed) {
    const fn = document.createElement("div");
    fn.className = "filename";
    fn.textContent = entry.name;
    view.append(fn);
  }

  // Pills: type first (fixed), then tags by corpus frequency, editable.
  const pills = document.createElement("div");
  pills.className = "pills";
  pills.append(pill(typeLabel(entry), "type"));
  view.append(pills);
  if (entry.parsed) {
    const hint = document.createElement("div");
    hint.className = "tag-hint";
    hint.hidden = true;
    hint.textContent = "a–z  0–9  space  .  -  _   and one = for key=value  ·  Enter saves, Esc cancels";
    for (const tag of sortedTags(entry.parsed.tags)) pills.append(tagPill(entry.name, tagText(tag), hint));
    const add = document.createElement("button");
    add.type = "button";
    add.className = "pill add";
    add.title = "Add a tag";
    add.textContent = "+";
    add.addEventListener("click", () => editInPlace(add, entry.name, null, hint));
    pills.append(add);
    view.append(hint);
  } else {
    view.append(
      note(
        entry.kind === "settings"
          ? "Corpus settings. The [math] prelude here is placed before every formula when it renders."
          : "Tags can be edited once this file is imported (it has no id yet).",
      ),
    );
  }

  const state = document.createElement("div");
  state.className = "state";
  view.append(state);

  const renderable = ["formula", "document", "graphic"].includes(entry.kind);
  let renderSlot = null;
  if (renderable) {
    view.append(heading("Rendered"));
    renderSlot = document.createElement("div");
    view.append(renderSlot);
  }
  view.append(heading("Referenced by"));
  const refsSlot = document.createElement("div");
  refsSlot.className = "referenced-by";
  refsSlot.dataset.name = name;
  view.append(refsSlot);
  view.append(heading("Content"));
  const contentSlot = document.createElement("div");
  view.append(contentSlot);

  inspector.replaceChildren(view);
  updateInspectorState();
  fillReferencedBy(refsSlot);

  // Contents: the start of the file on disk.
  let peek;
  try {
    peek = await invoke("peek_file", { name });
  } catch (e) {
    if (my !== inspectSeq) return;
    contentSlot.append(note(`Could not read the file: ${e}`, true));
    renderSlot?.append(note("Not rendered: the file could not be read.", true));
    return;
  }
  if (my !== inspectSeq) return;
  const { text, truncated, size } = peek;

  // Content preview: the first lines, with a note when cut.
  if (text == null) {
    contentSlot.append(note(`Not text (${size} bytes).`));
  } else if (text === "") {
    contentSlot.append(note("Empty."));
  } else {
    const lines = text.split("\n");
    const pre = document.createElement("pre");
    pre.className = "content-preview";
    pre.textContent = lines.slice(0, PREVIEW_LINES).join("\n");
    contentSlot.append(pre);
    const more = lines.length - PREVIEW_LINES;
    if (more > 0 || truncated) {
      contentSlot.append(note(truncated ? "… more not shown" : `… ${more} more line${more === 1 ? "" : "s"}`));
    }
  }

  if (!renderSlot) return;
  if (text == null || truncated) {
    renderSlot.append(note("Too large or not text: open it to render."));
    return;
  }
  try {
    const result = await invoke("render_preview", { name, kind: entry.kind, text });
    if (my !== inspectSeq) return;
    showFitted(renderSlot, result);
  } catch (e) {
    if (my !== inspectSeq) return;
    renderSlot.append(note(`Could not render: ${e}`, true));
  }
}

// The documents that embed the inspected file, as rows like the file list's:
// double-click one to open it.
let refsSeq = 0;
async function fillReferencedBy(slot) {
  const my = ++refsSeq;
  const name = slot.dataset.name;
  let result;
  try {
    result = await invoke("referenced_by", { name });
  } catch (e) {
    if (my === refsSeq) slot.replaceChildren(note(`Could not look for references: ${e}`, true));
    return;
  }
  if (my !== refsSeq || !slot.isConnected) return;
  const { callers, errors } = result;
  const parts = [];
  if (callers == null) {
    parts.push(note("Nothing can embed it: it has no id."));
  } else if (callers.length === 0) {
    parts.push(note("No document embeds it."));
  } else {
    const list = document.createElement("ul");
    list.className = "file-list callers";
    for (const { entry, count } of callers) {
      const li = fileRow(entry);
      li.classList.toggle("open", documentFor(entry.name) != null);
      if (count > 1) {
        const n = document.createElement("span");
        n.className = "count";
        n.textContent = `×${count}`;
        n.title = `Embeds it ${count} times`;
        li.querySelector(".meta").before(n);
      }
      list.append(li);
    }
    // One click highlights a row; moving the inspector would swallow the
    // second click of a double-click.
    list.addEventListener("click", (e) => {
      const caller = rowName(e);
      for (const li of list.children) li.classList.toggle("selected", li.dataset.name === caller);
    });
    list.addEventListener("dblclick", (e) => {
      const entry = entryFor(rowName(e));
      if (entry) openDocument(entry);
    });
    parts.push(list);
  }
  for (const error of errors) parts.push(note(`Could not check ${error}`, true));
  slot.replaceChildren(...parts);
}

// A document was saved, created or deleted: who embeds what may have changed.
function refreshReferencedBy() {
  const slot = inspector.querySelector(".referenced-by");
  if (slot) fillReferencedBy(slot);
}

// ================================================================ tag editing

function tagPill(name, text, hint) {
  const el = pill("", "tag");
  const label = document.createElement("span");
  label.className = "text";
  label.textContent = text;
  label.title = "Click to edit";
  label.addEventListener("click", () => editInPlace(el, name, text, hint));
  const remove = document.createElement("button");
  remove.type = "button";
  remove.className = "remove";
  remove.title = "Remove tag";
  remove.textContent = "×";
  remove.addEventListener("click", () => editTags(name, (tags) => tags.filter((t) => t !== text)));
  el.append(label, remove);
  return el;
}

// Swap a pill (or the + button) for an input. Characters tags cannot hold
// are not accepted; the hint below flashes when one is typed or pasted.
function editInPlace(el, name, original, hint) {
  const input = document.createElement("input");
  input.className = "pill tag-input";
  input.value = original ?? "";
  input.spellcheck = false;
  input.autocomplete = "off";
  input.setAttribute("autocapitalize", "off");
  input.setAttribute("aria-label", original ? `Edit tag ${original}` : "New tag");
  const fit = () => (input.size = Math.max(8, input.value.length + 1));
  fit();
  el.replaceWith(input);
  hint.hidden = false;
  input.focus();
  input.select();

  let finished = false;
  const finish = (tag) => {
    if (finished) return;
    finished = true;
    hint.hidden = true;
    // Nothing to do: put the pill back as it was.
    if (tag == null || tag === original || (tag === "" && original == null)) {
      if (input.isConnected) input.replaceWith(el);
      return;
    }
    input.disabled = true;
    if (original != null && tag !== "") return void renameTag(name, original, tag);
    editTags(name, (tags) => {
      const rest = original == null ? tags : tags.filter((t) => t !== original);
      return tag === "" ? rest : [...rest, tag];
    });
  };

  input.addEventListener("input", () => {
    if (filterTagInput(input)) flash(hint);
    fit();
  });
  input.addEventListener("keydown", (e) => {
    if (e.key === "Enter") {
      e.preventDefault();
      const tag = finalTag(input.value);
      if (tag == null) flash(hint); // "key=" or "=value": keep editing
      else finish(tag);
    } else if (e.key === "Escape") {
      e.preventDefault();
      finish(null);
    }
  });
  // Leaving the field keeps a valid edit and drops an incomplete one.
  input.addEventListener("blur", () => finish(finalTag(input.value)));
}

// Keep only what a tag may hold: a–z 0–9 space . - _ and one =. Capitals are
// lowered. Returns whether anything was refused.
function filterTagInput(input) {
  const raw = input.value;
  const caret = input.selectionStart ?? raw.length;
  let out = "";
  let kept = 0;
  let refused = false;
  let eq = false;
  for (let i = 0; i < raw.length; i++) {
    const c = raw[i].toLowerCase();
    const ok = /^[a-z0-9 ._-]$/.test(c) || (c === "=" && !eq);
    if (!ok) {
      refused = true;
      continue;
    }
    if (c === "=") eq = true;
    out += c;
    if (i < caret) kept += 1;
  }
  if (out !== raw) {
    input.value = out;
    input.setSelectionRange(kept, kept);
  }
  return refused;
}

// The tag to save, "" for none, or null when it is incomplete.
function finalTag(value) {
  const tidy = (s) => s.trim().replace(/ +/g, " ");
  const i = value.indexOf("=");
  if (i < 0) return tidy(value);
  const [k, v] = [tidy(value.slice(0, i)), tidy(value.slice(i + 1))];
  if (!k && !v) return "";
  return k && v ? `${k}=${v}` : null;
}

// Any text as a tag, the way the backend's clean_tag does it: lowercase, drop
// characters tags cannot hold, keep the first "=", tidy spaces.
function cleanTag(text) {
  let out = "";
  let eq = false;
  for (const ch of text) {
    const c = /\s/.test(ch) ? " " : ch.toLowerCase();
    if (/^[a-z0-9 ._-]$/.test(c) && !(c === " " && out.endsWith(" "))) out += c;
    else if (c === "=" && !eq) {
      eq = true;
      out += "=";
    }
  }
  const i = out.indexOf("=");
  if (i < 0) return out.trim();
  const [k, v] = [out.slice(0, i).trim(), out.slice(i + 1).trim()];
  return k && v ? `${k}=${v}` : k || v;
}

// A document changed an embed's alt text. If the embedded file has a tag
// matching the old text, rename it to the new text; if it has no tags at
// all, give it the new text as its tag.
on("rename-tag", async ({ id, from, to }) => {
  const old = cleanTag(from);
  const tag = cleanTag(to);
  if (old === tag) return;
  await refreshFiles();
  const matches = files.filter((f) => f.parsed?.id === id);
  if (matches.length !== 1) return; // the embed itself shows a missing or shared id
  const [file] = matches;
  const tags = file.parsed.tags.map(tagText);
  const untagged = tags.length === 0;
  if (!untagged && !(old && tags.includes(old))) return; // alt text that was never a tag
  if (!tag) {
    const kept = untagged ? `Left ${id} untagged` : `Kept the tag "${old}" on ${id}`;
    setMessage(`${kept}: "${to}" has no characters a tag can hold`, true);
    return;
  }
  if (untagged) {
    if (await editTags(file.name, () => [tag])) setMessage(`Tagged ${id} "${tag}"`);
  } else {
    await renameTag(file.name, old, tag);
  }
});

// Tags that new snippets get: placeholders, until the user names the thing.
// "chart" was once the tag of drawings.
const DEFAULT_TAGS = [...SNIPPET_TYPES.map((t) => t.name), "chart"];

// Rename a tag on a file. A default tag is a placeholder, so naming it also
// renames it on the embedded files that inherited it (see inherit.js).
async function renameTag(name, from, to) {
  if (!(await editTags(name, (tags) => tags.map((t) => (t === from ? to : t))))) return;
  const file = entryFor(currentName(name));
  if (!file?.parsed) return;
  const heirs = DEFAULT_TAGS.includes(from) ? inheritedRenames(files, file.name, from, to) : [];
  let failed = 0;
  for (const heir of heirs) if (!(await editTags(heir.name, () => heir.tags))) failed += 1;
  if (failed > 0) return; // the message says what went wrong
  const also = heirs.length === 0 ? "" : ` and ${heirs.length} file${heirs.length === 1 ? "" : "s"} that inherited it`;
  setMessage(`Renamed the tag "${from}" to "${to}" on ${file.parsed.id}${also}`);
}

function flash(el) {
  el.classList.remove("flash");
  void el.offsetWidth; // restart the animation
  el.classList.add("flash");
}

// Change a file's tags: if it is open, save it first (its own commit), then
// rename and commit the rename. Edits run one after another, each on the
// file's latest name and tags. Resolves to whether it worked; if not, a message
// says why.
function editTags(name, change) {
  const op = tagOps.then(async () => {
    const doc = documentFor(currentName(name));
    if (doc) await saveDocument(doc);
    const current = currentName(name);
    const entry = entryFor(current);
    if (!entry?.parsed) {
      setMessage(`Editing the tags of ${current}: it is no longer in the corpus`, true);
      return false;
    }
    const tags = change(entry.parsed.tags.map(tagText));
    let renamed = false;
    let worked = true;
    try {
      const { entry: next, commitError } = await invoke("retag_file", { name: current, tags });
      if (next.name !== current) {
        renamed = true;
        const from = followRename(current, next.name) ?? current;
        noteCommit(next.name, { change: "tags", from }, commitError);
      }
    } catch (e) {
      worked = false;
      setMessage(`Editing the tags of ${current}: ${e}`, true);
    }
    await refreshFiles();
    // A rename re-renders the inspector by itself; otherwise restore it.
    if (!renamed) renderInspector(selected);
    return worked;
  });
  tagOps = op;
  return op;
}

function heading(text) {
  const h3 = document.createElement("h3");
  h3.textContent = text;
  return h3;
}

function note(text, isError = false) {
  const p = document.createElement("p");
  p.className = isError ? "note error" : "note";
  p.textContent = text;
  return p;
}

// Put a render result in a fixed box, scaled down to fit (never up).
function showFitted(slot, result) {
  if (result.kind === "err") {
    slot.append(note(result.errors[0]?.message ?? "render failed", true));
    return;
  }
  const box = document.createElement("div");
  box.className = "fit";
  const inner = document.createElement("div");
  inner.className = "fit-inner";
  box.append(inner);
  slot.append(box);
  for (const warning of result.warnings ?? []) slot.append(note(warning, true));

  const fit = () => {
    const s = Math.min(
      1,
      (box.clientWidth - 24) / Math.max(inner.scrollWidth, 1),
      (box.clientHeight - 24) / Math.max(inner.scrollHeight, 1),
    );
    inner.style.transformOrigin = "top center";
    inner.style.transform = `translateX(-50%) scale(${s})`;
  };

  if (result.kind === "formula" || result.kind === "graphic") {
    // As an image, so nothing in an SVG can run.
    const picture = document.createElement("picture");
    const source = document.createElement("source");
    source.media = "(prefers-color-scheme: dark)";
    source.srcset = svgUrl(result.dark);
    const img = document.createElement("img");
    img.alt = "";
    if (result.kind === "graphic") img.className = "graphic";
    img.src = svgUrl(result.light);
    picture.append(source, img);
    inner.append(picture);
    img.decode().then(fit, fit);
  } else {
    const article = document.createElement("article");
    article.className = "document";
    article.innerHTML = result.html; // backend escapes raw HTML in Markdown
    inner.append(article);
    article.addEventListener("toggle", fit, true); // sidebars open and close
    fit();
  }
}

// ================================================================ wiring

$("open-corpus").addEventListener("click", openCorpus);
newFormula.addEventListener("click", () => createFile("formula"));
newDocument.addEventListener("click", () => createFile("document"));

// Pick up files added, renamed, edited or committed outside the app, and
// saves made in document windows.
onFocusChange((focused) => {
  if (focused) refreshFiles();
});
on("saved", () => {
  refreshFiles();
  refreshReferencedBy();
});
on("created", ({ name, commitError }) => {
  noteCommit(name, "created", commitError);
  refreshFiles();
  refreshReferencedBy();
});

// Quitting closes this window too, but then the others are meant to close: it asks
// only about unsaved changes. Closing just this window may be a slip.
let quitting = false;
on("quitting", () => (quitting = true));
onClose(async () => {
  try {
    return await (quitting
      ? closeDocuments("Quit?", "Quit")
      : closeDocuments("Close this corpus?", "Close All", { always: true }));
  } finally {
    quitting = false;
  }
});

inspect(null);
invoke("current_corpus")
  .then(({ corpus, error }) => {
    showCorpus(corpus);
    setProblem("startup", error);
    if (corpus) return restoreDocuments();
  })
  .catch((e) => setProblem("startup", `Startup: ${e}`));
