#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod render_queue;

use std::sync::{Arc, Mutex};

use chartographer_corpus::git::Change;
use chartographer_corpus::{Corpus, Entry, Import, Kind, MARKER, Peek};
use chartographer_render::Renderer;
use render_queue::{Job, JobKind, RenderQueue, RenderResult};
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};

/// The open corpus, if any.
#[derive(Default)]
struct Current(Mutex<Option<Corpus>>);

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
fn listing(corpus: &Corpus) -> Result<Listing, String> {
    let imports = corpus.import_strays().map_err(|e| e.to_string())?;
    // The marker (corpus settings) first, then the snippets.
    let mut entries = vec![corpus.marker_entry()];
    entries.extend(corpus.list().map_err(|e| e.to_string())?);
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
            FileView { entry, uncommitted }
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

fn view(corpus: &Corpus) -> Result<CorpusView, String> {
    Ok(CorpusView {
        name: corpus.name(),
        root: corpus.root().display().to_string(),
        marker: MARKER,
        listing: listing(corpus)?,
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
    current: State<'_, Current>,
    startup: State<'_, StartupError>,
) -> Result<Startup, String> {
    let corpus = current.0.lock().unwrap().as_ref().map(view).transpose()?;
    Ok(Startup { corpus, error: startup.0.clone() })
}

/// Pick a folder and open it as the corpus. A folder without the marker file
/// is made into a corpus only if the user agrees. Returns `None` if cancelled.
#[tauri::command]
async fn choose_corpus(
    app: AppHandle,
    current: State<'_, Current>,
) -> Result<Option<CorpusView>, String> {
    let Some(picked) = app.dialog().file().set_title("Open corpus folder").blocking_pick_folder()
    else {
        return Ok(None);
    };
    let dir = picked.into_path().map_err(|e| e.to_string())?;

    let mut commit_error = None;
    let corpus = match Corpus::open(&dir) {
        Ok(p) => p,
        Err(chartographer_corpus::Error::NotACorpus(_)) => {
            let create = app
                .dialog()
                .message(format!(
                    "{} is not a Chartographer corpus yet.\n\nCreate {MARKER} there to make it one?",
                    dir.display()
                ))
                .title("Make this folder a corpus?")
                .buttons(MessageDialogButtons::OkCancelCustom(
                    "Make Corpus".into(),
                    "Cancel".into(),
                ))
                .blocking_show();
            if !create {
                return Ok(None);
            }
            let corpus = Corpus::init(&dir).map_err(|e| e.to_string())?;
            commit_error = corpus.commit_marker().err().map(|e| e.to_string());
            corpus
        }
        Err(e) => return Err(e.to_string()),
    };

    let v = CorpusView { commit_error, ..view(&corpus)? };
    *current.0.lock().unwrap() = Some(corpus);
    Ok(Some(v))
}

#[tauri::command]
fn list_files(current: State<'_, Current>) -> Result<Listing, String> {
    listing(&current.get()?)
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
}

/// Create an empty file with a fresh id and commit it. `kind` is "formula" or
/// "document".
#[tauri::command]
fn create_file(kind: String, current: State<'_, Current>) -> Result<Created, String> {
    let kind = match kind.as_str() {
        "formula" => Kind::Formula,
        "document" => Kind::Document,
        other => return Err(format!("cannot create a file of kind {other:?}")),
    };
    let corpus = current.get()?;
    let entry = corpus.create(kind).map_err(|e| e.to_string())?;
    let outcome = commit(&corpus, &entry.name, Change::Created);
    Ok(Created { entry, outcome })
}

#[tauri::command]
fn read_file(name: String, current: State<'_, Current>) -> Result<String, String> {
    current.get()?.read(&name).map_err(|e| e.to_string())
}

/// Save a file, then stage and commit it. Commands without `async` run one at
/// a time on the main thread, so saves and commits never interleave.
#[tauri::command]
fn write_file(
    name: String,
    text: String,
    current: State<'_, Current>,
) -> Result<CommitOutcome, String> {
    let corpus = current.get()?;
    corpus.write(&name, &text).map_err(|e| e.to_string())?;
    Ok(commit(&corpus, &name, Change::Saved))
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

/// Replace a file's tags, which renames it, and commit the rename on its own
/// ("edited tags on <id>"). Save the file's contents first so content and
/// tag changes stay in separate commits.
#[tauri::command]
fn retag_file(
    name: String,
    tags: Vec<String>,
    current: State<'_, Current>,
) -> Result<Created, String> {
    let corpus = current.get()?;
    let entry = corpus.retag(&name, &tags).map_err(|e| e.to_string())?;
    let commit_error = if entry.name == name {
        None
    } else {
        corpus
            .commit_rename(
                &name,
                &entry.name,
                &chartographer_corpus::git::message(Change::EditedTags, &Corpus::label(&entry.name)),
            )
            .err()
            .map(|e| e.to_string())
    };
    Ok(Created { entry, outcome: CommitOutcome { commit_error } })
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
    kind: JobKind,
    text: String,
    renderer: State<'_, Arc<Renderer>>,
    current: State<'_, Current>,
) -> Result<RenderResult, String> {
    let renderer = Arc::clone(&renderer);
    let prelude = prelude(&current);
    tauri::async_runtime::spawn_blocking(move || {
        render_queue::render_safely(&renderer, Job { seq: 0, kind, text, prelude })
    })
    .await
    .map_err(|e| e.to_string())
}

/// Queue a render. The result arrives later as a `render` event.
#[tauri::command]
fn request_render(
    seq: u64,
    kind: JobKind,
    text: String,
    queue: State<'_, RenderQueue>,
    current: State<'_, Current>,
) {
    queue.submit(Job { seq, kind, text, prelude: prelude(&current) });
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
        .manage(Current(Mutex::new(initial)))
        .manage(StartupError(startup_error))
        .setup(|app| {
            let handle = app.handle().clone();
            let renderer = Arc::new(Renderer::new());
            app.manage(Arc::clone(&renderer));
            let queue = RenderQueue::start(renderer, move |result| {
                // If the event cannot reach the window there is no UI to tell.
                if let Err(e) = handle.emit("render", result) {
                    eprintln!("could not deliver a render result: {e}");
                }
            });
            app.manage(queue);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            current_corpus,
            choose_corpus,
            list_files,
            create_file,
            read_file,
            write_file,
            retry_commit,
            retag_file,
            peek_file,
            render_preview,
            request_render,
        ])
        .run(tauri::generate_context!())
        .expect("error while running chartographer");
}
