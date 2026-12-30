#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod compose;
mod documents;
mod export;
mod placement;
mod render_queue;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use chartographer_corpus::git::Change;
use chartographer_corpus::{Corpus, Entry, Import, Kind, MARKER, Peek, is_id};
use chartographer_render::{GRAPH_TEMPLATE, Owner, Renderer, markdown};
use documents::{Claim, Documents, OpenDocument};
use placement::{Placement, Rect};
use render_queue::{Job, JobKind, RenderQueue, RenderResult};
use serde::Serialize;
use tauri::menu::{Menu, MenuItem, MenuItemKind, PredefinedMenuItem};
use tauri_plugin_opener::OpenerExt;
use tauri::{AppHandle, Emitter, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};

/// The home window's label: file list and inspector. Every other window is a
/// document window (see [`documents`]).
const HOME: &str = "main";

/// Send an event to one window. If that fails there is no UI to tell.
fn send(app: &AppHandle, window: &str, event: &str, payload: impl Serialize + Clone) {
    if let Err(e) = app.emit_to(window, event, payload) {
        eprintln!("could not send {event} to window {window}: {e}");
    }
}

/// Tell open documents that a snippet changed, so their embeds re-render.
/// `except` is a window that already knows.
fn snippets_changed(app: &AppHandle, except: Option<&str>) {
    for d in app.state::<Documents>().list() {
        if !d.inset && Some(d.label.as_str()) != except {
            send(app, &d.label, "snippets-changed", ());
        }
    }
}

/// Tell the home window which documents are open and which are unsaved.
fn announce_documents(app: &AppHandle) {
    send(app, HOME, "documents", app.state::<Documents>().list());
}

/// A file was renamed: the window it is open in, if any, follows.
fn follow_rename(app: &AppHandle, corpus: &Corpus, from: &str, to: &str) {
    let Some(OpenDocument { label, inset, .. }) = app.state::<Documents>().rename(from, to) else { return };
    let entry = corpus.entry(to);
    if let Some(window) = app.get_webview_window(&label).filter(|_| !inset) {
        if let Err(e) = window.set_title(entry.title()) {
            eprintln!("could not retitle window {label}: {e}");
        }
    }
    send(app, &label, "renamed", entry);
    announce_documents(app);
}

/// The open corpus, if any.
#[derive(Default)]
struct Current(Mutex<Option<Corpus>>);

/// Set while many windows open or close at once, when which are open is not what
/// the user chose.
#[derive(Default)]
struct Rearranging(AtomicBool);

/// Remember which documents are open and where, for the next run. The home window
/// is told if that fails, or that it no longer does.
fn save_placements(app: &AppHandle) {
    if app.state::<Rearranging>().0.load(Ordering::SeqCst) {
        return;
    }
    let Ok(corpus) = app.state::<Current>().get() else { return };
    let windows: Vec<Placement> = app
        .state::<Documents>()
        .list()
        .into_iter()
        .filter(|d| !d.inset)
        .filter_map(|d| {
            let window = app.get_webview_window(&d.label)?;
            let scale = window.scale_factor().ok()?;
            let at = window.outer_position().ok()?.to_logical::<f64>(scale);
            let size = window.inner_size().ok()?.to_logical::<f64>(scale);
            let file = Corpus::label(&d.name);
            Some(Placement { file, x: at.x, y: at.y, width: size.width, height: size.height })
        })
        .collect();
    send(app, HOME, "placements-saved", placement::write(corpus.root(), &windows).err());
}

/// Why the corpus named on the command line could not be opened.
struct StartupError(Option<String>);

impl Current {
    fn get(&self) -> Result<Corpus, String> {
        self.0.lock().unwrap().clone().ok_or_else(|| "no corpus is open".to_owned())
    }
}

/// A file as the UI lists it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FileView {
    #[serde(flatten)]
    entry: Entry,
    /// The file's current contents are not in the corpus repo's last commit
    /// (modified, untracked, or there is no repo yet).
    uncommitted: bool,
    /// Last modified, in milliseconds since 1970 (0 if unknown), so the UI can
    /// tell when contents changed.
    modified: u64,
    /// For a document: the ids it embeds, each once, in order of appearance.
    embeds: Vec<EmbedView>,
    /// Set when a document could not be read, so its embeds are unknown.
    embeds_error: Option<String>,
}

/// An id a document embeds, with the alt text of each place it does.
#[derive(Serialize)]
struct EmbedView {
    id: String,
    alts: Vec<String>,
}

/// The ids a document embeds, each once, in order of appearance.
fn embeds(corpus: &Corpus, entry: &Entry) -> Result<Vec<EmbedView>, String> {
    if entry.kind != Kind::Document {
        return Ok(vec![]);
    }
    let text = corpus.read(&entry.name).map_err(|e| e.to_string())?;
    let mut embeds: Vec<EmbedView> = vec![];
    for (id, alt) in markdown::images(&text) {
        match embeds.iter_mut().find(|e| e.id == id) {
            Some(embed) => embed.alts.push(alt),
            None if is_id(&id) => embeds.push(EmbedView { id, alts: vec![alt] }),
            None => {}
        }
    }
    Ok(embeds)
}

