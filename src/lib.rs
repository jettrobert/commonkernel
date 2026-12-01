//! commonkernel: records what agent processes do and shows it in a terminal UI.
//!
//! - `event`: every kind of thing that can be recorded, as one enum.
//! - `log`:   the append-only SQLite event log, and the `LogReader` trait views read through.
//! - `wire`:  parsing recorded bytes (HTTP bodies, SSE frames, token usage).
//! - `pricing`: model prices; the only source of dollar amounts.
//! - `model`: everything the Swarm screens show, derived from a run's events.
//! - `cockpit`: a run as it happens: agents and sub-swarms, contributions, spend, progress.
//! - `control`: stopping agents or a whole run (the kill switch), recorded.
//! - `catalog`: projects › swarms (saved recipes) › runs, and the numbers that compare them.
//! - `credentials`: where API keys come from (`.env`, 1Password), behind one trait.
//! - `recorder`: thread-safe appends during a run; scrubs secrets before writing.
//! - `proxy`: the HTTP→HTTPS proxy every model call goes through; records and enforces.
//! - `surface`: shared state agents of one run read and write (five generic operations).
//! - `spawn`: per-agent accounts, and agents starting agents (`/spawn`), recorded.
//! - `strace`: parsing strace output lines into events.
//! - `formats`: published prompt formats (DeepSeek V4.1), to rebuild what a model read and wrote.
//! - `friction`: where an uncoordinated swarm lost time or money, from the recording.
//! - `fetch`: a plain HTTPS GET, behind the proxy's fetch gateway.
//! - `home`: `~/.commonkernel/` (the one log, saved swarms) and the built-in workloads/agent.
//! - `program`: running a workload's own programs (prepare, evaluate) with the fetch gateway.
//! - `package`: installable packages (workloads, swarm templates, needed keys by role).
//! - `evaluate`: running workloads' evaluators on finished runs, and recording reviews.
//! - `knowledge`: a project's documents given to agents at start, and proposals to change them.
//! - `launcher`: starting agents in containers under strace (behind a trait).
//! - `run`:   `commonkernel run`: wires credentials, proxy and launcher together.
//! - `seed`:  synthetic runs for building views before real recordings exist.
//! - `workload`: tasks for swarm runs, how they're split between agents, and checking them.
//! - `tui`:   the Ratatui interface.

pub mod catalog;
pub mod cockpit;
pub mod control;
pub mod cortex;
pub mod credentials;
pub mod evaluate;
pub mod event;
pub mod fetch;
pub mod formats;
pub mod friction;
pub mod home;
pub mod input;
pub mod knowledge;
pub mod launcher;
pub mod log;
pub mod message;
pub mod model;
pub mod package;
pub mod pricing;
pub mod program;
pub mod proxy;
pub mod recorder;
pub mod report;
pub mod run;
pub mod runtime_spec;
pub mod seed;
pub mod service;
pub mod spawn;
pub mod strace;
pub mod surface;
pub mod tui;
pub mod web;
pub mod wire;
pub mod workload;
