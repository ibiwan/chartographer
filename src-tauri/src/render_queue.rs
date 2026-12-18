//! Latest-only render queue.
//!
//! At most one request waits at a time: a new request replaces whatever was
//! still waiting. One worker thread takes the waiting request, renders it, and
//! reports the result, tagged with the request's sequence number so the UI can
//! ignore results older than the one it already shows.

use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use chartographer_render::{Renderer, markdown};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JobKind {
    /// A `.typ` file: bare Typst math.
    Formula,
    /// A `.md` file.
    Document,
}

pub struct Job {
    pub seq: u64,
    pub kind: JobKind,
    pub text: String,
    /// The corpus's math prelude, or why it could not be read.
    pub prelude: Result<String, String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RenderResult {
    Formula { seq: u64, light: String, dark: String },
    Document { seq: u64, html: String },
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
    waiting: Option<Job>,
}

#[derive(Clone)]
pub struct RenderQueue {
    inner: Arc<(Mutex<Slot>, Condvar)>,
}

impl RenderQueue {
    /// Start the worker thread. `deliver` is called on the worker thread with
    /// each finished result.
    pub fn start(renderer: Arc<Renderer>, deliver: impl Fn(RenderResult) + Send + 'static) -> Self {
        let queue = Self { inner: Arc::new((Mutex::new(Slot::default()), Condvar::new())) };
        let worker = queue.clone();
        thread::Builder::new()
            .name("render".into())
            .spawn(move || {
                loop {
                    deliver(render_safely(&renderer, worker.take()));
                }
            })
            .expect("spawn render thread");
        queue
    }

    /// Queue a render, dropping any request that is still waiting.
    pub fn submit(&self, job: Job) {
        let (lock, cvar) = &*self.inner;
        lock.lock().unwrap().waiting = Some(job);
        cvar.notify_one();
    }

    fn take(&self) -> Job {
        let (lock, cvar) = &*self.inner;
        let mut slot = cvar.wait_while(lock.lock().unwrap(), |s| s.waiting.is_none()).unwrap();
        slot.waiting.take().unwrap()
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
    if let JobKind::Document = job.kind {
        return RenderResult::Document { seq: job.seq, html: markdown::to_html(&job.text) };
    }
    let prelude = match &job.prelude {
        Ok(p) => p,
        Err(e) => {
            let errors = vec![ErrorInfo { message: e.clone(), start: None, end: None }];
            return RenderResult::Err { seq: job.seq, errors };
        }
    };
    match renderer.render_math(prelude, &job.text) {
        Ok(r) => RenderResult::Formula { seq: job.seq, light: r.light, dark: r.dark },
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
    fn waiting_request_is_replaced() {
        let (tx, rx) = mpsc::channel();
        let queue = RenderQueue { inner: Arc::new((Mutex::new(Slot::default()), Condvar::new())) };
        // Submit several before any worker runs: only the last survives.
        for seq in 1..=5 {
            queue.submit(Job { seq, kind: JobKind::Formula, text: format!("x^{seq}"), prelude: Ok(String::new()) });
        }
        let worker = queue.clone();
        thread::spawn(move || {
            let renderer = Renderer::new();
            loop {
                tx.send(render(&renderer, worker.take())).unwrap();
            }
        });
        match rx.recv().unwrap() {
            RenderResult::Formula { seq, .. } => assert_eq!(seq, 5),
            other => panic!("unexpected {other:?}"),
        }
        assert!(rx.recv_timeout(std::time::Duration::from_millis(200)).is_err());
    }
}
