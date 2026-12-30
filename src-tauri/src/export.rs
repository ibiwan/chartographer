//! Exporting a page as a PDF: a window that is never shown lays it out for paper
//! (print.html), and the system's own printing writes it to a file.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chartographer_corpus::{Corpus, Kind};
use chartographer_render::{Owner, Renderer};
use serde::Serialize;
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_dialog::DialogExt;

use crate::compose::Composer;

/// Long enough for any page; only there so that a failure nobody reports does not
/// wait for ever.
const PATIENCE: Duration = Duration::from_secs(120);

/// The pages being exported, by the label of the window that lays each one out.
#[derive(Default)]
pub struct Exports {
    pages: Mutex<HashMap<String, Page>>,
    count: AtomicU64,
}

struct Page {
    html: String,
    /// Told how many errors the page shows once it is laid out, or why it is not.
    laid_out: Sender<Result<usize, String>>,
}

#[derive(Serialize)]
pub struct Exported {
    path: String,
    /// How many errors can be seen in it.
    errors: usize,
    warnings: Vec<String>,
}

/// Ask where to, then export a page as it is on disk. `None` if the user cancels.
#[tauri::command]
pub async fn export_pdf(app: AppHandle, window: WebviewWindow, name: String) -> Result<Option<Exported>, String> {
    let corpus = app.state::<crate::Current>().get()?;
    if corpus.entry(&name).kind != Kind::Document {
        return Err("only Markdown pages can be exported".into());
    }
    let text = corpus.read(&name).map_err(|e| e.to_string())?;
    let title = title(&text).unwrap_or_else(|| Corpus::label(&name));
    let picked = app
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("Export PDF")
        .set_file_name(format!("{}.pdf", file_name(&title)))
        .add_filter("PDF", &["pdf"])
        .blocking_save_file();
    let Some(picked) = picked else { return Ok(None) };
    let to = picked.into_path().map_err(|e| e.to_string())?;
    tauri::async_runtime::spawn_blocking(move || export(&app, &corpus, &name, &text, &title, &to))
        .await
        .map_err(|e| e.to_string())?
        .map(Some)
}

/// Lay a page out in a window of its own, and print it to a file. Blocks, so not
/// for the main thread, which does the printing.
fn export(app: &AppHandle, corpus: &Corpus, name: &str, text: &str, title: &str, to: &Path) -> Result<Exported, String> {
    let exports = app.state::<Exports>();
    let label = format!("export-{}", exports.count.fetch_add(1, Ordering::Relaxed));
    let prelude = corpus.config().map(|c| c.math.prelude);
    // The window's own, so what is cached for it goes when it closes.
    let owner = Owner::Window(label.clone());
    let renderer = app.state::<Arc<Renderer>>();
    let mut composer = Composer::new(&renderer, corpus, &prelude, Corpus::parse_id(name), owner, HashMap::new())?;
    let html = composer.render_alone(text);
    let warnings = composer.into_warnings();

    let (laid_out, layout) = channel();
    exports.pages.lock().unwrap().insert(label.clone(), Page { html, laid_out });
    let window = WebviewWindowBuilder::new(app, &label, WebviewUrl::App("print.html".into()))
        .title(title)
        .inner_size(816.0, 1056.0)
        .visible(false)
        .focused(false)
        .build();
    let written = window.map_err(|e| e.to_string()).and_then(|window| {
        let written = write(&window, title, &layout, to);
        if let Err(e) = window.destroy() {
            eprintln!("could not close {label}: {e}");
        }
        written
    });
    exports.pages.lock().unwrap().remove(&label);
    Ok(Exported { path: to.to_string_lossy().into_owned(), errors: written?, warnings })
}

fn write(window: &WebviewWindow, title: &str, layout: &Receiver<Result<usize, String>>, to: &Path) -> Result<usize, String> {
    let errors = layout.recv_timeout(PATIENCE).map_err(|_| "the page was not laid out in time")??;
    // Not straight to where it goes: a failure must not spoil a file already there.
    let draft = std::env::temp_dir().join(format!("chartographer-{}-{}.pdf", std::process::id(), window.label()));
    let copied = print(window, title, &draft).and_then(|()| {
        let pdf = std::fs::read(&draft).map_err(|e| format!("nothing was printed: {e}"))?;
        if !pdf.starts_with(b"%PDF") {
            return Err("what was printed is not a PDF".into());
        }
        std::fs::write(to, pdf).map_err(|e| format!("could not write {}: {e}", to.display()))
    });
    let _ = std::fs::remove_file(&draft); // may not have been made
    copied.map(|()| errors)
}

/// The page that the calling window is to lay out.
#[tauri::command]
pub fn page_to_export(window: WebviewWindow, exports: State<'_, Exports>) -> Result<String, String> {
    let pages = exports.pages.lock().unwrap();
    pages.get(window.label()).map(|p| p.html.clone()).ok_or_else(|| "this window has nothing to export".into())
}

/// The calling window's page is laid out, showing this many errors; or it failed.
#[tauri::command]
pub fn page_laid_out(window: WebviewWindow, errors: usize, failure: Option<String>, exports: State<'_, Exports>) {
    if let Some(page) = exports.pages.lock().unwrap().get(window.label()) {
        let _ = page.laid_out.send(failure.map_or(Ok(errors), Err)); // may have stopped waiting
    }
}

