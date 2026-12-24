//! Open files: which window shows which file.
//!
//! A window shows one file as its page, and can hold others in insets: the
//! snippets being edited where the page embeds them. A file is open in at most
//! one place, so there is never more than one set of unsaved edits to it. Windows refer to their file only
//! through this table, so a rename (tag edit or import) updates one place and
//! a window can never save under a stale name.

use std::sync::Mutex;

use chartographer_corpus::Corpus;
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenDocument {
    /// The window's label.
    pub label: String,
    /// The file's current name.
    pub name: String,
    /// The window holds edits to the file that are not on disk.
    pub dirty: bool,
    /// Held in an inset, not as the window's page.
    pub inset: bool,
}

impl OpenDocument {
    /// Whether this is the window's page (`id` is `None`), or its inset for `id`.
    fn is(&self, label: &str, id: Option<&str>) -> bool {
        self.label == label
            && match id {
                None => !self.inset,
                Some(id) => self.inset && Corpus::parse_id(&self.name).as_deref() == Some(id),
            }
    }
}

#[derive(Default)]
struct Inner {
    open: Vec<OpenDocument>,
    next: u32,
}

#[derive(Default)]
pub struct Documents(Mutex<Inner>);

/// What to do to show a file.
#[derive(Debug, PartialEq, Eq)]
pub enum Claim {
    /// Already open in this window, as its page or in an inset.
    Existing(String),
    /// Not open: create a window with this label. The number counts windows
    /// opened so far.
    New(String, u32),
}

impl Documents {
    /// Find the window for a file, or reserve a label for a new one.
    pub fn claim(&self, name: &str) -> Claim {
        let mut inner = self.0.lock().unwrap();
        if let Some(d) = inner.open.iter().find(|d| d.name == name) {
            return Claim::Existing(d.label.clone());
        }
        let n = inner.next;
        inner.next += 1;
        let label = format!("doc-{n}");
        inner.open.push(OpenDocument { label: label.clone(), name: name.to_owned(), dirty: false, inset: false });
        Claim::New(label, n)
    }

    /// Open a file in an inset of a window. False if it is open somewhere already.
    pub fn hold(&self, label: &str, name: &str) -> bool {
        let mut inner = self.0.lock().unwrap();
        if inner.open.iter().any(|d| d.name == name) {
            return false;
        }
        inner.open.push(OpenDocument { label: label.to_owned(), name: name.to_owned(), dirty: false, inset: true });
        true
    }

    /// Forget a window's inset for `id`.
    pub fn release(&self, label: &str, id: &str) {
        self.0.lock().unwrap().open.retain(|d| !d.is(label, Some(id)));
    }

    /// The file a window shows as its page, or in its inset for `id`.
    pub fn name_of(&self, label: &str, id: Option<&str>) -> Option<String> {
        self.0.lock().unwrap().open.iter().find(|d| d.is(label, id)).map(|d| d.name.clone())
    }

    /// Record a file's new name; returns where it is open, if it is.
    pub fn rename(&self, from: &str, to: &str) -> Option<OpenDocument> {
        let mut inner = self.0.lock().unwrap();
        let d = inner.open.iter_mut().find(|d| d.name == from)?;
        d.name = to.to_owned();
        Some(d.clone())
    }

    pub fn set_dirty(&self, label: &str, id: Option<&str>, dirty: bool) {
        if let Some(d) = self.0.lock().unwrap().open.iter_mut().find(|d| d.is(label, id)) {
            d.dirty = dirty;
        }
    }

    /// Forget a window and its insets. Returns whether it was a document window.
    pub fn remove(&self, label: &str) -> bool {
        let mut inner = self.0.lock().unwrap();
        let before = inner.open.len();
        inner.open.retain(|d| d.label != label);
        inner.open.len() != before
    }

    pub fn list(&self) -> Vec<OpenDocument> {
        self.0.lock().unwrap().open.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_window_per_file_across_renames() {
        let docs = Documents::default();
        assert_eq!(docs.claim("a.typ"), Claim::New("doc-0".into(), 0));
        assert_eq!(docs.claim("b.md"), Claim::New("doc-1".into(), 1));
        assert_eq!(docs.claim("a.typ"), Claim::Existing("doc-0".into()));

        assert_eq!(docs.rename("a.typ", "a [x].typ").unwrap().label, "doc-0");
        assert_eq!(docs.rename("missing", "other"), None);
        assert_eq!(docs.name_of("doc-0", None).as_deref(), Some("a [x].typ"));
        assert_eq!(docs.claim("a [x].typ"), Claim::Existing("doc-0".into()));

        docs.set_dirty("doc-0", None, true);
        assert!(docs.list()[0].dirty);
        assert!(docs.remove("doc-0"));
        assert!(!docs.remove("doc-0"));
        // Labels are not reused.
        assert_eq!(docs.claim("a [x].typ"), Claim::New("doc-2".into(), 2));
    }

    #[test]
    fn insets_are_open_files_too() {
        let docs = Documents::default();
        docs.claim("aaaaa1.md");
        docs.claim("ccccc3.typ");
        assert!(docs.hold("doc-0", "bbbbb2.typ"));
        // Open once, wherever that is.
        assert!(!docs.hold("doc-0", "bbbbb2.typ"));
        assert!(!docs.hold("doc-0", "ccccc3.typ"));
        assert!(!docs.hold("doc-0", "aaaaa1.md"));
        assert_eq!(docs.claim("bbbbb2.typ"), Claim::Existing("doc-0".into()));

        assert!(docs.rename("bbbbb2.typ", "bbbbb2 [x].typ").unwrap().inset);
        assert_eq!(docs.name_of("doc-0", Some("bbbbb2")).as_deref(), Some("bbbbb2 [x].typ"));
        assert_eq!(docs.name_of("doc-0", None).as_deref(), Some("aaaaa1.md"));
        assert_eq!(docs.name_of("doc-1", Some("bbbbb2")), None);
        assert_eq!(docs.name_of("doc-1", Some("ccccc3")), None);

        docs.set_dirty("doc-0", Some("bbbbb2"), true);
        assert_eq!(docs.list().iter().map(|d| d.dirty).collect::<Vec<_>>(), [false, false, true]);
        docs.release("doc-0", "bbbbb2");
        assert_eq!(docs.list().len(), 2);
        assert!(docs.hold("doc-1", "bbbbb2 [x].typ"));
        assert!(docs.remove("doc-1"));
        assert_eq!(docs.list().len(), 1);
    }
}
