// Layout: a permanent file list on the left; on the right, a tab bar over
// either an editor tab (source | rendered) or, when no tab is selected, the
// inspector for the selected file.
//
// Single-click a file: inspect it. Double-click: open it in a tab.
//
// Each tab keeps its own buffer. Edits are saved when switching or closing a
// tab, on Cmd/Ctrl+S, and after 30 seconds without edits; every save commits
// to the corpus repo. Nothing unsaved is ever discarded without asking.

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;
const { getCurrentWindow } = window.__TAURI__.window;

const $ = (id) => document.getElementById(id);
const corpusName = $("corpus-name");
const fileList = $("file-list");
const newFormula = $("new-formula");
const newDocument = $("new-document");
const tabBar = $("tab-bar");
const frames = $("frames");
const inspector = $("inspector");
const editorTemplate = $("editor-frame");
const message = $("message");
const problemsView = $("problems");
const saveState = $("save-state");

const IDLE_SAVE_MS = 30_000;
const PREVIEW_LINES = 20;
const EXT = { formula: "typ", document: "md", text: "txt" };
const PLACEHOLDER = {
  formula: "Typst math, e.g.  integral_0^1 x^2 dif x = 1/3",
  document: "Markdown",
  text: "Plain text",
};

let files = [];            // listing from the backend (with commit state)
let tagStats = null;       // tag frequencies across the corpus
let selected = null;       // name of the highlighted file
const tabs = [];           // open editor tabs, in tab-bar order
let active = null;         // the visible tab, or null for the inspector
// Commits the app attempted that failed: name -> "created" | "saved" | "corpus".
// Retried on every save; a failed commit never blocks editing.
const failedCommits = new Map();
let idleTimer = null;
let saving = Promise.resolve();
let renderSeq = 0;         // last render requested (any tab)
const pendingRenders = new Map(); // seq -> { tab, text }
let inspectSeq = 0;        // latest inspector refresh; older ones give up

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

function clearProblems() {
  for (const key of [...problems.keys()]) setProblem(key, null);
}

// ================================================================ marks

const tabFor = (name) => tabs.find((t) => t.name === name);
const isDirty = (tab) => tab.editor.value !== tab.savedText;
const dirtyTabs = () => tabs.filter(isDirty);

// • unsaved: edits exist only in memory (in a tab).
// ◦ uncommitted: the file on disk is not in the corpus repo's last commit
//   (per git status, so edits made outside the app count too).
const MARKS = {
  unsaved: ["•", "Unsaved changes"],
  uncommitted: ["◦", "Saved, but not committed"],
};

function markFor(name) {
  const tab = tabFor(name);
  if (tab && isDirty(tab)) return "unsaved";
  if (files.find((f) => f.name === name)?.uncommitted) return "uncommitted";
  return "";
}

function applyMark(el, name) {
  const state = markFor(name);
  const [glyph, title] = MARKS[state] ?? ["•", ""];
  const mark = el.querySelector(".mark");
  mark.textContent = glyph;
  mark.title = title;
  el.classList.toggle("marked", state !== "");
}

function newMark() {
  const mark = document.createElement("span");
  mark.className = "mark";
  return mark;
}

function updateStatus() {
  for (const li of fileList.children) {
    if (!li.dataset.name) continue;
    li.classList.toggle("selected", li.dataset.name === selected);
    li.classList.toggle("open", tabFor(li.dataset.name) != null);
    applyMark(li, li.dataset.name);
  }
  for (const tab of tabs) {
    applyMark(tab.tabEl, tab.name);
    tab.tabEl.classList.toggle("active", tab === active);
    tab.tabEl.setAttribute("aria-selected", String(tab === active));
  }
  const others = dirtyTabs().filter((t) => t !== active).length;
  const parts = [active && (isDirty(active) ? "Edited" : "Saved"), others && `${others} other unsaved`];
  saveState.textContent = parts.filter(Boolean).join(" · ");
}

// ================================================================ corpus

function noteCommit(name, change, commitError) {
  if (commitError) {
    failedCommits.set(name, change);
    setProblem(`commit:${name}`, `${name} saved but not committed: ${commitError}`);
  } else {
    failedCommits.delete(name);
    setProblem(`commit:${name}`, null);
  }
}