/// The corpus's files with their commit state, as `git status` reports it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Listing {
    files: Vec<FileView>,
    /// Set when git could not report commit state; files then carry no marks.
    git_error: Option<String>,
    /// Files with non-conforming names imported (or not) just now.
    imports: Vec<Import>,
}

/// Import any files with non-conforming names, then list the corpus.
fn listing(app: &AppHandle, corpus: &Corpus) -> Result<Listing, String> {
    let imports = corpus.import_strays().map_err(|e| e.to_string())?;
    for step in &imports {
        if let Some(to) = &step.to {
            follow_rename(app, corpus, &step.from, to);
        }
    }
    // The marker (corpus settings) first, then the snippets.
    let mut entries = vec![corpus.marker_entry()];
    entries.extend(corpus.list().map_err(|e| e.to_string())?);
    // Forget renders of files and windows that are gone.
    let labels: HashSet<String> = entries.iter().map(|e| Corpus::label(&e.name)).collect();
    let docs = app.state::<Documents>();
    app.state::<Arc<Renderer>>().retain(|owner| match owner.root() {
        Owner::File(label) => labels.contains(label),
        Owner::Window(window) => docs.name_of(window, None).is_some(),
        Owner::Equation(..) | Owner::Unsaved(..) => false, // never a root
    });
    let (status, git_error) = match corpus.uncommitted() {
        Ok(status) => (Some(status), None),
        Err(e) => (None, Some(e.to_string())),
    };
    let files = entries
        .into_iter()
        .map(|entry| {
            let uncommitted = match &status {
                Some(Some(names)) => names.contains(&entry.name),
                Some(None) => true, // no repo: nothing is committed
                None => false,      // unknown; git_error says why
            };
            let modified = std::fs::metadata(corpus.root().join(&entry.name))
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_millis() as u64);
            let (embeds, embeds_error) = match embeds(corpus, &entry) {
                Ok(ids) => (ids, None),
                Err(e) => (vec![], Some(e)),
            };
            FileView { entry, uncommitted, modified, embeds, embeds_error }
        })
        .collect();
    Ok(Listing { files, git_error, imports })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CorpusView {
    name: String,
    root: String,
    marker: &'static str,
    #[serde(flatten)]
    listing: Listing,
    /// Set when the corpus was just created and its first commit failed.
    commit_error: Option<String>,
}

fn view(app: &AppHandle, corpus: &Corpus) -> Result<CorpusView, String> {
    Ok(CorpusView {
        name: corpus.name(),
        root: corpus.root().display().to_string(),
        marker: MARKER,
        listing: listing(app, corpus)?,
        commit_error: None,
    })
}

#[derive(Serialize)]
struct Startup {
    corpus: Option<CorpusView>,
    /// Why the corpus named on the command line was not opened.
    error: Option<String>,
}

/// The corpus opened at startup (from the command line), if any.
#[tauri::command]
fn current_corpus(
    app: AppHandle,
    current: State<'_, Current>,
    startup: State<'_, StartupError>,
) -> Result<Startup, String> {
    let corpus = current.0.lock().unwrap().clone();
    let corpus = corpus.map(|c| view(&app, &c)).transpose()?;
    Ok(Startup { corpus, error: startup.0.clone() })
}

/// A folder picked to become the open corpus.
#[derive(Serialize)]
struct Picked {
    dir: String,
    /// It has no marker file yet, and the user agreed to create one.
    create: bool,
}

/// Ask for a corpus folder. Changes nothing yet, so open documents can be
/// closed before [`switch_corpus`]. Returns `None` if cancelled.
#[tauri::command]
async fn pick_corpus(app: AppHandle) -> Result<Option<Picked>, String> {
    let Some(picked) = app.dialog().file().set_title("Open corpus folder").blocking_pick_folder()
    else {
        return Ok(None);
    };
    let path = picked.into_path().map_err(|e| e.to_string())?;
    let dir = path.to_str().ok_or("the folder's path is not valid UTF-8")?.to_owned();
    let create = match Corpus::open(&path) {
        Ok(_) => false,
        Err(chartographer_corpus::Error::NotACorpus(_)) => true,
        Err(e) => return Err(e.to_string()),
    };
    if create {
        let agreed = app
            .dialog()
            .message(format!(
                "{dir} is not a Chartographer corpus yet.\n\nCreate {MARKER} there to make it one?"
            ))
            .title("Make this folder a corpus?")
            .buttons(MessageDialogButtons::OkCancelCustom("Make Corpus".into(), "Cancel".into()))
            .blocking_show();
        if !agreed {
            return Ok(None);
        }
    }
    Ok(Some(Picked { dir, create }))
}

/// Make a folder the open corpus. Refused while documents are open: their
/// windows belong to the current corpus.
#[tauri::command]
fn switch_corpus(
    app: AppHandle,
    dir: String,
    create: bool,
    current: State<'_, Current>,
    docs: State<'_, Documents>,
) -> Result<CorpusView, String> {
    if !docs.list().is_empty() {
        return Err("documents are still open".into());
    }
    let mut commit_error = None;
    let corpus = if create {
        let corpus = Corpus::init(&dir).map_err(|e| e.to_string())?;
        commit_error = corpus.commit_marker().err().map(|e| e.to_string());
        corpus
    } else {
        Corpus::open(&dir).map_err(|e| e.to_string())?
    };
    let v = CorpusView { commit_error, ..view(&app, &corpus)? };
    *current.0.lock().unwrap() = Some(corpus);
    Ok(v)
}