/// A page's first heading, as plain text.
fn title(text: &str) -> Option<String> {
    let heading = text.lines().find(|l| l.starts_with('#'))?;
    let title: String = heading.trim_matches(['#', ' ']).chars().filter(|c| !"$*`".contains(*c)).collect();
    (!title.is_empty()).then_some(title)
}

/// `title` without what file names cannot have, or that would hide the file.
fn file_name(title: &str) -> String {
    let name: String = title.chars().map(|c| if c.is_control() || "/\\:?\"<>|".contains(c) { ' ' } else { c }).collect();
    let words: Vec<&str> = name.split_whitespace().collect();
    let name: String = words.join(" ").trim_matches(['.', ' ']).chars().take(100).collect();
    if name.is_empty() { "page".into() } else { name }
}

#[cfg(not(target_os = "macos"))]
fn print(_: &WebviewWindow, _: &str, _: &Path) -> Result<(), String> {
    Err("PDFs can only be exported on a Mac so far".into())
}

#[cfg(target_os = "macos")]
fn print(window: &WebviewWindow, title: &str, to: &Path) -> Result<(), String> {
    let (done, result) = channel();
    let (title, to) = (title.to_owned(), to.to_owned());
    window
        .with_webview(move |webview| {
            // SAFETY: on macOS this is the window's WKWebView, on the main thread.
            let webview = unsafe { &*webview.inner().cast::<objc2_web_kit::WKWebView>() };
            mac::print(webview, &title, &to, done);
        })
        .map_err(|e| e.to_string())?;
    result.recv_timeout(PATIENCE).map_err(|_| "it was not printed in time")?
}

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_void;
    use std::path::Path;
    use std::sync::mpsc::Sender;

    use objc2::rc::Retained;
    use objc2::runtime::{NSObject, ProtocolObject};
    use objc2::{AnyThread, DefinedClass, define_class, msg_send, sel};
    use objc2_app_kit::{NSPrintInfo, NSPrintJobSavingURL, NSPrintOperation, NSPrintSaveJob};
    use objc2_foundation::{NSCopying, NSString, NSURL};
    use objc2_web_kit::WKWebView;

    type Done = Sender<Result<(), String>>;

    /// In points: three quarters of an inch.
    const MARGIN: f64 = 54.0;

    define_class!(
        /// Told when printing ends.
        // SAFETY: NSObject has no requirements for its subclasses, and this has no Drop.
        #[unsafe(super(NSObject))]
        #[ivars = Done]
        struct Finish;

        impl Finish {
            #[unsafe(method(printed:success:context:))]
            fn printed(&self, _operation: &NSPrintOperation, success: bool, context: *mut c_void) {
                let result = if success { Ok(()) } else { Err("the system could not print it".into()) };
                let _ = self.ivars().send(result); // may have stopped waiting
                // SAFETY: `print` gave the operation this reference to `self`.
                let _ = unsafe { Retained::from_raw(context.cast::<Self>()) }.map(Retained::autorelease_ptr);
            }
        }
    );

    /// Print the web view's page to a file, with no panels. On the user's own paper size.
    pub fn print(webview: &WKWebView, title: &str, to: &Path, done: Done) {
        let Some(window) = webview.window() else {
            let _ = done.send(Err("the page has no window".into()));
            return;
        };
        let info: Retained<NSPrintInfo> = NSPrintInfo::sharedPrintInfo().copy();
        info.setTopMargin(MARGIN);
        info.setBottomMargin(MARGIN);
        info.setLeftMargin(MARGIN);
        info.setRightMargin(MARGIN);
        info.setHorizontallyCentered(false);
        info.setVerticallyCentered(false);
        let url = NSURL::fileURLWithPath(&NSString::from_str(&to.to_string_lossy()));
        // SAFETY: the value of this key is a URL. `finish` lives until `printed`, whose
        // signature is that of a didRunSelector, releases it.
        unsafe {
            info.setJobDisposition(NSPrintSaveJob);
            info.dictionary().setObject_forKey(&url, ProtocolObject::from_ref(NSPrintJobSavingURL));
            let operation = webview.printOperationWithPrintInfo(&info);
            operation.setShowsPrintPanel(false);
            operation.setShowsProgressPanel(false);
            operation.setJobTitle(Some(&NSString::from_str(title)));
            let finish = Finish::alloc().set_ivars(done);
            let finish: Retained<Finish> = msg_send![super(finish), init];
            let context = Retained::into_raw(finish.clone()).cast::<c_void>();
            operation.runOperationModalForWindow_delegate_didRunSelector_contextInfo(
                &window,
                Some(&finish),
                Some(sel!(printed:success:context:)),
                context,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(title("\nintro\n\n## The *area* of $f$ ##\n\n# B").as_deref(), Some("The area of f"));
        assert_eq!(title("no heading"), None);
        assert_eq!(title("#\n"), None);
        assert_eq!(file_name("Limits, 1/2: why?"), "Limits, 1 2 why");
        assert_eq!(file_name("../.."), "page");
    }
}