function noteListing(listing) {
  setProblem("git", listing.gitError && `Commit state unknown: ${listing.gitError}`);
  const before = JSON.stringify(files.find((f) => f.name === selected));
  setFiles(listing.files);
  const after = JSON.stringify(files.find((f) => f.name === selected));
  if (!active && before !== after) renderInspector(selected);
}

async function confirmDiscard(action, count) {
  const n = count ?? dirtyTabs().length;
  return window.__TAURI__.dialog.ask(
    `${n} file${n === 1 ? "" : "s"} could not be saved. ${action} anyway and lose the unsaved changes?`,
    { title: "Unsaved changes", kind: "warning", okLabel: `${action} Anyway`, cancelLabel: "Cancel" },
  );
}

function showCorpus(corpus) {
  if (!corpus) return;
  corpusName.textContent = corpus.name;
  corpusName.title = corpus.root;
  corpusName.classList.remove("muted");
  newFormula.disabled = newDocument.disabled = false;
  for (const tab of [...tabs]) removeTab(tab);
  failedCommits.clear();
  clearProblems();
  selected = null;
  files = [];
  noteListing(corpus);
  showInspector(null);
  if (corpus.commitError) noteCommit(corpus.marker, "corpus", corpus.commitError);
}

async function openCorpus() {
  if (!(await save()) && !(await confirmDiscard("Switch Corpus"))) return;
  try {
    showCorpus(await invoke("choose_corpus"));
  } catch (e) {
    setMessage(`Opening a corpus: ${e}`, true);
  }
}

async function refreshFiles() {
  if (newFormula.disabled) return; // no corpus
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
      const v = `${tag.key}=${tag.value ?? ""}`;
      values.set(v, (values.get(v) ?? 0) + 1);
    }
    for (const key of seen) keys.set(key, (keys.get(key) ?? 0) + 1);
  }
  return { keys, values };
}

function sortedTags(tags) {
  const k = (t) => tagStats.keys.get(t.key) ?? 0;
  const v = (t) => tagStats.values.get(`${t.key}=${t.value ?? ""}`) ?? 0;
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
  files = entries;
  tagStats = computeTagStats(files);
  fileList.replaceChildren();
  if (files.length === 0) {
    const li = document.createElement("li");
    li.className = "empty";
    li.textContent = "No files yet.";
    fileList.append(li);
    return;
  }
  for (const entry of files) fileList.append(fileRow(entry));
  updateStatus();
}

function fileRow(entry) {
  const li = document.createElement("li");
  li.dataset.name = entry.name;
  li.title = entry.name;
  li.setAttribute("role", "option");
  li.classList.toggle("other", entry.kind === "other");
  li.append(newMark());

  if (entry.parsed) {
    const id = document.createElement("span");
    id.className = "id";
    id.textContent = entry.parsed.id;
    // Tags clip at the row's edge; the type label after them stays visible.
    const tags = document.createElement("span");
    tags.className = "tags";
    for (const tag of sortedTags(entry.parsed.tags)) tags.append(pill(tagText(tag)));
    li.append(id, tags);
  } else {
    const n = document.createElement("span");
    n.className = "unparsed";
    n.textContent = entry.name;
    li.append(n);
  }

  const ext = document.createElement("span");
  ext.className = "ext";
  ext.textContent = EXT[entry.kind] ?? "";
  li.append(ext);
  return li;
}

const rowName = (e) => e.target.closest("li[data-name]")?.dataset.name;
const entryFor = (name) => files.find((f) => f.name === name);

// Clicking a file inspects it; clicking empty space deselects everything
// (no file, no tab). Open tabs stay open.
fileList.addEventListener("click", (e) => {
  const name = rowName(e);
  if (name) inspect(name);
  else inspect(null);
});

fileList.addEventListener("dblclick", (e) => {
  const entry = entryFor(rowName(e));
  if (entry) openTab(entry);
});

// Arrow keys move the selection (and the inspector follows); Enter opens.
fileList.addEventListener("keydown", (e) => {
  const names = files.map((f) => f.name);
  if (names.length === 0) return;
  const i = names.indexOf(selected);
  if (e.key === "ArrowDown" || e.key === "ArrowUp") {
    e.preventDefault();
    const next = e.key === "ArrowDown" ? Math.min(i + 1, names.length - 1) : Math.max(i - 1, 0);
    inspect(names[i < 0 ? 0 : next]);
    fileList.querySelector("li.selected")?.scrollIntoView({ block: "nearest" });
  } else if (e.key === "Enter" && selected) {
    e.preventDefault();
    const entry = entryFor(selected);
    if (entry) openTab(entry);
  }
});