#[tauri::command]
fn list_files(app: AppHandle, current: State<'_, Current>) -> Result<Listing, String> {
    listing(&app, &current.get()?)
}

/// The corpus's snippets by name alone, for picking one to embed.
#[tauri::command]
fn list_snippets(current: State<'_, Current>) -> Result<Vec<Entry>, String> {
    current.get()?.list().map_err(|e| e.to_string())
}

/// The result of committing a file. A failed commit never undoes the write:
/// the file is saved, just not committed.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CommitOutcome {
    /// Why the commit failed, if it did.
    commit_error: Option<String>,
}

fn commit(corpus: &Corpus, name: &str, change: Change) -> CommitOutcome {
    CommitOutcome { commit_error: corpus.commit(name, change).err().map(|e| e.to_string()) }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Created {
    entry: Entry,
    #[serde(flatten)]
    outcome: CommitOutcome,
    /// Set only by [`create_file`].
    #[serde(skip_serializing_if = "Option::is_none")]
    tag_error: Option<String>,
}

/// An id that no file has, for `create_file`: so that a document can embed the file
/// before it is there.
#[tauri::command]
fn unused_id(current: State<'_, Current>) -> Result<String, String> {
    current.get()?.unused_id().map_err(|e| e.to_string())
}

/// Create a file with `id`, or a fresh one, and commit it. `kind` is "formula", "document",
/// "text", "graphic" (a drawing) or "graph" (a formula that draws one).
#[tauri::command]
///
/// `tags` (from a document's @@ list) are applied before the commit, so the file is
/// created already tagged. If they cannot be (a bad tag, a name too long),
/// the file keeps no tags and `tagError` says why. `text` is what it holds, if
/// not what a new file of its kind starts with.
fn create_file(
    app: AppHandle,
    kind: String,
    tags: Option<Vec<String>>,
    mut text: Option<String>,
    id: Option<String>,
    current: State<'_, Current>,
) -> Result<Created, String> {
    let kind = match kind.as_str() {
        "formula" => Kind::Formula,
        "document" => Kind::Document,
        "text" => Kind::Text,
        "graphic" => Kind::Graphic,
        // A formula that draws a graph.
        "graph" => {
            text = text.or(Some(GRAPH_TEMPLATE.to_owned()));
            Kind::Formula
        }
        other => return Err(format!("cannot create a file of kind {other:?}")),
    };
    let corpus = current.get()?;
    let mut entry = match id {
        Some(id) => corpus.create_with_id(&id, kind, text.as_deref()),
        None => corpus.create(kind, text.as_deref()),
    }
    .map_err(|e| e.to_string())?;
    let mut tag_error = None;
    if let Some(tags) = tags.filter(|t| !t.is_empty()) {
        match corpus.retag(&entry.name, &tags) {
            Ok(tagged) => entry = tagged,
            Err(e) => tag_error = Some(e.to_string()),
        }
    }
    let outcome = commit(&corpus, &entry.name, Change::Created);
    // Documents can create files too (@@): the home window lists it and
    // retries a failed commit.
    #[derive(Serialize, Clone)]
    #[serde(rename_all = "camelCase")]
    struct New<'a> {
        name: &'a str,
        commit_error: &'a Option<String>,
    }
    send(&app, HOME, "created", New { name: &entry.name, commit_error: &outcome.commit_error });
    snippets_changed(&app, None);
    Ok(Created { entry, outcome, tag_error })
}

/// Show a file in its own window, or bring that window forward if it is
/// already open. (Async: creating a window from a command that blocks the main
/// thread deadlocks on Windows.)
#[tauri::command]
async fn open_document(
    app: AppHandle,
    name: String,
    current: State<'_, Current>,
    docs: State<'_, Documents>,
) -> Result<(), String> {
    let corpus = current.get()?;
    // Drawings open in an outside app, not a window of ours.
    if corpus.entry(&name).kind == Kind::Graphic {
        let path = corpus.path(&name).map_err(|e| e.to_string())?;
        let app_name = corpus.config()?.editors.svg;
        return app
            .opener()
            .open_path(path.to_string_lossy(), app_name.as_deref())
            .map_err(|e| match &app_name {
                Some(a) => format!("could not open it in {a} (set [editors] svg in {MARKER}): {e}"),
                None => format!("could not open it in the default app for SVG: {e}"),
            });
    }
    // Fail here, in the home window, rather than open a window on nothing.
    corpus.read(&name).map_err(|e| e.to_string())?;
    show_window(&app, &corpus, &docs, &name, None)?;
    save_placements(&app);
    Ok(())
}

