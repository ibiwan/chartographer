//! The corpus repo: a git repository at the corpus root.
//!
//! The tool commits one file at a time, right after it writes or creates that
//! file. It uses the `git` command line, so the user's own git configuration
//! (identity, signing, hooks) applies. The tool only ever commits to a corpus
//! repo, never to the tool repo.

use std::collections::HashSet;
use std::fmt;
use std::path::Path;
use std::process::Command;

/// What happened to a file, for the commit message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Created,
    Saved,
    EditedTags,
    Deleted,
}

/// Why a commit did not happen.
#[derive(Debug)]
pub struct GitError(pub String);

impl fmt::Display for GitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for GitError {}

/// The commit message for a change to a file. `label` is the file's id, or its
/// whole filename when the name does not parse.
pub fn message(change: Change, label: &str) -> String {
    match change {
        Change::Created => format!("created {label}"),
        Change::Saved => format!("saved changes to {label}"),
        Change::EditedTags => format!("edited tags on {label}"),
        Change::Deleted => format!("deleted {label}"),
    }
}

/// Make sure the corpus root is itself a git repository (not just inside one).
pub fn ensure_repo(root: &Path) -> Result<(), GitError> {
    if root.join(".git").exists() {
        return Ok(());
    }
    run(root, &["init", "--quiet"]).map(|_| ())
}

/// The commit message for a file moved into a folder of the corpus.
pub fn move_message(name: &str, folder: &str) -> String {
    format!("moved {name} to {folder}")
}

/// The commit message for a file imported under a new name.
pub fn import_message(id: &str, from: &str) -> String {
    format!("imported {id} from {from}")
}

/// Stage and commit exactly one file. Returns `false` when there was nothing
/// to commit (the file already matches the last commit).
pub fn commit_file(root: &Path, name: &str, message: &str) -> Result<bool, GitError> {
    commit_paths(root, &[name], message)
}

/// Stage and commit exactly these paths, as they are on disk now: a path that
/// no longer exists is committed as removed (a rename is its old and new
/// names). Returns `false` when none of them differ from the last commit.
pub fn commit_paths(root: &Path, names: &[&str], message: &str) -> Result<bool, GitError> {
    ensure_repo(root)?;
    for &name in names {
        if root.join(name).exists() {
            run(root, &["add", "--", name])?;
        } else {
            run(root, &["rm", "--cached", "--quiet", "--ignore-unmatch", "--", name])?;
        }
    }
    let mut args = vec!["diff", "--cached", "--no-renames", "--name-only", "-z", "--"];
    args.extend_from_slice(names);
    let changed = run(root, &args)?;
    let changed: Vec<&str> = changed.split('\0').filter(|s| !s.is_empty()).collect();
    if changed.is_empty() {
        return Ok(false);
    }
    // With paths given, git commits only those paths, even if other files
    // happen to be staged.
    let mut args = vec!["commit", "--quiet", "-m", message, "--"];
    args.extend_from_slice(&changed);
    run(root, &args)?;
    Ok(true)
}

/// Files at the top level of the corpus whose current contents are not in the
/// last commit: modified, staged, or untracked. `None` means the corpus has no
/// repo yet, so nothing in it is committed.
pub fn uncommitted(root: &Path) -> Result<Option<HashSet<String>>, GitError> {
    if !root.join(".git").exists() {
        return Ok(None);
    }
    let out = run(root, &["status", "--porcelain=v1", "-z", "--untracked-files=all"])?;
    let mut names = HashSet::new();
    let mut fields = out.split('\0').filter(|f| !f.is_empty());
    while let Some(entry) = fields.next() {
        // "XY path"; a rename or copy is followed by its old path, unused here.
        let (code, path) = entry.split_at(3.min(entry.len()));
        if code.starts_with('R') || code.starts_with('C') {
            fields.next();
        }
        if !path.contains('/') {
            names.insert(path.to_owned());
        }
    }
    Ok(Some(names))
}

