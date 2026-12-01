//! Where API keys come from, behind one interface.
//!
//! A `CredentialSource` turns a reference (a variable name, an `op://` path) into a `Secret`.
//! Callers record *that* a resolution happened (source, reference, for whom) and never the
//! value. `Secret` refuses to print itself, so it can't end up in a log line by accident.

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

/// A credential value. `Debug`/`Display` print `[secret]`; read the value with `expose`.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Secret(value.into())
    }
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[secret]")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[secret]")
    }
}

/// Where one role's key is on this machine (`~/.commonkernel/keys.json`): a reference
/// (`DEEPSEEK_API_KEY`, `op://…`) and, for a variable name, the env file it's in. Never a value.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Binding {
    pub reference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_file: Option<PathBuf>,
}

fn keys_path() -> PathBuf {
    crate::home::dir().join("keys.json")
}

/// Every role bound on this machine.
pub fn bindings() -> Result<std::collections::BTreeMap<String, Binding>> {
    match std::fs::read_to_string(keys_path()) {
        Ok(text) => Ok(serde_json::from_str(&text).context("parsing ~/.commonkernel/keys.json")?),
        Err(_) => Ok(Default::default()),
    }
}

/// Bind `role` to a key reference on this machine.
pub fn bind(role: &str, binding: Binding) -> Result<()> {
    anyhow::ensure!(
        !binding.reference.starts_with("sk-") && !binding.reference.starts_with("tvly-"),
        "that looks like a key itself; give where it is (a variable name with --env-file, or op://…)"
    );
    let mut all = bindings()?;
    all.insert(role.to_string(), binding);
    std::fs::create_dir_all(crate::home::dir())?;
    std::fs::write(keys_path(), serde_json::to_vec_pretty(&all)?)?;
    Ok(())
}

/// A key as a recipe names it: `@role` is looked up in this machine's bindings; anything else
/// is a reference already (with `env_file` for a variable name).
pub fn through_role(reference: &str, env_file: &Path) -> Result<(String, PathBuf)> {
    let Some(role) = reference.strip_prefix('@') else {
        return Ok((reference.to_string(), env_file.to_path_buf()));
    };
    let b = bindings()?.remove(role).with_context(|| {
        format!(
            "no key bound to {reference} on this machine: commonkernel keys set {role} <reference>"
        )
    })?;
    Ok((
        b.reference,
        b.env_file.unwrap_or_else(|| env_file.to_path_buf()),
    ))
}

pub trait CredentialSource {
    /// Short name recorded in events, e.g. `env-file`.
    fn name(&self) -> &'static str;
    /// How the reference is written in events, e.g. `.env:DEEPSEEK_API_KEY`.
    fn describe(&self, reference: &str) -> String;
    fn resolve(&self, reference: &str) -> Result<Secret>;
}

/// `KEY=value` lines in a dotenv file. The reference is the key.
pub struct EnvFile {
    pub path: PathBuf,
}

impl CredentialSource for EnvFile {
    fn name(&self) -> &'static str {
        "env-file"
    }
    fn describe(&self, reference: &str) -> String {
        let file = self
            .path
            .file_name()
            .map_or("".into(), |f| f.to_string_lossy());
        format!("{file}:{reference}")
    }
    fn resolve(&self, reference: &str) -> Result<Secret> {
        let text = std::fs::read_to_string(&self.path)
            .with_context(|| format!("reading {}", self.path.display()))?;
        match parse_env(&text, reference) {
            Some(v) if !v.is_empty() => Ok(Secret(v)),
            _ => bail!("{reference} is not set in {}", self.path.display()),
        }
    }
}

/// The value of `key` in dotenv text: `KEY=value`, optional `export `, optional quotes.
fn parse_env(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let line = line.trim();
        let line = line.strip_prefix("export ").unwrap_or(line);
        let (k, v) = line.split_once('=')?;
        if line.starts_with('#') || k.trim() != key {
            return None;
        }
        let v = v.trim();
        let unquoted = v
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| v.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
            .unwrap_or(v);
        Some(unquoted.to_string())
    })
}

/// 1Password through the `op` CLI: `op read op://vault/item/field`, or
/// `op-item://<item id>/<field>` (an item by its id, in whatever vault it's in).
pub struct OnePassword;

/// Is this a 1Password reference of either form?
pub fn is_op(reference: &str) -> bool {
    reference.starts_with("op://") || reference.starts_with("op-item://")
}