/// Open the documents that were open when the corpus was last closed, where they
/// were. Returns what could not be done.
#[tauri::command]
async fn restore_documents(
    app: AppHandle,
    current: State<'_, Current>,
    docs: State<'_, Documents>,
    rearranging: State<'_, Rearranging>,
) -> Result<Vec<String>, String> {
    let corpus = current.get()?;
    let windows = placement::read(corpus.root())?;
    if windows.is_empty() {
        return Ok(vec![]);
    }
    let mut entries = vec![corpus.marker_entry()];
    entries.extend(corpus.list().map_err(|e| e.to_string())?);
    let mut problems = vec![];
    rearranging.0.store(true, Ordering::SeqCst);
    for window in &windows {
        let opened = match entries.iter().find(|e| Corpus::label(&e.name) == window.file) {
            Some(entry) => show_window(&app, &corpus, &docs, &entry.name, Some(window)),
            None => Err("it is no longer in the corpus".into()),
        };
        if let Err(e) = opened {
            problems.push(format!("{}: {e}", window.file));
        }
    }
    rearranging.0.store(false, Ordering::SeqCst);
    save_placements(&app);
    Ok(problems)
}

/// The screens connected now, in logical pixels.
fn screens(app: &AppHandle) -> Vec<Rect> {
    let monitors = app.available_monitors().unwrap_or_default();
    let rect = |m: &tauri::Monitor| {
        let at = m.position().to_logical::<f64>(m.scale_factor());
        let size = m.size().to_logical::<f64>(m.scale_factor());
        (at.x, at.y, size.width, size.height)
    };
    monitors.iter().map(rect).collect()
}

/// Open a window on a file, or bring its window forward. It goes where `placed`
/// says, if that is still on a screen.
fn show_window(
    app: &AppHandle,
    corpus: &Corpus,
    docs: &Documents,
    name: &str,
    placed: Option<&Placement>,
) -> Result<(), String> {
    let (label, n) = match docs.claim(name) {
        Claim::Existing(label) => {
            if let Some(window) = app.get_webview_window(&label) {
                window.unminimize().and_then(|()| window.set_focus()).map_err(|e| e.to_string())?;
                // If an inset holds the file, that is what to show.
                send(app, &label, "show-inset", Corpus::parse_id(name));
            }
            return Ok(());
        }
        Claim::New(label, n) => (label, n),
    };
    let mut window = WebviewWindowBuilder::new(app, &label, WebviewUrl::App("document.html".into()))
        .title(corpus.entry(name).title())
        .inner_size(placed.map_or(820.0, |p| p.width), placed.map_or(520.0, |p| p.height))
        .min_inner_size(320.0, 240.0);
    if let Some(p) = placed.filter(|p| p.reachable(&screens(app))) {
        window = window.position(p.x, p.y);
    // Cascade from the home window so new windows do not cover each other.
    } else if let Some(home) = app.get_webview_window(HOME) {
        if let (Ok(at), Ok(scale)) = (home.outer_position(), home.scale_factor()) {
            let at = at.to_logical::<f64>(scale);
            let step = 40.0 + 28.0 * f64::from(n % 10);
            window = window.position(at.x + step, at.y + step);
        }
    }
    // Lets macOS group document windows into native tabs.
    #[cfg(target_os = "macos")]
    {
        window = window.tabbing_identifier("chartographer-documents");
    }
    if let Err(e) = window.build() {
        docs.remove(&label);
        return Err(e.to_string());
    }
    announce_documents(app);
    Ok(())
}

/// The one file with this id, or why there is not one.
fn file_with_id(corpus: &Corpus, id: &str) -> Result<String, String> {
    let names: Vec<String> = corpus
        .list()
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|e| e.parsed.as_ref().is_some_and(|p| p.id == id))
        .map(|e| e.name)
        .collect();
    match names.as_slice() {
        [] => Err(format!("no file has the id {id}")),
        [name] => Ok(name.clone()),
        many => Err(format!("{} files have the id {id}: {}", many.len(), many.join(", "))),
    }
}

/// Open the file with this id (from an embed), or say why not.
#[tauri::command]
async fn open_snippet(
    app: AppHandle,
    id: String,
    current: State<'_, Current>,
    docs: State<'_, Documents>,
) -> Result<(), String> {
    let name = file_with_id(&current.get()?, &id)?;
    open_document(app, name, current, docs).await
}

/// Open the file with this id in an inset of the calling window. If it is open
/// somewhere already, or opens in an outside app, it is shown there instead, and
/// this returns `None`.
#[tauri::command]
async fn hold_snippet(
    app: AppHandle,
    window: WebviewWindow,
    id: String,
    current: State<'_, Current>,
    docs: State<'_, Documents>,
) -> Result<Option<DocumentView>, String> {
    let corpus = current.get()?;
    let name = file_with_id(&corpus, &id)?;
    let entry = corpus.entry(&name);
    if entry.kind != Kind::Graphic {
        let text = corpus.read(&name).map_err(|e| e.to_string())?;
        if docs.hold(window.label(), &name) {
            announce_documents(&app);
            return Ok(Some(DocumentView { entry, text }));
        }
    }
    open_document(app, name, current, docs).await?;
    Ok(None)
}

/// The calling window closed its inset for this id.
#[tauri::command]
fn release_snippet(app: AppHandle, window: WebviewWindow, id: String, docs: State<'_, Documents>) {
    docs.release(window.label(), &id);
    announce_documents(&app);
}

/// Open a link to the web, or to an email address, in the user's own app for it.
#[tauri::command]
fn open_link(app: AppHandle, url: String) -> Result<(), String> {
    if !["https://", "http://", "mailto:"].iter().any(|s| url.to_lowercase().starts_with(s)) {
        return Err("a link must be to a snippet's id, or a full web or email address".into());
    }
    app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
}

