//! Workloads for swarm runs (`workloads/<name>/workload.json`): independent items of work,
//! the file each item is produced in, what checks it, and how the work is split between
//! agents. Every agent gets a private copy; nothing is shared while they work.
//!
//! A workload's items are either listed in its file (`stubs-py`) or made when the run starts by
//! its `prepare` program (e.g. fetching open Polymarket markets through the kernel's fetch
//! gateway). Three program slots, all optional and all the workload's own code, never the
//! kernel's: `prepare` (before agents start), `check` (once, when they finish) and `evaluate`
//! (after the run, as often as it asks). See `program`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// One item and its files: (item, [(relative path, content)]).
pub type ItemFiles = (String, Vec<(String, Vec<u8>)>);

/// How the work reaches each agent. Which one M3 keeps is decided from recorded runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Split {
    /// Every agent gets every item, in the manifest's order.
    All,
    /// The launcher deals items out: agent i gets items i, i+N, i+2N, …
    Partition,
    /// Every agent gets every item, in its own shuffled order (seeded, recorded).
    Shuffle,
}

impl Split {
    pub fn parse(s: &str) -> Result<Split> {
        Ok(match s {
            "all" => Split::All,
            "partition" => Split::Partition,
            "shuffle" => Split::Shuffle,
            other => bail!("--split must be all, partition or shuffle, not {other:?}"),
        })
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Split::All => "all",
            Split::Partition => "partition",
            Split::Shuffle => "shuffle",
        }
    }
}

/// How a result an evaluator reports is combined and read: across an agent's items and a run's
/// agents (`aggregate`), and which way is better. Results without one are shown, not tabled.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct ResultSpec {
    /// `mean` or `sum`.
    pub aggregate: String,
    /// `higher` or `lower`.
    #[serde(default)]
    pub better: Option<String>,
    /// Show as a column in the Swarms and Runs tables (the first few such results).
    #[serde(default)]
    pub column: bool,
    /// Column heading (default: the result's name).
    #[serde(default)]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Workload {
    pub name: String,
    pub description: String,
    /// Empty when `prepare` makes them at launch.
    #[serde(default)]
    pub items: Vec<String>,
    /// Program run before the agents start, with the fetch gateway: writes each item's
    /// `item_inputs` files under /out and reports the items (see `program`).
    #[serde(default)]
    pub prepare: Option<Vec<String>>,
    /// Program run after the run, as often as it asks, with the run's inputs and outputs and
    /// the fetch gateway; reports results (see `program`).
    #[serde(default)]
    pub evaluate: Option<Vec<String>>,
    /// How results by name are combined and shown, in the order the file lists them.
    #[serde(default, deserialize_with = "ordered_results")]
    pub results: Vec<(String, ResultSpec)>,
    /// Free-form settings the workload's own programs read (e.g. which markets to pick).
    #[serde(default)]
    pub settings: serde_json::Value,
    /// The file an item is produced in, e.g. `stubs/{item}.py`. Copied to the agent too if the
    /// workload has a starting version of it.
    pub item_file: String,
    /// The item's tests, e.g. `tests/test_{item}.py`, if it has its own.
    #[serde(default)]
    pub item_test: Option<String>,
    /// Other per-item files the agent is given to read, e.g. `markets/{item}.json`.
    #[serde(default)]
    pub item_inputs: Vec<String>,
    pub shared_files: Vec<String>,
    /// Capabilities the agents need, e.g. `search` (the run refuses to start without them).
    #[serde(default)]
    pub needs: Vec<String>,
    /// Task text; `{items}` is replaced by the agent's items, comma-separated.
    pub task: String,
    /// The check command, run in each agent's copy when it ends (empty: no check; e.g. when the
    /// output goes to a surface rather than files).
    #[serde(default)]
    pub check: Vec<String>,
    #[serde(skip)]
    pub dir: PathBuf,
    /// Its full name, as runs record it: `package/workload` (or the bare name for your own).
    #[serde(skip)]
    pub qualified: String,
}

/// `results` is a JSON object; keep its order (it's the order columns are shown in).
fn ordered_results<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Vec<(String, ResultSpec)>, D::Error> {
    let m = serde_json::Map::<String, serde_json::Value>::deserialize(d)?;
    m.into_iter()
        .map(|(k, v)| {
            serde_json::from_value(v)
                .map(|spec| (k, spec))
                .map_err(serde::de::Error::custom)
        })
        .collect()
}

impl Workload {
    /// Load workload `name` from the installed packages or your own (see
    /// `package::workload_dir`).
    pub fn load(name: &str) -> Result<Workload> {
        let (dir, qualified) = crate::package::workload_dir(name)?;
        let mut w = Workload::load_dir(&dir)?;
        w.qualified = qualified;
        Ok(w)
    }

    /// Load the workload in `dir`.
    pub fn load_dir(dir: &Path) -> Result<Workload> {
        let dir = dir.to_path_buf();
        let path = dir.join("workload.json");
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let mut w: Workload =
            serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        w.qualified = w.name.clone();
        w.dir = dir;
        Ok(w)
    }

    /// The package this workload came from (`<package>/workloads/<name>/`), if any.
    pub fn package_dir(&self) -> Option<PathBuf> {
        let p = self.dir.parent()?.parent()?;
        p.join("package.json").exists().then(|| p.to_path_buf())
    }

    pub fn item_file(&self, item: &str) -> String {
        self.item_file.replace("{item}", item)
    }

