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
    }
}

/// Make sure the corpus root is itself a git repository (not just inside one).
pub fn ensure_repo(root: &Path) -> Result<(), GitError> {
    if root.join(".git").exists() {
        return Ok(());
    }
    run(root, &["init", "--quiet"]).map(|_| ())
}

/// Stage and commit exactly one file. Returns `false` when there was nothing
/// to commit (the file already matches the last commit).
pub fn commit_file(root: &Path, name: &str, message: &str) -> Result<bool, GitError> {
    ensure_repo(root)?;
    run(root, &["add", "--", name])?;
    if staged_unchanged(root, name)? {
        return Ok(false);
    }
    // With a path given, git commits only that path, even if other files
    // happen to be staged.
    run(root, &["commit", "--quiet", "-m", message, "--", name])?;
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

fn staged_unchanged(root: &Path, name: &str) -> Result<bool, GitError> {
    let out = git(root, &["diff", "--cached", "--quiet", "--", name])?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(failure("diff", &out)),
    }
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
    fn init_only_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!dir.path().join(".git").exists());
        ensure_repo(dir.path()).unwrap();
        assert!(dir.path().join(".git").exists());
        ensure_repo(dir.path()).unwrap();
    }
}