/// Keeps every window on the app's own pages, however a link in it is followed:
/// leaving would discard what is being edited.
fn stay_here<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri::plugin::Builder::new("stay-here")
        .on_navigation(|_, url| {
            let ours = url.scheme() == "tauri" || url.host_str() == Some("tauri.localhost");
            ours && ["", "/", "/index.html", "/document.html", "/print.html"].contains(&url.path())
        })
        .build()
}

/// The documents open now.
#[tauri::command]
fn open_documents(docs: State<'_, Documents>) -> Vec<OpenDocument> {
    docs.list()
}

/// Close every document window without asking. The home window has them save,
/// and asks the user, first. They open again with the corpus.
#[tauri::command]
fn close_documents(
    app: AppHandle,
    docs: State<'_, Documents>,
    rearranging: State<'_, Rearranging>,
) -> Result<(), String> {
    save_placements(&app);
    rearranging.0.store(true, Ordering::SeqCst);
    let closed = docs.list().into_iter().try_for_each(|d| {
        if let Some(window) = app.get_webview_window(&d.label) {
            window.destroy().map_err(|e| format!("could not close {}: {e}", d.name))?;
        }
        docs.remove(&d.label);
        Ok(())
    });
    rearranging.0.store(false, Ordering::SeqCst);
    announce_documents(&app);
    closed
}

/// A file and its contents on disk.
#[derive(Serialize)]
struct DocumentView {
    #[serde(flatten)]
    entry: Entry,
    text: String,
}

/// The file the calling window shows as its page, or in its inset for `id`.
fn own_name(window: &WebviewWindow, docs: &Documents, id: Option<&str>) -> Result<String, String> {
    docs.name_of(window.label(), id).ok_or_else(|| match id {
        None => "this window has no document".to_owned(),
        Some(id) => format!("{id} is not open in this window"),
    })
}

/// Read one of the calling window's files: its page, or its inset for `id`.
#[tauri::command]
fn read_document(
    window: WebviewWindow,
    id: Option<String>,
    current: State<'_, Current>,
    docs: State<'_, Documents>,
) -> Result<DocumentView, String> {
    let name = own_name(&window, &docs, id.as_deref())?;
    let corpus = current.get()?;
    let text = corpus.read(&name).map_err(|e| e.to_string())?;
    Ok(DocumentView { entry: corpus.entry(&name), text })
}

/// Save one of the calling window's files, then stage and commit it. Commands without
/// `async` run one at a time on the main thread, so saves, renames and commits
/// never interleave.
#[tauri::command]
fn save_document(
    app: AppHandle,
    window: WebviewWindow,
    id: Option<String>,
    text: String,
    current: State<'_, Current>,
    docs: State<'_, Documents>,
) -> Result<CommitOutcome, String> {
    let name = own_name(&window, &docs, id.as_deref())?;
    let corpus = current.get()?;
    corpus.write(&name, &text).map_err(|e| e.to_string())?;
    let outcome = commit(&corpus, &name, Change::Saved);
    send(&app, HOME, "saved", name);
    snippets_changed(&app, Some(window.label()));
    Ok(outcome)
}

/// Retry the commit of the last save of one of the calling window's files.
#[tauri::command]
fn commit_document(
    app: AppHandle,
    window: WebviewWindow,
    id: Option<String>,
    current: State<'_, Current>,
    docs: State<'_, Documents>,
) -> Result<CommitOutcome, String> {
    let name = own_name(&window, &docs, id.as_deref())?;
    let outcome = commit(&current.get()?, &name, Change::Saved);
    send(&app, HOME, "saved", name);
    Ok(outcome)
}

/// Note whether one of the calling window's files has unsaved edits, for the home
/// window.
#[tauri::command]
fn set_dirty(app: AppHandle, window: WebviewWindow, id: Option<String>, dirty: bool, docs: State<'_, Documents>) {
    docs.set_dirty(window.label(), id.as_deref(), dirty);
    announce_documents(&app);
}

/// Retry a commit that failed earlier. `change` is "created", "saved",
/// "corpus" (the marker file's first commit), or a rename: "tags", "moved"
/// (into the incoming folder) or "imported", with `from` the old path.
#[tauri::command]
fn retry_commit(
    name: String,
    change: String,
    from: Option<String>,
    current: State<'_, Current>,
) -> Result<CommitOutcome, String> {
    let corpus = current.get()?;
    let result = match (change.as_str(), from) {
        ("corpus", _) => corpus.commit_marker(),
        ("created", _) => corpus.commit(&name, Change::Created),
        ("saved", _) => corpus.commit(&name, Change::Saved),
        ("deleted", _) => corpus.commit(&name, Change::Deleted),
        ("tags", Some(from)) => corpus.commit_rename(
            &from,
            &name,
            &chartographer_corpus::git::message(Change::EditedTags, &Corpus::label(&name)),
        ),
        ("moved", Some(from)) => corpus.commit_rename(
            &from,
            &name,
            &chartographer_corpus::git::move_message(&from, chartographer_corpus::INCOMING),
        ),
        ("imported", Some(from)) => {
            let old = from.rsplit('/').next().unwrap_or(&from);
            corpus.commit_rename(
                &from,
                &name,
                &chartographer_corpus::git::import_message(&Corpus::label(&name), old),
            )
        }
        (other, _) => return Err(format!("cannot retry a commit of kind {other:?}")),
    };
    Ok(CommitOutcome { commit_error: result.err().map(|e| e.to_string()) })
}