    /// Every file an agent gets for this item, except `item_file` (copied only if it exists).
    fn item_given(&self, item: &str) -> Vec<String> {
        self.item_test
            .iter()
            .chain(&self.item_inputs)
            .map(|f| f.replace("{item}", item))
            .collect()
    }

    /// Take the items from a run's snapshot: write each item's files into `dir`, copy the
    /// shared files next to them, and use `dir` as the source of every agent's copy.
    pub fn fill_from_snapshot(&mut self, files: &[ItemFiles], dir: &Path) -> Result<()> {
        for rel in &self.shared_files {
            let to = dir.join(rel);
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(self.dir.join(rel), &to).with_context(|| format!("copying {rel}"))?;
        }
        self.items.clear();
        for (item, item_files) in files {
            for (rel, content) in item_files {
                let to = dir.join(rel);
                if let Some(parent) = to.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&to, content)?;
            }
            self.items.push(item.clone());
        }
        self.dir = dir.to_path_buf();
        Ok(())
    }

    /// The items agent `i` of `n` gets, in the order it is asked to do them.
    pub fn assign(&self, split: Split, n: usize, i: usize, seed: u64) -> Vec<String> {
        match split {
            Split::All => self.items.clone(),
            Split::Partition => self
                .items
                .iter()
                .skip(i)
                .step_by(n.max(1))
                .cloned()
                .collect(),
            Split::Shuffle => {
                // Fisher–Yates with a small LCG, seeded per agent, so a run can be reproduced.
                let mut items = self.items.clone();
                let mut state = seed ^ (i as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
                for k in (1..items.len()).rev() {
                    state = state
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    items.swap(k, (state >> 33) as usize % (k + 1));
                }
                items
            }
        }
    }

    pub fn task_text(&self, items: &[String]) -> String {
        self.task.replace("{items}", &items.join(", "))
    }

    /// Fill `dest` with this agent's private copy: the shared files plus, for each assigned
    /// item, its starting file (if the workload has one) and everything else it is given.
    pub fn prepare(&self, items: &[String], dest: &Path) -> Result<()> {
        let starting = items
            .iter()
            .map(|i| self.item_file(i))
            .filter(|rel| self.dir.join(rel).exists());
        let files = self
            .shared_files
            .iter()
            .cloned()
            .chain(starting)
            .chain(items.iter().flat_map(|i| self.item_given(i)));
        for rel in files {
            let to = dest.join(&rel);
            if let Some(parent) = to.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(self.dir.join(&rel), &to).with_context(|| format!("copying {rel}"))?;
        }
        Ok(())
    }
}

/// One item's result in one copy: how many of its tests passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ItemResult {
    pub passed: u32,
    pub total: u32,
}

impl ItemResult {
    /// An item counts as done only if all its tests pass.
    pub fn done(&self) -> bool {
        self.total > 0 && self.passed == self.total
    }
}

/// Per-item results from `unittest -v` output: lines like
/// `test_0 (tests.test_slugify.TestSlugify.test_0) ... ok`. The item is the test module's
/// name after `test_`. (Other workloads' checks print the same line format, so one parser
/// reads them all.)
pub fn parse_unittest(output: &str) -> BTreeMap<String, ItemResult> {
    let mut out: BTreeMap<String, ItemResult> = BTreeMap::new();
    for line in output.lines() {
        let Some((head, verdict)) = line.rsplit_once(" ... ") else {
            continue;
        };
        let Some(module) = head.split('(').nth(1).and_then(|r| r.split('.').nth(1)) else {
            continue;
        };
        let Some(item) = module.strip_prefix("test_") else {
            continue;
        };
        let r = out.entry(item.to_string()).or_default();
        r.total += 1;
        if verdict.trim() == "ok" {
            r.passed += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stubs_py_loads_and_splits() {
        let w = Workload::load_dir(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("packages/examples/workloads/stubs-py"),
        )
        .unwrap();
        assert_eq!(w.items.len(), 20);
        let all = w.assign(Split::All, 3, 1, 7);
        assert_eq!(all, w.items);
        let parts: Vec<Vec<String>> = (0..3)
            .map(|i| w.assign(Split::Partition, 3, i, 7))
            .collect();
        assert_eq!(
            parts.iter().map(Vec::len).sum::<usize>(),
            20,
            "every item dealt exactly once"
        );
        assert_eq!(parts[1][0], w.items[1]);
        let s0 = w.assign(Split::Shuffle, 3, 0, 7);
        let s1 = w.assign(Split::Shuffle, 3, 1, 7);
        assert_ne!(s0, s1, "each agent its own order");
        assert_eq!(
            s0,
            w.assign(Split::Shuffle, 3, 0, 7),
            "reproducible from the seed"
        );
        let mut sorted = s0.clone();
        sorted.sort();
        assert_eq!(sorted, w.items);
    }

    #[test]
    fn unittest_output_by_item() {
        let out = "test_0 (tests.test_slugify.TestSlugify.test_0) ... ok\n\
                   test_1 (tests.test_slugify.TestSlugify.test_1) ... FAIL\n\
                   test_0 (tests.test_median.TestMedian.test_0) ... ok\n\
                   test_0 (tests.test_chunk.TestChunk.test_0) ... ERROR\n";
        let r = parse_unittest(out);
        assert_eq!(
            r["slugify"],
            ItemResult {
                passed: 1,
                total: 2
            }
        );
        assert!(r["median"].done());
        assert!(!r["chunk"].done());
    }
}