async function createFile(kind) {
  try {
    const { entry, commitError } = await invoke("create_file", { kind });
    noteCommit(entry.name, "created", commitError);
    await refreshFiles();
    await openTab(entry);
  } catch (e) {
    setMessage(`Creating a ${kind}: ${e}`, true);
  }
}

// ================================================================ inspector

function inspect(name) {
  selected = name;
  showInspector(name);
}

// Show the inspector (no tab selected). Leaving a tab is a save boundary.
function showInspector(name) {
  if (active) save();
  active = null;
  for (const frame of frames.children) frame.classList.toggle("active", frame === inspector);
  clearMessage("render");
  updateStatus();
  renderInspector(name);
}

async function renderInspector(name) {
  const my = ++inspectSeq;
  const entry = name && entryFor(name);
  const view = document.createElement("div");

  if (!entry) {
    const empty = document.createElement("p");
    empty.className = "empty";
    empty.textContent = name
      ? `${name} is no longer in the corpus.`
      : "Select a file to see its details. Double-click to edit it.";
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

  // Pills: type first (fixed), then tags by corpus frequency.
  const pills = document.createElement("div");
  pills.className = "pills";
  pills.append(pill(typeLabel(entry), "type"));
  for (const tag of sortedTags(entry.parsed?.tags ?? [])) pills.append(pill(tagText(tag)));
  view.append(pills);

  const state = document.createElement("div");
  state.className = "state";
  const mark = markFor(entry.name);
  state.textContent =
    mark === "unsaved" ? "• Unsaved changes (open in a tab)"
    : mark === "uncommitted" ? "◦ Saved, but not committed"
    : problems.has("git") ? "Commit state unknown"
    : "Committed";
  view.append(state);

  const renderable = entry.kind === "formula" || entry.kind === "document";
  let renderSlot = null;
  if (renderable) {
    view.append(heading("Rendered"));
    renderSlot = document.createElement("div");
    view.append(renderSlot);
  }
  view.append(heading("Content"));
  const contentSlot = document.createElement("div");
  view.append(contentSlot);

  inspector.replaceChildren(view);

  // Contents: the open tab's buffer if there is one, else the start of the file.
  let text = null;
  let truncated = false;
  let size = 0;
  const tab = tabFor(name);
  if (tab) {
    text = tab.editor.value;
  } else {
    try {
      const peek = await invoke("peek_file", { name });
      if (my !== inspectSeq) return;
      ({ text, truncated, size } = peek);
    } catch (e) {
      if (my !== inspectSeq) return;
      contentSlot.append(note(`Could not read the file: ${e}`, true));
      renderSlot?.append(note("Not rendered: the file could not be read.", true));
      return;
    }
  }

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
    const result = await invoke("render_preview", { kind: entry.kind, text });
    if (my !== inspectSeq) return;
    showFitted(renderSlot, result);
  } catch (e) {
    if (my !== inspectSeq) return;
    renderSlot.append(note(`Could not render: ${e}`, true));
  }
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

  const fit = () => {
    const s = Math.min(
      1,
      (box.clientWidth - 24) / Math.max(inner.scrollWidth, 1),
      (box.clientHeight - 24) / Math.max(inner.scrollHeight, 1),
    );
    inner.style.transformOrigin = "top center";
    inner.style.transform = `translateX(-50%) scale(${s})`;
  };

  if (result.kind === "formula") {
    const picture = document.createElement("picture");
    const source = document.createElement("source");
    source.media = "(prefers-color-scheme: dark)";
    source.srcset = svgUrl(result.dark);
    const img = document.createElement("img");
    img.alt = "";
    img.src = svgUrl(result.light);
    picture.append(source, img);
    inner.append(picture);
    img.decode().then(fit, fit);
  } else {
    const article = document.createElement("article");
    article.className = "document";
    article.innerHTML = result.html; // backend escapes raw HTML in Markdown
    inner.append(article);
    fit();
  }
}

// ================================================================ tabs