/// What the file list's menu calls showing a file in the system's file manager.
const REVEAL: &str = if cfg!(target_os = "macos") {
    "Show in Finder"
} else if cfg!(windows) {
    "Show in File Explorer"
} else {
    "Show in Folder"
};

/// Show the file list's right-click menu for one file. A choice comes back to
/// the home window as a "file-menu" event.
#[tauri::command]
fn file_menu(app: AppHandle, window: WebviewWindow, name: String, current: State<'_, Current>) -> Result<(), String> {
    let is_page = current.get()?.entry(&name).kind == Kind::Document;
    let id = |action: &str| format!("file:{action}:{name}");
    let e = |e: tauri::Error| e.to_string();
    let menu = Menu::with_items(
        &app,
        &[
            &MenuItem::with_id(&app, id("open"), "Open", true, None::<&str>).map_err(e)?,
            &MenuItem::with_id(&app, id("reveal"), REVEAL, true, None::<&str>).map_err(e)?,
            &MenuItem::with_id(&app, id("export"), "Export PDF…", is_page, None::<&str>).map_err(e)?,
            &PredefinedMenuItem::separator(&app).map_err(e)?,
            // Without its marker the folder is no longer a corpus.
            &MenuItem::with_id(&app, id("delete"), "Delete…", name != MARKER, None::<&str>).map_err(e)?,
        ],
    )
    .map_err(e)?;
    window.popup_menu(&menu).map_err(e)
}

/// Show the file list's right-click menu for several files. The home window knows
/// which: the choice comes back as a "file-menu" event with no name.
#[tauri::command]
fn files_menu(app: AppHandle, window: WebviewWindow, count: usize) -> Result<(), String> {
    let e = |e: tauri::Error| e.to_string();
    let delete = MenuItem::with_id(&app, "file:delete-all:", format!("Delete {count} Files…"), true, None::<&str>).map_err(e)?;
    window.popup_menu(&Menu::with_items(&app, &[&delete]).map_err(e)?).map_err(e)
}

/// What the right-click menu says for a snippet, and whether it can be opened:
/// its id and tags, or its id and why not.
fn snippet_label(entries: &[Entry], id: &str) -> (String, bool) {
    let mut with_id = entries.iter().filter_map(|e| e.parsed.as_ref()).filter(|p| p.id == id);
    match (with_id.next(), with_id.count()) {
        (None, _) => (format!("{id}: no file has this id"), false),
        (Some(parsed), 0) => {
            let tags: Vec<String> = parsed.tags.iter().map(|t| t.to_string()).collect();
            (format!("Open {id}  {}", tags.join(" · ")).trim_end().to_owned(), true)
        }
        (Some(_), more) => (format!("{id}: {} files have this id", more + 1), false),
    }
}

/// Show a document window's right-click menu for the snippets under the
/// pointer, in the order given. A choice comes back to that window as an
/// "open-snippet" event.
#[tauri::command]
fn snippet_menu(
    app: AppHandle,
    window: WebviewWindow,
    ids: Vec<String>,
    current: State<'_, Current>,
) -> Result<(), String> {
    let entries = current.get()?.list().map_err(|e| e.to_string())?;
    let menu = Menu::new(&app).map_err(|e| e.to_string())?;
    for id in ids {
        let (label, can_open) = snippet_label(&entries, &id);
        let choice = format!("snippet:{}:{id}", window.label());
        MenuItem::with_id(&app, choice, label, can_open, None::<&str>)
            .and_then(|item| menu.append(&item))
            .map_err(|e| e.to_string())?;
    }
    window.popup_menu(&menu).map_err(|e| e.to_string())
}

