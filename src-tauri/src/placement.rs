//! Which documents are open in a corpus, and where their windows are, kept
//! between runs in a file of the corpus.
//!
//! Not in the marker file: that is under git and written by hand. This one is
//! the app's own, and git is told to ignore it, in this clone only.

use std::fs;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub const FILE: &str = ".chartographer-windows.json";

/// A document window, in logical pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    /// The file's id, or its name if it has none, so that new tags on it do not
    /// matter.
    pub file: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// A rectangle: left, top, width, height.
pub type Rect = (f64, f64, f64, f64);

impl Placement {
    /// Whether enough of the title bar is on one of these screens to drag it.
    pub fn reachable(&self, screens: &[Rect]) -> bool {
        const TITLE: f64 = 28.0;
        const GRIP: f64 = 80.0;
        screens.iter().any(|&(x, y, w, h)| {
            let across = (self.x + self.width).min(x + w) - self.x.max(x);
            across >= GRIP.min(self.width) && self.y >= y && self.y + TITLE <= y + h
        })
    }
}

/// The windows last saved, in the order they were opened; none if there is no file yet.
pub fn read(root: &Path) -> Result<Vec<Placement>, String> {
    match fs::read_to_string(root.join(FILE)) {
        Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{FILE}: {e}")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(format!("{FILE}: {e}")),
    }
}

pub fn write(root: &Path, windows: &[Placement]) -> Result<(), String> {
    let path = root.join(FILE);
    let text = serde_json::to_string_pretty(windows).map_err(|e| e.to_string())? + "\n";
    if fs::read_to_string(&path).is_ok_and(|old| old == text) {
        return Ok(());
    }
    fs::write(&path, text).map_err(|e| format!("{FILE}: {e}"))?;
    ignore(root).map_err(|e| format!("telling git to ignore {FILE}: {e}"))
}

/// Have git ignore the file, without touching the corpus's own `.gitignore`.
fn ignore(root: &Path) -> io::Result<()> {
    let git = root.join(".git");
    if !git.is_dir() {
        return Ok(()); // no repo yet, or one kept elsewhere
    }
    let path = git.join("info/exclude");
    let mut text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    if text.lines().any(|l| l.trim() == FILE) {
        return Ok(());
    }
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(FILE);
    text.push('\n');
    fs::create_dir_all(git.join("info"))?;
    fs::write(path, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f64, y: f64) -> Placement {
        Placement { file: "aaaaa1".into(), x, y, width: 800.0, height: 500.0 }
    }

    #[test]
    fn round_trips_and_is_ignored_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(read(root), Ok(vec![]));
        fs::create_dir_all(root.join(".git/info")).unwrap();
        fs::write(root.join(".git/info/exclude"), "# mine").unwrap();
        for x in [1.0, 2.5] {
            write(root, &[at(x, 3.0)]).unwrap();
            assert_eq!(read(root), Ok(vec![at(x, 3.0)]));
        }
        assert_eq!(fs::read_to_string(root.join(".git/info/exclude")).unwrap(), format!("# mine\n{FILE}\n"));
        fs::write(root.join(FILE), "nonsense").unwrap();
        assert!(read(root).unwrap_err().starts_with(FILE));
    }

    #[test]
    fn only_windows_that_can_be_dragged_are_reachable() {
        let screens = [(0.0, 0.0, 1440.0, 900.0), (-1000.0, 100.0, 1000.0, 800.0)];
        for (x, y, ok) in [
            (100.0, 100.0, true),
            (-700.0, 50.0, true),   // across the first screen's edge
            (-900.0, 200.0, true),  // on the second
            (1400.0, 100.0, false), // a sliver
            (100.0, 890.0, false),  // its title is below
            (100.0, -40.0, false),  // or above
            (3000.0, 100.0, false), // a screen that is gone
        ] {
            assert_eq!(at(x, y).reachable(&screens), ok, "{x}, {y}");
        }
        assert!(!at(100.0, 100.0).reachable(&[]));
    }
}