async function openTab(entry) {
  if (entry.kind === "other") {
    setMessage(`${entry.name}: only .typ, .md and .txt files can be opened`, true);
    return;
  }
  const existing = tabFor(entry.name);
  if (existing) return activateTab(existing);
  let text;
  try {
    text = await invoke("read_file", { name: entry.name });
  } catch (e) {
    setMessage(`Opening ${entry.name}: ${e}`, true);
    return;
  }
  if (tabFor(entry.name)) return activateTab(tabFor(entry.name)); // opened meanwhile
  activateTab(createTab(entry, text));
}

function createTab(entry, text) {
  const frame = editorTemplate.content.firstElementChild.cloneNode(true);
  const tab = {
    name: entry.name,
    kind: entry.kind,
    frame,
    editor: frame.querySelector(".editor"),
    preview: frame.querySelector(".preview"),
    formula: frame.querySelector(".formula"),
    formulaDark: frame.querySelector(".formula source"),
    formulaLight: frame.querySelector(".formula img"),
    docView: frame.querySelector(".document"),
    savedText: text,
    shownSeq: 0,          // last render applied to this tab
    renderedText: null,   // the text that render was made from
    renderError: "",
    tabEl: null,
  };
  tab.editor.value = text;
  tab.editor.placeholder = PLACEHOLDER[entry.kind];
  frame.classList.toggle("joined", entry.kind === "text");
  tab.editor.addEventListener("input", () => onEdit(tab));

  const el = document.createElement("div");
  el.className = "tab";
  el.setAttribute("role", "tab");
  el.title = entry.name;
  const label = document.createElement("span");
  label.className = entry.parsed ? "label id" : "label";
  label.textContent = entry.parsed?.id ?? entry.name;
  const close = document.createElement("button");
  close.className = "close";
  close.type = "button";
  close.title = "Close tab";
  close.textContent = "×";
  el.append(newMark(), label, close);
  el.addEventListener("click", (e) => {
    if (e.target === close) closeTab(tab);
    else activateTab(tab);
  });
  el.addEventListener("auxclick", (e) => {
    if (e.button === 1) closeTab(tab); // middle-click closes
  });
  tab.tabEl = el;

  tabs.push(tab);
  tabBar.append(el);
  frames.append(frame);
  return tab;
}

// Switching tabs is a save boundary for the tab being left.
function activateTab(tab) {
  if (active && active !== tab) save();
  active = tab;
  selected = tab.name;
  for (const frame of frames.children) frame.classList.toggle("active", frame === tab.frame);
  tab.tabEl.scrollIntoView({ block: "nearest", inline: "nearest" });
  updateStatus();
  fileList.querySelector("li.selected")?.scrollIntoView({ block: "nearest" });
  if (tab.renderError) setMessage(tab.renderError, true, "render");
  else clearMessage("render", "info");
  // A render may have been dropped while another tab was busy.
  if (tab.renderedText !== tab.editor.value) requestRender(tab);
  tab.editor.focus();
}

function removeTab(tab) {
  const i = tabs.indexOf(tab);
  if (i < 0) return;
  tabs.splice(i, 1);
  tab.tabEl.remove();
  tab.frame.remove();
  return i;
}

async function closeTab(tab) {
  await save();
  if (isDirty(tab) && !(await confirmDiscard("Close Tab", 1))) return;
  const i = removeTab(tab);
  if (i == null) return;
  if (active === tab) {
    active = null;
    const next = tabs[i] ?? tabs[i - 1];
    if (next) activateTab(next);
    else showInspector(selected);
  }
  updateStatus();
}

function onEdit(tab) {
  updateStatus();
  requestRender(tab);
  clearTimeout(idleTimer);
  idleTimer = setTimeout(save, IDLE_SAVE_MS);
}

// ================================================================ saving

// Saves every tab with unsaved edits and retries failed commits. Saves are
// serialized: each waits for the previous one. Resolves to false if anything
// is still unsaved; nothing is ever discarded here.
function save() {
  saving = saving.then(async () => {
    clearTimeout(idleTimer);
    let ok = true;
    const dirty = dirtyTabs();
    const touched = dirty.length > 0 || failedCommits.size > 0;
    for (const tab of dirty) {
      const text = tab.editor.value;
      if (await write(tab.name, text)) tab.savedText = text;
      else ok = false;
    }
    for (const [name, change] of [...failedCommits]) {
      try {
        const { commitError } = await invoke("retry_commit", { name, change });
        noteCommit(name, change, commitError);
      } catch (e) {
        setProblem(`commit:${name}`, `Retrying the commit of ${name}: ${e}`);
      }
    }
    if (touched) await refreshFiles(); // picks up the new commit state
    updateStatus();
    return ok;
  });
  return saving;
}

