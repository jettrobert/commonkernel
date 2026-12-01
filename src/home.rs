//! Where commonkernel keeps its things, so the program works the same from any directory:
//!
//! - `~/.commonkernel/commonkernel.sqlite`: the one event log every run is recorded into.
//! - `~/.commonkernel/projects/<project>/swarms/<swarm>.json`: saved swarm recipes.
//! - `~/.commonkernel/packages/<name>/`: installed packages (workloads and swarm templates;
//!   see `package`).
//! - `~/.commonkernel/workloads/<name>/`: your own workloads, outside any package (optional).
//! - `~/.commonkernel/keys.json`: which key reference each role uses on this machine.
//!
//! `COMMONKERNEL_HOME` moves all of it (tests use a temporary folder).
//!
//! The reference agent's source and the `ck.py` helpers are compiled into the program, so an
//! installed `commonkernel` needs nothing from the repo; they are written out to a temporary
//! folder when needed. After changing `agent/` or `programs/` in the repo, reinstall. Workloads
//! come only from packages (the kernel ships none).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// The reference agent's build context, file by file (its `target/` is left out on purpose).
const AGENT_FILES: &[(&str, &[u8])] = &[
    (".dockerignore", include_bytes!("../agent/.dockerignore")),
    ("Cargo.lock", include_bytes!("../agent/Cargo.lock")),
    ("Cargo.toml", include_bytes!("../agent/Cargo.toml")),
    ("Dockerfile", include_bytes!("../agent/Dockerfile")),
    ("src/main.rs", include_bytes!("../agent/src/main.rs")),
];

/// Helpers for workloads' own programs (`import ck`), mounted at /ck when they run.
const CK_PY: &[u8] = include_bytes!("../programs/ck.py");

/// A folder name for what this binary has compiled in: every binary version writes its
/// files to its own folder (`commonkernel-builtin-<hash>`), so a running run keeps seeing
/// the files it started with. On 2026-10-27 a newer binary rewrote the shared folder, the
/// running run hashed the new agent source into an image tag nobody had built, and a wake
/// failed ("Unable to find image").
fn builtin_dir() -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    CK_PY.hash(&mut h);
    for (rel, content) in AGENT_FILES {
        rel.hash(&mut h);
        content.hash(&mut h);
    }
    std::env::temp_dir().join(format!("commonkernel-builtin-{:016x}", h.finish()))
}

/// The folder holding `ck.py`, written out for mounting.
pub fn program_helpers() -> Result<PathBuf> {
    let dest = builtin_dir().join("ck");
    write_files(&dest, std::iter::once((Path::new("ck.py"), CK_PY)))?;
    Ok(dest)
}

pub fn dir() -> PathBuf {
    if let Some(h) = std::env::var_os("COMMONKERNEL_HOME") {
        return PathBuf::from(h);
    }
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
    home.join(".commonkernel")
}

/// The one log. Created (with its folder) on first use by whoever opens it.
pub fn log_path() -> PathBuf {
    dir().join("commonkernel.sqlite")
}

pub fn projects_dir() -> PathBuf {
    dir().join("projects")
}

/// `Polymarket Swarm` → `polymarket-swarm`: names as folder and file names.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_string()
}

/// Write `files` under `dest` unless they're already there unchanged.
fn write_files<'a>(dest: &Path, files: impl Iterator<Item = (&'a Path, &'a [u8])>) -> Result<()> {
    for (rel, content) in files {
        let to = dest.join(rel);
        if std::fs::read(&to).is_ok_and(|old| old == content) {
            continue;
        }
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&to, content).with_context(|| format!("writing {}", to.display()))?;
    }
    Ok(())
}

/// The reference agent's source, written out to a folder Docker can build from.
pub fn agent_context() -> Result<PathBuf> {
    let dest = builtin_dir().join("agent");
    write_files(
        &dest,
        AGENT_FILES
            .iter()
            .map(|(rel, content)| (Path::new(*rel), *content)),
    )?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_become_slugs() {
        assert_eq!(slug("Polymarket Swarm"), "polymarket-swarm");
        assert_eq!(slug("  All Test! (v2) "), "all-test-v2");
    }

    #[test]
    fn the_agent_source_is_compiled_in() {
        let agent = agent_context().unwrap();
        assert!(agent.join("src/main.rs").exists() && agent.join("Dockerfile").exists());
    }
}
