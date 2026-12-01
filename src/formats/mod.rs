//! Published prompt formats: how a provider turns a request into the text its model reads, and
//! what the model writes back. Used to rebuild, from a recording, exactly what a model saw and
//! produced, and to count it with the provider's tokenizer. The result is a reconstruction (it
//! is never observed on the wire), so views label it as one and show the token-count check.

pub mod deepseek_v41;

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};

/// A published format and the files it needs.
pub struct Format {
    /// e.g. `DeepSeek-V4.1-Flash-1017`.
    pub name: &'static str,
    pub revision: &'static str,
    /// Where the tokenizer is published, pinned to `revision`.
    pub tokenizer_url: &'static str,
    pub tokenizer_sha256: &'static str,
    /// Why a recorded model name maps to this format.
    pub why: &'static str,
}

const DEEPSEEK_V41: Format = Format {
    name: deepseek_v41::NAME,
    revision: deepseek_v41::REVISION,
    tokenizer_url: "https://huggingface.co/deepseek-ai/DeepSeek-V4.1-Flash-1017/resolve/1bae0e1088993b9b82de08f59de5be5a34e42170/tokenizer.json",
    tokenizer_sha256: "c90dfa01249db1be4245780a052ede752e1361c612ac6d08e2bdada7d599476b", // gitleaks:allow -- public tokenizer checksum
    why: "DeepSeek's docs (2026-10-23): deepseek-v4-flash is a legacy name served by DeepSeek-V4.1-Flash-1017",
};

/// The format a recorded model name is served with, if one is published and ported.
pub fn for_model(model: &str) -> Option<&'static Format> {
    match model {
        "deepseek-v4-flash" | "deepseek-flash" => Some(&DEEPSEEK_V41),
        _ => None,
    }
}

/// Every format, for `commonkernel formats fetch`.
pub const ALL: &[&Format] = &[&DEEPSEEK_V41];

/// Where a format's tokenizer is kept: `$XDG_CACHE_HOME` or `~/.cache`, under
/// `commonkernel/formats/<name>/`.
pub fn tokenizer_path(f: &Format) -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("commonkernel/formats")
        .join(f.name)
        .join("tokenizer.json")
}

/// Load the tokenizer, if it has been fetched.
pub fn tokenizer(f: &Format) -> Option<tokenizers::Tokenizer> {
    tokenizers::Tokenizer::from_file(tokenizer_path(f)).ok()
}

/// The tokenizer, loaded once per process (it's a 6 MB file). Only one format exists so far;
/// a second would need a map keyed by name.
pub fn tokenizer_cached(f: &Format) -> Option<&'static tokenizers::Tokenizer> {
    static TOK: std::sync::OnceLock<Option<tokenizers::Tokenizer>> = std::sync::OnceLock::new();
    TOK.get_or_init(|| tokenizer(f)).as_ref()
}

/// Token count of `text` as the model sees it (special tokens written in the text count as
/// themselves; none are added).
pub fn count(tok: &tokenizers::Tokenizer, text: &str) -> usize {
    tok.encode(text, false).map_or(0, |e| e.len())
}

/// Download each format's tokenizer (via `curl`) and keep it only if its SHA-256 matches the
/// pinned one.
pub fn fetch() -> Result<()> {
    for f in ALL {
        let path = tokenizer_path(f);
        if path.exists() && sha256(&std::fs::read(&path)?) == f.tokenizer_sha256 {
            println!("{}: already fetched ({})", f.name, path.display());
            continue;
        }
        std::fs::create_dir_all(path.parent().expect("has a parent"))?;
        println!("{}: fetching {}", f.name, f.tokenizer_url);
        let out = std::process::Command::new("curl")
            .args(["-sfL", f.tokenizer_url])
            .output()
            .context("running curl")?;
        if !out.status.success() {
            bail!("curl failed for {}", f.tokenizer_url);
        }
        let got = sha256(&out.stdout);
        if got != f.tokenizer_sha256 {
            bail!(
                "{}: tokenizer sha256 {got} does not match the pinned {}",
                f.name,
                f.tokenizer_sha256
            );
        }
        std::fs::write(&path, &out.stdout)?;
        println!(
            "{}: ok, {} bytes → {}",
            f.name,
            out.stdout.len(),
            path.display()
        );
    }
    Ok(())
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
