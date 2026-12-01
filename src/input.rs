//! Inputs: a folder every agent of a run is given to read (`--input-git <repo>[:<name>]`). A
//! snapshot of a git repository's tracked files only, so ignored files (`.env`, build output)
//! never reach an agent. Taken once at launch and recorded as `input.snapshot` (which commit,
//! whether the working tree had uncommitted changes, which files); the one snapshot is mounted
//! read-only at `/work/<name>/` in every agent's container, spawned ones included (an OS of
//! 20k files is read in place and grepped, never copied per agent).

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

/// One snapshot, ready to mount into agents' containers.
#[derive(Clone, Debug)]
pub struct Snapshot {
    /// Where agents find it: `/work/<name>/`.
    pub name: String,
    pub dir: PathBuf,
    pub source: PathBuf,
    pub commit: String,
    /// The working tree had changes not yet committed (they're included as they stand).
    pub dirty: bool,
    pub files: Vec<String>,
    pub bytes: u64,
}

/// `<repo>` or `<repo>:<name>` (default name: the repo folder's name).
pub fn parse(spec: &str) -> (PathBuf, String) {
    let (path, name) = match spec.rsplit_once(':') {
        Some((p, n)) if !n.contains('/') && !n.is_empty() => (p, Some(n)),
        _ => (spec, None),
    };
    let path = PathBuf::from(path);
    let name = name.map(String::from).unwrap_or_else(|| {
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "source".into())
    });
    (path, name)
}

fn git(repo: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .context("running git")?;
    if !out.status.success() {
        bail!(
            "git {} in {}: {}",
            args.join(" "),
            repo.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(out.stdout)
}

/// Copy the repo's tracked files (as they are in the working tree) into a fresh folder, once
/// per run.
pub fn snapshot_git(spec: &str, run_id: &str) -> Result<Snapshot> {
    let (source, name) = parse(spec);
    let source = source
        .canonicalize()
        .with_context(|| format!("--input-git: no folder {}", source.display()))?;
    let listed = git(&source, &["ls-files", "-z"])?;
    let files: Vec<String> = listed
        .split(|b| *b == 0)
        .filter(|f| !f.is_empty())
        .map(|f| String::from_utf8_lossy(f).into_owned())
        .collect();
    let commit = String::from_utf8_lossy(&git(&source, &["rev-parse", "HEAD"])?)
        .trim()
        .to_string();
    let dirty = !git(&source, &["status", "--porcelain", "--untracked-files=no"])?.is_empty();
    let dir = std::env::temp_dir().join(format!("commonkernel-{run_id}-input-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    let mut bytes = 0;
    for f in &files {
        let from = source.join(f);
        // A tracked file deleted in the working tree, or a submodule: skip it.
        if !from.is_file() {
            continue;
        }
        let to = dir.join(f);
        std::fs::create_dir_all(to.parent().expect("a file has a folder"))?;
        bytes += std::fs::copy(&from, &to).with_context(|| format!("copying {f}"))?;
    }
    Ok(Snapshot {
        name,
        dir,
        source,
        commit,
        dirty,
        files,
        bytes,
    })
}

/// What every agent's container mounts: (name, host folder), read-only at `/work/<name>`.
pub fn mounts(inputs: &[Snapshot]) -> Vec<(String, PathBuf)> {
    inputs
        .iter()
        .map(|s| (s.name.clone(), s.dir.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_default_to_the_folder() {
        assert_eq!(
            parse("/a/b/repo"),
            (PathBuf::from("/a/b/repo"), "repo".into())
        );
        assert_eq!(
            parse("/a/repo:source"),
            (PathBuf::from("/a/repo"), "source".into())
        );
    }

    #[test]
    fn only_tracked_files_are_taken() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("r");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        let g = |args: &[&str]| {
            Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .unwrap()
        };
        g(&["init", "-q"]);
        std::fs::write(repo.join("src/main.rs"), "fn main() {}").unwrap();
        std::fs::write(repo.join(".gitignore"), ".env\n").unwrap();
        std::fs::write(repo.join(".env"), "KEY=secret").unwrap();
        g(&["add", "-A"]);
        g(&[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-q",
            "-m",
            "x",
        ]);
        let s = snapshot_git(repo.to_str().unwrap(), "test").unwrap();
        assert!(s.dir.join("src/main.rs").exists());
        assert!(
            !s.dir.join(".env").exists(),
            "ignored files never reach agents"
        );
        assert!(!s.dirty);
        assert_eq!(
            mounts(std::slice::from_ref(&s)),
            vec![("r".to_string(), s.dir.clone())]
        );
        let _ = std::fs::remove_dir_all(&s.dir);
    }
}
