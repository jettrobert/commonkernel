//! Packages: everything one kind of swarm needs, in one folder that can be installed on any
//! machine (and shared or sold as that folder). The kernel ships none; it only installs them
//! and runs what they contain.
//!
//! ```text
//! <package>/
//!   package.json        name, version, description, what it needs (keys by role, capabilities)
//!   workloads/<name>/   a workload: workload.json, its files, its own programs
//!                       (prepare, check, evaluate)
//!   swarms/<name>.json  swarm templates: `run` options, keys referred to by role (`@search`)
//!   README.md
//! ```
//!
//! Installed packages live in `~/.commonkernel/packages/<name>/`. Keys are never in a package:
//! each machine binds a role to its own key reference (`commonkernel keys set`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::home;

#[derive(Debug, Clone, Deserialize)]
pub struct Package {
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub needs: Needs,
    /// Reports it ships (see `crate::report`): programs over the kernel's facts.
    #[serde(default)]
    pub reports: BTreeMap<String, ReportSpec>,
    #[serde(skip)]
    pub dir: PathBuf,
}

/// A report a package ships: a program (a path inside the package) run over a project's
/// facts, and the project surfaces it wants handed over.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ReportSpec {
    pub program: String,
    #[serde(default)]
    pub surfaces: Vec<String>,
    #[serde(default)]
    pub title: String,
    /// Opened by `d` / `commonkernel report` when no name is given.
    #[serde(default)]
    pub default: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Needs {
    /// Key roles its swarms use, with what each is for (e.g. "search": "a Tavily API key").
    #[serde(default)]
    pub keys: BTreeMap<String, String>,
    /// Service roles its swarms use (`@crm` in `--tools`), with what each is for.
    #[serde(default)]
    pub tools: BTreeMap<String, String>,
}

/// A swarm design a package offers: the `run` options it runs with.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Template {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub run_args: Vec<String>,
}

pub fn packages_dir() -> PathBuf {
    home::dir().join("packages")
}

impl Package {
    pub fn load(dir: &Path) -> Result<Package> {
        let path = dir.join("package.json");
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let mut p: Package =
            serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        p.dir = dir.to_path_buf();
        Ok(p)
    }

    /// Workload names it contains.
    pub fn workloads(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.dir.join("workloads"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().join("workload.json").exists())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    /// Its swarm templates, by file name (without `.json`).
    pub fn templates(&self) -> Result<Vec<(String, Template)>> {
        let mut out = vec![];
        for e in std::fs::read_dir(self.dir.join("swarms"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let path = e.path();
            if path.extension().is_some_and(|x| x == "json") {
                let t: Template = serde_json::from_str(&std::fs::read_to_string(&path)?)
                    .with_context(|| format!("parsing {}", path.display()))?;
                let id = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                out.push((id, t));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }
}

pub fn installed() -> Result<Vec<Package>> {
    let mut out = vec![];
    for e in std::fs::read_dir(packages_dir())
        .into_iter()
        .flatten()
        .flatten()
    {
        if e.path().join("package.json").exists() {
            out.push(Package::load(&e.path())?);
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

pub fn find(name: &str) -> Result<Package> {
    installed()?
        .into_iter()
        .find(|p| p.name == name)
        .with_context(|| {
            format!("no installed package named {name:?} (commonkernel install <folder>)")
        })
}

/// A workload by name: `package/workload`, or a bare name found in your own
/// `~/.commonkernel/workloads/` or in exactly one installed package. Returns its folder and its
/// full name (`package/workload`, or the bare name for your own).
pub fn workload_dir(name: &str) -> Result<(PathBuf, String)> {
    if let Some((pkg, w)) = name.split_once('/') {
        let dir = find(pkg)?.dir.join("workloads").join(w);
        anyhow::ensure!(
            dir.join("workload.json").exists(),
            "package {pkg} has no workload {w}"
        );
        return Ok((dir, name.to_string()));
    }
    let own = home::dir().join("workloads").join(name);
    if own.join("workload.json").exists() {
        return Ok((own, name.to_string()));
    }
    let found: Vec<Package> = installed()?
        .into_iter()
        .filter(|p| p.workloads().iter().any(|w| w == name))
        .collect();
    match found.as_slice() {
        [p] => Ok((
            p.dir.join("workloads").join(name),
            format!("{}/{name}", p.name),
        )),
        [] => bail!(
            "no workload named {name:?} (installed packages: {})",
            names()?
        ),
        _ => bail!(
            "several packages have a workload {name:?}; name it as <package>/{name} ({})",
            found
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn names() -> Result<String> {
    let all: Vec<String> = installed()?.into_iter().map(|p| p.name).collect();
    Ok(if all.is_empty() {
        "none; commonkernel install <folder>".into()
    } else {
        all.join(", ")
    })
}

/// A swarm template by `package/template` (template = its file name or its name).
pub fn template(id: &str) -> Result<Template> {
    let (pkg, t) = id
        .split_once('/')
        .with_context(|| format!("name a template as <package>/<template>, not {id:?}"))?;
    let p = find(pkg)?;
    p.templates()?
        .into_iter()
        .find(|(file, tpl)| file == t || home::slug(&tpl.name) == home::slug(t))
        .map(|(_, tpl)| tpl)
        .with_context(|| format!("package {pkg} has no swarm template {t:?}"))
}

/// Install a package from a folder or a git URL into `~/.commonkernel/packages/<name>/`,
/// replacing an installed version of it.
pub fn install(source: &str) -> Result<Package> {
    let fetched;
    let from: &Path = if source.starts_with("https://") || source.starts_with("git@") {
        let dest =
            std::env::temp_dir().join(format!("commonkernel-install-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dest);
        let ok = std::process::Command::new("git")
            .args(["clone", "--depth", "1", source])
            .arg(&dest)
            .status()
            .context("running git")?
            .success();
        anyhow::ensure!(ok, "git clone {source} failed");
        fetched = dest;
        &fetched
    } else {
        Path::new(source)
    };
    let p = Package::load(from)?;
    anyhow::ensure!(
        !p.name.is_empty() && home::slug(&p.name) == p.name,
        "package name {:?} must be lowercase letters, digits and dashes",
        p.name
    );
    let dest = packages_dir().join(&p.name);
    let _ = std::fs::remove_dir_all(&dest);
    copy_dir(from, &dest)?;
    Package::load(&dest)
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let name = e.file_name();
        // Version control and Python caches aren't part of the package.
        if name == ".git" || name == "__pycache__" {
            continue;
        }
        let (src, dst) = (e.path(), to.join(&name));
        if e.file_type()?.is_dir() {
            copy_dir(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}