/// Show a file in the system's file manager.
#[tauri::command]
fn reveal_file(app: AppHandle, name: String, current: State<'_, Current>) -> Result<(), String> {
    let path = current.get()?.path(&name).map_err(|e| e.to_string())?;
    app.opener().reveal_item_in_dir(path).map_err(|e| e.to_string())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Deleted {
    deleted: bool,
    /// Its current contents could not be committed first, so nothing was
    /// deleted. Retry with `force` to delete anyway.
    keep_error: Option<String>,
    /// Deleted, but the deletion is not committed.
    commit_error: Option<String>,
}

/// Delete a file: commit its current contents (so the deletion can be undone
/// from the corpus repo's history), close its window or inset, remove it, and commit
/// that. A window showing it should have saved first.
#[tauri::command]
fn delete_file(
    app: AppHandle,
    name: String,
    force: bool,
    current: State<'_, Current>,
    docs: State<'_, Documents>,
) -> Result<Deleted, String> {
    if name == MARKER {
        return Err(format!("{MARKER} marks the folder as a corpus, so it cannot be deleted here"));
    }
    let corpus = current.get()?;
    if let Err(e) = corpus.commit(&name, Change::Saved) {
        if !force {
            return Ok(Deleted { deleted: false, keep_error: Some(e.to_string()), commit_error: None });
        }
    }
    if let Some(d) = docs.list().into_iter().find(|d| d.name == name) {
        if let (true, Some(id)) = (d.inset, Corpus::parse_id(&name)) {
            docs.release(&d.label, &id);
            send(&app, &d.label, "inset-deleted", id);
        } else {
            if let Some(window) = app.get_webview_window(&d.label) {
                window.destroy().map_err(|e| format!("could not close its window: {e}"))?;
            }
            docs.remove(&d.label);
        }
        announce_documents(&app);
    }
    corpus.remove(&name).map_err(|e| e.to_string())?;
    let commit_error = corpus.commit(&name, Change::Deleted).err().map(|e| e.to_string());
    snippets_changed(&app, None);
    Ok(Deleted { deleted: true, keep_error: None, commit_error })
}

/// Replace a file's tags, which renames it, and commit the rename on its own
/// ("edited tags on <id>"). Save the file's contents first so content and
/// tag changes stay in separate commits.
#[tauri::command]
fn retag_file(
    app: AppHandle,
    name: String,
    tags: Vec<String>,
    current: State<'_, Current>,
) -> Result<Created, String> {
    let corpus = current.get()?;
    let entry = corpus.retag(&name, &tags).map_err(|e| e.to_string())?;
    let commit_error = if entry.name == name {
        None
    } else {
        follow_rename(&app, &corpus, &name, &entry.name);
        corpus
            .commit_rename(
                &name,
                &entry.name,
                &chartographer_corpus::git::message(Change::EditedTags, &Corpus::label(&entry.name)),
            )
            .err()
            .map(|e| e.to_string())
    };
    Ok(Created { entry, outcome: CommitOutcome { commit_error }, tag_error: None })
}

/// A document that embeds a file, and how many times.
#[derive(Serialize)]
struct Caller {
    entry: Entry,
    count: usize,
}

/// The documents that embed a file (by its id), for the inspector. `None`
/// when the file has no id, so nothing can embed it. Documents that cannot
/// be read are listed in `errors`.
#[derive(Serialize)]
struct ReferencedBy {
    callers: Option<Vec<Caller>>,
    errors: Vec<String>,
}

#[tauri::command]
fn referenced_by(name: String, current: State<'_, Current>) -> Result<ReferencedBy, String> {
    let Some(id) = Corpus::parse_id(&name) else {
        return Ok(ReferencedBy { callers: None, errors: vec![] });
    };
    let corpus = current.get()?;
    let mut callers = vec![];
    let mut errors = vec![];
    for entry in corpus.list().map_err(|e| e.to_string())? {
        if entry.kind != Kind::Document {
            continue;
        }
        match corpus.read(&entry.name) {
            Ok(text) => {
                let count = markdown::images(&text).iter().filter(|(target, _)| *target == id).count();
                if count > 0 {
                    callers.push(Caller { entry, count });
                }
            }
            Err(e) => errors.push(format!("{}: {e}", entry.name)),
        }
    }
    Ok(ReferencedBy { callers: Some(callers), errors })
}

/// The start of a file, for the inspector.
#[tauri::command]
fn peek_file(name: String, current: State<'_, Current>) -> Result<Peek, String> {
    current.get()?.peek(&name, 16 * 1024).map_err(|e| e.to_string())
}

/// The open corpus's math prelude, read fresh so edits to the marker file
/// apply at the next render.
fn prelude(current: &Current) -> Result<String, String> {
    Ok(current.get()?.config()?.math.prelude)
}

/// Render once, outside the editing queue (for the inspector), on a
/// background thread so the window stays responsive.
#[tauri::command]
async fn render_preview(
    name: String,
    kind: JobKind,
    text: String,
    renderer: State<'_, Arc<Renderer>>,
    current: State<'_, Current>,
) -> Result<RenderResult, String> {
    let renderer = Arc::clone(&renderer);
    let prelude = prelude(&current);
    let corpus = current.get().ok();
    tauri::async_runtime::spawn_blocking(move || {
        render_queue::render_safely(&renderer, Job { seq: 0, kind, text, unsaved: HashMap::new(), prelude, corpus, id: Corpus::parse_id(&name), owner: Owner::File(Corpus::label(&name)) })
    })
    .await
    .map_err(|e| e.to_string())
}

/// Queue a render of the calling window's page, with the unsaved text of the
/// snippets it holds, by id. The result arrives later as a `render` event.
#[tauri::command]
fn request_render(
    window: WebviewWindow,
    seq: u64,
    kind: JobKind,
    text: String,
    unsaved: HashMap<String, String>,
    queue: State<'_, RenderQueue>,
    current: State<'_, Current>,
    docs: State<'_, Documents>,
) {
    let corpus = current.get().ok();
    let id = docs.name_of(window.label(), None).and_then(|name| Corpus::parse_id(&name));
    let owner = Owner::Window(window.label().to_owned());
    queue.submit(window.label(), Job { seq, kind, text, unsaved, prelude: prelude(&current), corpus, id, owner });
}

/// The standard menu, with Export PDF in File, and with Quit going through the home window's close so that
/// documents are saved and the user is asked. (The stock item ends the process
/// without closing any window.)
fn menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let menu = Menu::default(app)?;
    for item in menu.items()? {
        let Some(submenu) = item.as_submenu() else { continue };
        if submenu.text()?.replace('&', "") == "File" {
            let export = MenuItem::with_id(app, "export", "Export PDF…", true, Some("CmdOrCtrl+P"))?;
            submenu.insert_items(&[&export, &PredefinedMenuItem::separator(app)?], 0)?;
        }
        for (i, item) in submenu.items()?.iter().enumerate() {
            let MenuItemKind::Predefined(p) = item else { continue };
            let text = p.text()?.replace('&', "");
            if text.starts_with("Quit") || text.starts_with("Exit") {
                submenu.remove_at(i)?;
                submenu.insert(&MenuItem::with_id(app, "quit", text, true, Some("CmdOrCtrl+Q"))?, i)?;
                break;
            }
        }
    }
    Ok(menu)
}