impl CredentialSource for OnePassword {
    fn name(&self) -> &'static str {
        "1password"
    }
    fn describe(&self, reference: &str) -> String {
        reference.to_string()
    }
    fn resolve(&self, reference: &str) -> Result<Secret> {
        // One `op read` at a time across every commonkernel process: when 1Password needs
        // authorizing, runs started together each prompted at once and all but one failed
        // ("authorization prompt dismissed", 2026-10-25). Waiting turns that into one prompt;
        // the reads after it reuse the approval.
        let _one_at_a_time = op_lock();
        let out = match reference.strip_prefix("op-item://") {
            // `op-item://<id>/<field>`: the item by id; `op item get` needs no vault.
            Some(rest) => {
                let (id, field) = rest.split_once('/').unwrap_or((rest, "credential"));
                Command::new("op")
                    .args([
                        "item",
                        "get",
                        id,
                        "--fields",
                        &format!("label={field}"),
                        "--reveal",
                    ])
                    .output()
                    .context("running `op` (1Password CLI)")?
            }
            None => Command::new("op")
                .args(["read", "--no-newline", reference])
                .output()
                .context("running `op` (1Password CLI)")?,
        };
        if !out.status.success() {
            // op's error names the reference, not the value, so it is safe to show.
            bail!(
                "op read {reference}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(Secret(
            String::from_utf8(out.stdout)
                .context("op returned non-UTF-8")?
                .trim_end_matches(['\n', '\r'])
                .to_string(),
        ))
    }
}

/// An exclusive lock on `~/.commonkernel/op.lock`, held until dropped (closing the file
/// releases it). None when the file can't be opened: then reads just aren't serialized.
fn op_lock() -> Option<std::fs::File> {
    use std::os::fd::AsRawFd;
    let dir = crate::home::dir();
    std::fs::create_dir_all(&dir).ok()?;
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("op.lock"))
        .ok()?;
    // SAFETY: flock on a file descriptor we own; it blocks until the lock is free.
    let locked = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } == 0;
    locked.then_some(f)
}

/// One step of resolving a key, as it will be recorded.
#[derive(Debug)]
pub struct Resolution {
    pub source: &'static str,
    pub reference: String,
}

/// Resolve `reference`: an `op://` path goes to 1Password; anything else is a key in the
/// dotenv file at `env_path`. A dotenv value that is itself an `op://` path is followed into
/// 1Password, the convention other repos use in `.env.example`. Returns the secret and every
/// step taken, for recording.
pub fn resolve(reference: &str, env_path: &Path) -> Result<(Secret, Vec<Resolution>)> {
    let op = OnePassword;
    if is_op(reference) {
        let secret = op.resolve(reference)?;
        let step = Resolution {
            source: op.name(),
            reference: op.describe(reference),
        };
        return Ok((secret, vec![step]));
    }
    let env = EnvFile {
        path: env_path.to_path_buf(),
    };
    let value = env.resolve(reference)?;
    let mut steps = vec![Resolution {
        source: env.name(),
        reference: env.describe(reference),
    }];
    if is_op(value.expose()) {
        let op_ref = value.expose().to_string();
        let secret = op.resolve(&op_ref)?;
        steps.push(Resolution {
            source: op.name(),
            reference: op.describe(&op_ref),
        });
        return Ok((secret, steps));
    }
    Ok((value, steps))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dotenv_parsing() {
        let text = "# comment\nexport A=1\nB=\"two\"\nC='three'\nDEEPSEEK_API_KEY=sk-abc\n";
        assert_eq!(parse_env(text, "A").as_deref(), Some("1"));
        assert_eq!(parse_env(text, "B").as_deref(), Some("two"));
        assert_eq!(parse_env(text, "C").as_deref(), Some("three"));
        assert_eq!(
            parse_env(text, "DEEPSEEK_API_KEY").as_deref(),
            Some("sk-abc")
        );
        assert_eq!(parse_env(text, "MISSING"), None);
    }

    #[test]
    fn secret_never_prints() {
        let s = Secret::new("sk-very-secret");
        assert_eq!(format!("{s} {s:?}"), "[secret] [secret]");
    }

    #[test]
    fn resolve_from_env_file_records_the_step_not_the_value() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".env");
        std::fs::write(&path, "DEEPSEEK_API_KEY=sk-test-123\n").unwrap();
        let (secret, steps) = resolve("DEEPSEEK_API_KEY", &path).unwrap();
        assert_eq!(secret.expose(), "sk-test-123");
        assert_eq!(steps.len(), 1);
        assert_eq!(
            (steps[0].source, steps[0].reference.as_str()),
            ("env-file", ".env:DEEPSEEK_API_KEY")
        );
        assert!(!format!("{steps:?}").contains("sk-test"));
    }
}
