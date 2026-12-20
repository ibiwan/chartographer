//! Open document windows: which window shows which file.
//!
//! A file is open in at most one window. Windows refer to their file only
//! through this table, so a rename (tag edit or import) updates one place and
//! a window can never save under a stale name.

use std::sync::Mutex;

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenDocument {
    /// The window's label.
    pub label: String,
    /// The file's current name.
    pub name: String,
    /// The window holds edits that are not on disk.
    pub dirty: bool,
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
    /// Already open in this window.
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
        inner.open.push(OpenDocument { label: label.clone(), name: name.to_owned(), dirty: false });
        Claim::New(label, n)
    }

    /// The file a window shows.
    pub fn name_of(&self, label: &str) -> Option<String> {
        self.0.lock().unwrap().open.iter().find(|d| d.label == label).map(|d| d.name.clone())
    }

    /// Record a file's new name; returns the window showing it, if any.
    pub fn rename(&self, from: &str, to: &str) -> Option<String> {
        let mut inner = self.0.lock().unwrap();
        let d = inner.open.iter_mut().find(|d| d.name == from)?;
        d.name = to.to_owned();
        Some(d.label.clone())
    }

    pub fn set_dirty(&self, label: &str, dirty: bool) {
        if let Some(d) = self.0.lock().unwrap().open.iter_mut().find(|d| d.label == label) {
            d.dirty = dirty;
        }
    }

    /// Forget a window. Returns whether it was a document window.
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

        assert_eq!(docs.rename("a.typ", "a [x].typ"), Some("doc-0".into()));
        assert_eq!(docs.rename("missing", "other"), None);
        assert_eq!(docs.name_of("doc-0").as_deref(), Some("a [x].typ"));
        assert_eq!(docs.claim("a [x].typ"), Claim::Existing("doc-0".into()));

        docs.set_dirty("doc-0", true);
        assert!(docs.list()[0].dirty);
        assert!(docs.remove("doc-0"));
        assert!(!docs.remove("doc-0"));
        // Labels are not reused.
        assert_eq!(docs.claim("a [x].typ"), Claim::New("doc-2".into(), 2));
    }
}