fn main() {
    // `chartographer <dir>` opens that corpus directly.
    let mut startup_error = None;
    let initial = std::env::args().nth(1).and_then(|dir| match Corpus::open(&dir) {
        Ok(p) => Some(p),
        Err(e) => {
            startup_error = Some(format!("could not open {dir}: {e}"));
            None
        }
    });

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(stay_here())
        .manage(Current(Mutex::new(initial)))
        .manage(StartupError(startup_error))
        .manage(Documents::default())
        .manage(Rearranging::default())
        .manage(export::Exports::default())
        // Here, not in `setup`: the first listing needs it.
        .manage(Arc::new(Renderer::new()))
        .menu(menu)
        .on_menu_event(|app, event| {
            // "file:<action>:<name>", from the file list's menu.
            if let Some((action, name)) = event.id().as_ref().strip_prefix("file:").and_then(|r| r.split_once(':')) {
                #[derive(Serialize, Clone)]
                struct FileMenu<'a> {
                    action: &'a str,
                    name: &'a str,
                }
                send(app, HOME, "file-menu", FileMenu { action, name });
                return;
            }
            // "snippet:<window>:<id>", from a document window's menu.
            if let Some((window, id)) = event.id().as_ref().strip_prefix("snippet:").and_then(|r| r.split_once(':')) {
                send(app, window, "open-snippet", id);
                return;
            }
            // The window in front knows which page is meant.
            if event.id() == "export" {
                let windows = app.webview_windows();
                if let Some(label) = windows.iter().find(|(_, w)| w.is_focused().unwrap_or(false)).map(|(label, _)| label) {
                    send(app, label, "export", ());
                }
                return;
            }
            if event.id() != "quit" {
                return;
            }
            match app.get_webview_window(HOME) {
                // Forward first: it may have to ask something. It asks more when it
                // is only being closed, so it is told that this is quitting.
                Some(home) => {
                    send(app, HOME, "quitting", ());
                    let closing = home.unminimize().and_then(|()| home.set_focus()).and_then(|()| home.close());
                    if let Err(e) = closing {
                        eprintln!("could not close the home window: {e}");
                    }
                }
                None => app.exit(0),
            }
        })
        .on_window_event(|window, event| {
            if let WindowEvent::Destroyed = event {
                let app = window.app_handle();
                if app.state::<Documents>().remove(window.label()) {
                    announce_documents(app);
                    save_placements(app);
                }
                let closed = Owner::Window(window.label().to_owned());
                app.state::<Arc<Renderer>>().retain(|owner| *owner.root() != closed);
            }
        })
        .setup(|app| {
            let handle = app.handle().clone();
            let renderer = Arc::clone(&app.state::<Arc<Renderer>>());
            let queue = RenderQueue::start(renderer, move |window, result| {
                send(&handle, window, "render", result);
            });
            app.manage(queue);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            current_corpus,
            pick_corpus,
            switch_corpus,
            list_files,
            list_snippets,
            unused_id,
            create_file,
            open_document,
            restore_documents,
            open_snippet,
            hold_snippet,
            release_snippet,
            open_link,
            open_documents,
            close_documents,
            read_document,
            save_document,
            commit_document,
            set_dirty,
            retry_commit,
            retag_file,
            file_menu,
            files_menu,
            snippet_menu,
            reveal_file,
            delete_file,
            peek_file,
            referenced_by,
            render_preview,
            request_render,
            export::export_pdf,
            export::page_to_export,
            export::page_laid_out,
        ])
        .run(tauri::generate_context!())
        .expect("error while running chartographer");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snippet_labels() {
        let dir = std::env::temp_dir().join(format!("chartographer-labels-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in [MARKER, "aaaaa1 [unit 6] [x=2].md", "bbbbb2.typ", "ccccc3.md", "ccccc3 [y].md"] {
            std::fs::write(dir.join(name), "").unwrap();
        }
        let entries = Corpus::open(&dir).unwrap().list().unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let label = |id| snippet_label(&entries, id);
        assert_eq!(label("aaaaa1"), ("Open aaaaa1  unit 6 · x=2".into(), true));
        assert_eq!(label("bbbbb2"), ("Open bbbbb2".into(), true));
        assert_eq!(label("ccccc3"), ("ccccc3: 2 files have this id".into(), false));
        assert_eq!(label("ddddd4"), ("ddddd4: no file has this id".into(), false));
    }
}