async function write(name, text) {
  try {
    const { commitError } = await invoke("write_file", { name, text });
    setProblem(`save:${name}`, null);
    // A file saved now commits as "saved", replacing any earlier failure.
    noteCommit(name, "saved", commitError);
    return true;
  } catch (e) {
    setProblem(`save:${name}`, `Could not save ${name} (kept in its tab): ${e}`);
    return false;
  }
}

// Shortcuts use Cmd on macOS and Ctrl on Windows and Linux.
//   Mod+S        save
//   Mod+Shift+T  close the current tab
const IS_MAC = /Mac/.test(navigator.platform || navigator.userAgent);

document.addEventListener("keydown", (e) => {
  const mod = IS_MAC ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
  if (!mod || e.altKey) return;
  const key = e.key.toLowerCase();
  if (!e.shiftKey && key === "s") {
    e.preventDefault();
    save();
  } else if (e.shiftKey && key === "t") {
    e.preventDefault();
    if (active) closeTab(active);
  }
});

// ================================================================ rendering

const svgUrl = (svg) => "data:image/svg+xml;charset=utf-8," + encodeURIComponent(svg);

function requestRender(tab) {
  if (tab.kind === "text") return;
  renderSeq += 1;
  pendingRenders.set(renderSeq, { tab, text: tab.editor.value });
  invoke("request_render", { seq: renderSeq, kind: tab.kind, text: tab.editor.value })
    .catch((e) => setMessage(`Requesting a render: ${e}`, true, "render"));
}

listen("render", ({ payload }) => {
  const { seq } = payload;
  const req = pendingRenders.get(seq);
  // Results arrive in order; anything older was replaced and never will.
  for (const s of pendingRenders.keys()) if (s <= seq) pendingRenders.delete(s);
  if (!req || !tabs.includes(req.tab)) return;
  const tab = req.tab;
  if (seq <= tab.shownSeq) return;
  tab.shownSeq = seq;
  tab.renderedText = req.text;

  if (payload.kind === "formula") {
    tab.formulaDark.srcset = svgUrl(payload.dark);
    tab.formulaLight.src = svgUrl(payload.light);
    tab.formula.hidden = false;
    tab.preview.classList.remove("stale");
    tab.renderError = "";
  } else if (payload.kind === "document") {
    tab.docView.innerHTML = payload.html; // backend escapes raw HTML in Markdown
    tab.docView.hidden = false;
    tab.renderError = "";
  } else {
    // Keep the last good rendering, dimmed, and say what went wrong.
    tab.preview.classList.add("stale");
    tab.renderError = payload.errors[0]?.message ?? "render failed";
  }
  if (tab === active) {
    if (tab.renderError) setMessage(tab.renderError, true, "render");
    else clearMessage("render");
  }
}).catch((e) => setProblem("listen", `Rendered results cannot arrive: ${e}`));

// ================================================================ wiring

$("open-corpus").addEventListener("click", openCorpus);
newFormula.addEventListener("click", () => createFile("formula"));
newDocument.addEventListener("click", () => createFile("document"));

// Pick up files added, renamed or committed outside the app.
window.addEventListener("focus", refreshFiles);

getCurrentWindow()
  .onCloseRequested(async (event) => {
    if (!(await save()) && !(await confirmDiscard("Close"))) event.preventDefault();
  })
  .catch((e) => setProblem("close", `Closing the window will not save first: ${e}`));

// Anything unexpected: show it rather than fail silently.
window.addEventListener("error", (e) => {
  setMessage(`Unexpected error: ${e.message}`, true, "unexpected");
});
window.addEventListener("unhandledrejection", (e) => {
  setMessage(`Unexpected error: ${e.reason}`, true, "unexpected");
});

showInspector(null);
invoke("current_corpus")
  .then(({ corpus, error }) => {
    showCorpus(corpus);
    setProblem("startup", error);
  })
  .catch((e) => setProblem("startup", `Startup: ${e}`));
