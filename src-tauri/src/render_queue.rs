//! Latest-only render queue.
//!
//! At most one request waits per window: a new request replaces whatever that
//! window still had waiting, and never another window's. One worker thread
//! takes the waiting requests in turn, renders them, and reports each result
//! for its window, tagged with the request's sequence number so the window can
//! ignore results older than the one it already shows.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use chartographer_corpus::Corpus;
use chartographer_render::{MathStyle, Owner, Renderer};

use crate::compose::Composer;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JobKind {
    /// A `.typ` file: bare Typst math.
    Formula,
    /// A `.md` file.
    Document,
    /// A `.svg` file, shown as an image.
    Graphic,
}

pub struct Job {
    pub seq: u64,
    pub kind: JobKind,
    pub text: String,
    /// Unsaved text of embedded snippets, by id, shown instead of what is saved.
    pub unsaved: HashMap<String, String>,
    /// The corpus's math prelude, or why it could not be read.
    pub prelude: Result<String, String>,
    /// Where embedded ids are looked up (documents only).
    pub corpus: Option<Corpus>,
    /// The id of the file being rendered, so it cannot embed itself.
    pub id: Option<String>,
    /// Whose render this is, for the cache.
    pub owner: Owner,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RenderResult {
    /// `warnings`, here and below: what is wrong, though it could be drawn.
    Formula { seq: u64, light: String, dark: String, warnings: Vec<String> },
    Document { seq: u64, html: String, warnings: Vec<String> },
    Graphic { seq: u64, light: String, dark: String },
    Err { seq: u64, errors: Vec<ErrorInfo> },
}

#[derive(Debug, Clone, Serialize)]
pub struct ErrorInfo {
    pub message: String,
    /// Byte range in the math text, if the error points there.
    pub start: Option<usize>,
    pub end: Option<usize>,
}

#[derive(Default)]
struct Slot {
    /// Window label and its waiting job, in turn order.
    waiting: VecDeque<(String, Job)>,
}

#[derive(Clone)]
pub struct RenderQueue {
    inner: Arc<(Mutex<Slot>, Condvar)>,
}

impl RenderQueue {
    /// Start the worker thread. `deliver` is called on the worker thread with
    /// each finished result and the label of the window that asked for it.
    pub fn start(
        renderer: Arc<Renderer>,
        deliver: impl Fn(&str, RenderResult) + Send + 'static,
    ) -> Self {
        let queue = Self { inner: Arc::new((Mutex::new(Slot::default()), Condvar::new())) };
        let worker = queue.clone();
        thread::Builder::new()
            .name("render".into())
            .spawn(move || {
                loop {
                    let (window, job) = worker.take();
                    deliver(&window, render_safely(&renderer, job));
                }
            })
            .expect("spawn render thread");
        queue
    }

    /// Queue a render for a window, replacing any request it still has
    /// waiting (the new one keeps that place in the queue).
    pub fn submit(&self, window: &str, job: Job) {
        let (lock, cvar) = &*self.inner;
        let mut slot = lock.lock().unwrap();
        match slot.waiting.iter_mut().find(|(w, _)| w == window) {
            Some((_, waiting)) => *waiting = job,
            None => slot.waiting.push_back((window.to_owned(), job)),
        }
        cvar.notify_one();
    }

    fn take(&self) -> (String, Job) {
        let (lock, cvar) = &*self.inner;
        let mut slot = cvar.wait_while(lock.lock().unwrap(), |s| s.waiting.is_empty()).unwrap();
        slot.waiting.pop_front().unwrap()
    }
}

fn panic_message(panic: &Box<dyn std::any::Any + Send>) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "unknown panic".into())
}

/// Render a job; a renderer panic becomes an error result instead of taking
/// down the calling thread.
pub fn render_safely(renderer: &Renderer, job: Job) -> RenderResult {
    let seq = job.seq;
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| render(renderer, job)))
        .unwrap_or_else(|panic| RenderResult::Err {
            seq,
            errors: vec![ErrorInfo {
                message: format!("renderer crashed: {}", panic_message(&panic)),
                start: None,
                end: None,
            }],
        })
}

fn render(renderer: &Renderer, job: Job) -> RenderResult {
    if let JobKind::Graphic = job.kind {
        let dark = chartographer_render::graphic::dark(&job.text);
        return RenderResult::Graphic { seq: job.seq, light: job.text, dark };
    }
    if let JobKind::Document = job.kind {
        let Some(corpus) = &job.corpus else {
            let errors = vec![ErrorInfo { message: "no corpus is open".into(), start: None, end: None }];
            return RenderResult::Err { seq: job.seq, errors };
        };
        return match Composer::new(renderer, corpus, &job.prelude, job.id, job.owner, job.unsaved) {
            Ok(mut composer) => {
                let html = composer.render(&job.text);
                RenderResult::Document { seq: job.seq, html, warnings: composer.into_warnings() }
            }
            Err(e) => {
                let message = format!("could not list the corpus for embeds: {e}");
                RenderResult::Err { seq: job.seq, errors: vec![ErrorInfo { message, start: None, end: None }] }
            }
        };
    }
    let prelude = match &job.prelude {
        Ok(p) => p,
        Err(e) => {
            let errors = vec![ErrorInfo { message: e.clone(), start: None, end: None }];
            return RenderResult::Err { seq: job.seq, errors };
        }
    };
    match renderer.render_math(job.owner, prelude, &job.text, MathStyle::Display) {
        Ok(r) => RenderResult::Formula { seq: job.seq, light: r.light, dark: r.dark, warnings: r.warnings },
        Err(diags) => RenderResult::Err {
            seq: job.seq,
            errors: diags
                .into_iter()
                .map(|d| ErrorInfo {
                    message: d.message,
                    start: d.range.as_ref().map(|r| r.start),
                    end: d.range.as_ref().map(|r| r.end),
                })
                .collect(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn waiting_requests_are_replaced_per_window() {
        let (tx, rx) = mpsc::channel();
        let queue = RenderQueue { inner: Arc::new((Mutex::new(Slot::default()), Condvar::new())) };
        // Submit several from two windows before any worker runs: the last of
        // each survives, and neither replaces the other's.
        for seq in 1..=5 {
            for window in ["a", "b"] {
                let text = format!("x^{seq}");
                let owner = Owner::Window(window.into());
                let kind = JobKind::Formula;
                queue.submit(window, Job { seq, kind, text, unsaved: HashMap::new(), prelude: Ok(String::new()), corpus: None, id: None, owner });
            }
        }
        let worker = queue.clone();
        thread::spawn(move || {
            let renderer = Renderer::new();
            loop {
                let (window, job) = worker.take();
                tx.send((window, render(&renderer, job))).unwrap();
            }
        });
        for expected in ["a", "b"] {
            match rx.recv().unwrap() {
                (window, RenderResult::Formula { seq, .. }) => assert_eq!((window.as_str(), seq), (expected, 5)),
                other => panic!("unexpected {other:?}"),
            }
        }
        assert!(rx.recv_timeout(std::time::Duration::from_millis(200)).is_err());
    }
}