fn run(root: &Path, args: &[&str]) -> Result<String, GitError> {
    let out = git(root, args)?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(failure(args[0], &out))
    }
}

fn git(root: &Path, args: &[&str]) -> Result<std::process::Output, GitError> {
    Command::new("git")
        // Corpus filenames hold brackets, which pathspecs would read as globs.
        .env("GIT_LITERAL_PATHSPECS", "1")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .map_err(|e| GitError(format!("could not run git: {e}")))
}

fn failure(what: &str, out: &std::process::Output) -> GitError {
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let detail = [stderr.trim(), stdout.trim()]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or("no output");
    GitError(format!("git {what} failed: {detail}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        ensure_repo(dir.path()).unwrap();
        // A local identity so the test does not depend on global git config.
        run(dir.path(), &["config", "user.name", "Test"]).unwrap();
        run(dir.path(), &["config", "user.email", "test@example.invalid"]).unwrap();
        run(dir.path(), &["config", "commit.gpgsign", "false"]).unwrap();
        dir
    }

    fn log(root: &Path) -> Vec<String> {
        run(root, &["log", "--format=%s"]).unwrap().lines().map(str::to_owned).collect()
    }

    #[test]
    fn messages() {
        assert_eq!(message(Change::Created, "10r28h"), "created 10r28h");
        assert_eq!(message(Change::Saved, "10r28h"), "saved changes to 10r28h");
        assert_eq!(message(Change::Saved, "notes.txt"), "saved changes to notes.txt");
        assert_eq!(message(Change::EditedTags, "10r28h"), "edited tags on 10r28h");
        assert_eq!(message(Change::Deleted, "10r28h"), "deleted 10r28h");
    }

    #[test]
    fn commits_one_file_and_skips_empty_commits() {
        let dir = repo();
        let root = dir.path();
        fs::write(root.join("a.typ"), "").unwrap();
        fs::write(root.join("b.typ"), "other").unwrap();

        assert!(commit_file(root, "a.typ", "created a").unwrap());
        fs::write(root.join("a.typ"), "x^2").unwrap();
        assert!(commit_file(root, "a.typ", "saved changes to a").unwrap());
        // Nothing changed: no commit.
        assert!(!commit_file(root, "a.typ", "saved changes to a").unwrap());

        assert_eq!(log(root), ["saved changes to a", "created a"]);
        // b.typ was never committed.
        let tracked = run(root, &["ls-files"]).unwrap();
        assert_eq!(tracked.trim(), "a.typ");
    }

    #[test]
    fn other_staged_files_stay_out_of_the_commit() {
        let dir = repo();
        let root = dir.path();
        fs::write(root.join("a.md"), "a").unwrap();
        fs::write(root.join("b.md"), "b").unwrap();
        run(root, &["add", "b.md"]).unwrap();
        commit_file(root, "a.md", "created a").unwrap();
        let committed = run(root, &["show", "--name-only", "--format=", "HEAD"]).unwrap();
        assert_eq!(committed.trim(), "a.md");
    }

    #[test]
    fn new_corpus_commits_its_marker() {
        let dir = tempfile::tempdir().unwrap();
        let corpus = crate::Corpus::init(dir.path()).unwrap();
        // Give the test repo its own identity before the first commit.
        ensure_repo(dir.path()).unwrap();
        run(dir.path(), &["config", "user.name", "Test"]).unwrap();
        run(dir.path(), &["config", "user.email", "test@example.invalid"]).unwrap();
        run(dir.path(), &["config", "commit.gpgsign", "false"]).unwrap();
        assert!(corpus.commit_marker().unwrap());
        assert_eq!(log(dir.path()), ["created corpus"]);
        assert_eq!(run(dir.path(), &["ls-files"]).unwrap().trim(), crate::MARKER);
    }

    #[test]
    fn reports_uncommitted_files() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(uncommitted(dir.path()).unwrap(), None);

        let dir = repo();
        let root = dir.path();
        fs::write(root.join("clean.md"), "c").unwrap();
        fs::write(root.join("edited.md"), "e").unwrap();
        commit_file(root, "clean.md", "created clean").unwrap();
        commit_file(root, "edited.md", "created edited").unwrap();
        fs::write(root.join("edited.md"), "changed outside").unwrap();
        fs::write(root.join("new [tag=a b].md"), "n").unwrap();

        let names = uncommitted(root).unwrap().unwrap();
        let mut names: Vec<_> = names.into_iter().collect();
        names.sort();
        assert_eq!(names, ["edited.md", "new [tag=a b].md"]);
    }

    #[test]
    fn commits_a_rename_as_one_change() {
        let dir = repo();
        let root = dir.path();
        fs::write(root.join("a [x].md"), "a").unwrap();
        fs::write(root.join("a x.md"), "glob bait").unwrap();
        commit_file(root, "a [x].md", "created a").unwrap();
        fs::rename(root.join("a [x].md"), root.join("a [y].md")).unwrap();
        assert!(commit_paths(root, &["a [x].md", "a [y].md"], "edited tags on a").unwrap());
        let files = run(root, &["show", "--name-status", "--no-renames", "--format=", "HEAD"]).unwrap();
        assert_eq!(files.trim(), "D\ta [x].md\nA\ta [y].md");
        // "a x.md" matches the glob "a [x].md" but was never committed.
        assert_eq!(run(root, &["ls-files"]).unwrap().trim(), "a [y].md");

        // An old name that was never committed: only the new one is added.
        fs::write(root.join("stray.txt"), "s").unwrap();
        fs::rename(root.join("stray.txt"), root.join("b [stray].txt")).unwrap();
        assert!(commit_paths(root, &["stray.txt", "b [stray].txt"], "imported b from stray.txt").unwrap());
        assert!(!commit_paths(root, &["stray.txt", "b [stray].txt"], "again").unwrap());
        assert_eq!(log(root)[0], "imported b from stray.txt");
    }

    #[test]
    fn strays_commit_a_move_then_an_import() {
        let dir = repo();
        let root = dir.path();
        let corpus = crate::Corpus::init(root).unwrap();
        fs::write(root.join("Notes.txt"), "n").unwrap();
        commit_file(root, "Notes.txt", "added by hand").unwrap();

        let steps = corpus.import_strays().unwrap();
        assert!(steps.iter().all(|s| s.error.is_none() && s.commit_error.is_none()), "{steps:?}");
        let id = crate::Corpus::label(steps[1].to.as_deref().unwrap());
        assert_eq!(
            log(root),
            [format!("imported {id} from Notes.txt"), "moved Notes.txt to incoming".into(), "added by hand".into()]
        );
        let tracked = run(root, &["ls-files"]).unwrap();
        assert_eq!(tracked.trim(), format!("{id} [notes].txt"));
    }

    #[test]
    fn deletes_after_keeping_the_last_contents() {
        let dir = repo();
        let root = dir.path();
        let corpus = crate::Corpus::init(root).unwrap();
        fs::write(root.join("a [x].md"), "first").unwrap();
        corpus.commit("a [x].md", Change::Created).unwrap();
        fs::write(root.join("a [x].md"), "unsaved in git").unwrap();
        // What the app does: commit what is there, then the removal.
        assert!(corpus.commit("a [x].md", Change::Saved).unwrap());
        corpus.remove("a [x].md").unwrap();
        assert!(corpus.commit("a [x].md", Change::Deleted).unwrap());
        assert_eq!(log(root), ["deleted a [x].md", "saved changes to a [x].md", "created a [x].md"]);
        assert_eq!(run(root, &["show", "HEAD~1:a [x].md"]).unwrap(), "unsaved in git");
        assert!(run(root, &["ls-files"]).unwrap().trim().is_empty());
        assert!(corpus.remove("../outside").is_err());
    }

    #[test]
    fn init_only_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!dir.path().join(".git").exists());
        ensure_repo(dir.path()).unwrap();
        assert!(dir.path().join(".git").exists());
        ensure_repo(dir.path()).unwrap();
    }
}
