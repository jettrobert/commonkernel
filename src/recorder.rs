//! The single door into the log during a run.
//!
//! The launcher, the strace reader and every proxy connection run on different threads; they
//! all append through one `Recorder`. It stamps times, and scrubs every known secret out of
//! both the payload and the raw bytes before anything reaches the database. Components also
//! redact the headers they know carry keys; this is the second line of defence.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;

use crate::credentials::Secret;
use crate::event::Event;
use crate::log::{NewRecord, SqliteLog};

pub const REDACTED: &str = "[redacted]";

/// How far apart two clocks (container VM vs. this Mac) may be and still count as the same
/// moment when linking events across them.
const CLOCK_SKEW_NS: i64 = 50_000_000;

/// A recorded `connect`: (event id, wall time).
type PendingConnect = (i64, i64);

pub struct Recorder {
    log: Mutex<SqliteLog>,
    pub run_id: String,
    /// Wall clock at run start. `ts_ns` is measured from here.
    pub start_wall_ns: i64,
    secrets: Mutex<Vec<String>>,
    /// Wall time of the last record by an agent or the proxy (not the launcher or the
    /// person): what "nothing is happening" is measured from (`run --idle`).
    last_activity_ns: std::sync::atomic::AtomicI64,
    /// `connect` events per (actor, port) not yet linked to a request: (event id, wall time).
    /// The proxy claims one to link a request it receives to the agent's syscall that opened
    /// the connection.
    connects: Mutex<HashMap<(String, u16), Vec<PendingConnect>>>,
    /// Per agent, the event that completed its latest model reply (`message_delta`), so a
    /// tool call the agent reports next can point at the reply that asked for it.
    last_reply: Mutex<HashMap<String, i64>>,
}

pub fn now_wall_ns() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as i64)
}

/// Anything events are recorded through: the recorder itself, or one of its batches.
pub trait Records {
    fn record_at(
        &self,
        wall_ns: i64,
        actor: &str,
        event: Event,
        raw: &[u8],
        caused_by: Option<i64>,
    ) -> Result<i64>;
}

impl Records for Recorder {
    fn record_at(
        &self,
        wall_ns: i64,
        actor: &str,
        event: Event,
        raw: &[u8],
        caused_by: Option<i64>,
    ) -> Result<i64> {
        Recorder::record_at(self, wall_ns, actor, event, raw, caused_by)
    }
}

/// One transaction's worth of records (see `Recorder::batch`).
pub struct Batch<'a> {
    rec: &'a Recorder,
    log: &'a SqliteLog,
}

impl Records for Batch<'_> {
    fn record_at(
        &self,
        wall_ns: i64,
        actor: &str,
        event: Event,
        raw: &[u8],
        caused_by: Option<i64>,
    ) -> Result<i64> {
        self.rec
            .append_with(self.log, wall_ns, actor, event, raw, caused_by)
    }
}

impl Recorder {
    pub fn new(log: SqliteLog, run_id: impl Into<String>) -> Self {
        Recorder {
            log: Mutex::new(log),
            run_id: run_id.into(),
            start_wall_ns: now_wall_ns(),
            last_activity_ns: std::sync::atomic::AtomicI64::new(0),
            secrets: Mutex::new(vec![]),
            connects: Mutex::new(HashMap::new()),
            last_reply: Mutex::new(HashMap::new()),
        }
    }

    /// Append to a run recorded earlier (e.g. scoring it once its markets resolve). Times stay
    /// measured from that run's start.
    pub fn resume(log: SqliteLog, run_id: impl Into<String>, start_wall_ns: i64) -> Self {
        let mut r = Recorder::new(log, run_id);
        r.start_wall_ns = start_wall_ns;
        r
    }

    /// From now on, this value is replaced by `[redacted]` wherever it appears.
    pub fn add_secret(&self, s: &Secret) {
        // Very short values would redact innocent text; real keys are long.
        if s.expose().len() >= 8 {
            self.secrets.lock().unwrap().push(s.expose().to_string());
        }
    }

    /// Record an event that happened now.
    pub fn record(
        &self,
        actor: &str,
        event: Event,
        raw: &[u8],
        caused_by: Option<i64>,
    ) -> Result<i64> {
        self.record_at(now_wall_ns(), actor, event, raw, caused_by)
    }

    /// Record an event with its own wall-clock time (e.g. strace's timestamp for a syscall).
    ///
    /// Times from different sources (this Mac, the container's VM) are compared directly.
    /// OrbStack keeps the VM clock in sync with the host, so the error is small, but events
    /// from different sources less than a millisecond apart may appear in either order.
    pub fn record_at(
        &self,
        wall_ns: i64,
        actor: &str,
        event: Event,
        raw: &[u8],
        caused_by: Option<i64>,
    ) -> Result<i64> {
        self.append_with(
            &self.log.lock().unwrap(),
            wall_ns,
            actor,
            event,
            raw,
            caused_by,
        )
    }

    /// Record many events in one transaction: one commit instead of one per event. The
    /// strace tailer records thousands of lines a second; committed one by one, each rewrote
    /// the same index pages, and on 2026-10-27 three agents' traces (3.5 GB) grew the log's
    /// WAL to 147 GiB after the agents had exited, with every reader crawling and the run
    /// unable to end. Other threads wait for the batch, so keep batches short.
    pub fn batch<T>(&self, f: impl FnOnce(&Batch<'_>) -> Result<T>) -> Result<T> {
        let log = self.log.lock().unwrap();
        log.batch(|| {
            f(&Batch {
                rec: self,
                log: &log,
            })
        })
    }

    /// The body of `record_at`, with the log already locked (or inside a batch).
    fn append_with(
        &self,
        log: &SqliteLog,
        wall_ns: i64,
        actor: &str,
        event: Event,
        raw: &[u8],
        caused_by: Option<i64>,
    ) -> Result<i64> {
        let (event, raw) = self.scrub(event, raw);
        let connect_port = match &event {
            Event::Connect { port, .. } => Some(*port),
            _ => None,
        };
        let id = log.append(NewRecord {
            ts_ns: wall_ns.saturating_sub(self.start_wall_ns).max(0) as u64,
            wall_ns,
            run_id: &self.run_id,
            actor,
            event,
            raw: &raw,
            caused_by,
        })?;
        if actor != "launcher" && actor != "you" {
            self.last_activity_ns
                .fetch_max(wall_ns, std::sync::atomic::Ordering::SeqCst);
        }
        if let Some(port) = connect_port {
            self.connects
                .lock()
                .unwrap()
                .entry((actor.to_string(), port))
                .or_default()
                .push((id, wall_ns));
        }
        Ok(id)
    }

    pub fn note_reply(&self, agent: &str, event: i64) {
        self.last_reply
            .lock()
            .unwrap()
            .insert(agent.to_string(), event);
    }

    pub fn last_reply(&self, agent: &str) -> Option<i64> {
        self.last_reply.lock().unwrap().get(agent).copied()
    }

    /// The agent's most recent unclaimed `connect` to `port` made at most 2 s before
    /// `before_wall_ns`, claimed so the next request can't reuse it.
    ///
    /// The connect's time comes from the container's clock and the request's from this Mac's.
    /// They differ slightly (observed: the OrbStack VM ~0.6 ms ahead), so a connect stamped up
    /// to `CLOCK_SKEW_NS` *after* the request still counts. Both times are recorded as
    /// measured; in a trace the request can therefore appear just before its own connect.
    ///
    /// Syscalls reach us through strace's output file, a little after they happen, so the
    /// proxy can receive a request before the `connect` that carried it has been read. This
    /// waits up to `wait` for it to show up. Without a match the request is recorded with no
    /// cause rather than a guessed one.
    pub fn claim_connect(
        &self,
        actor: &str,
        port: u16,
        before_wall_ns: i64,
        wait: Duration,
    ) -> Option<i64> {
        let start = Instant::now();
        loop {
            {
                let mut map = self.connects.lock().unwrap();
                if let Some(list) = map.get_mut(&(actor.to_string(), port))
                    && let Some(pos) = list.iter().rposition(|&(_, t)| {
                        t <= before_wall_ns + CLOCK_SKEW_NS && before_wall_ns - t < 2_000_000_000
                    })
                {
                    // Older unclaimed connects (e.g. a failed first attempt) are dropped too.
                    let (id, _) = list[pos];
                    list.drain(..=pos);
                    return Some(id);
                }
            }
            if start.elapsed() >= wait {
                return None;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Run `f` with the log, e.g. to read earlier runs.
    /// When an agent or the proxy last recorded anything (the run's start before that).
    pub fn last_activity_ns(&self) -> i64 {
        self.last_activity_ns
            .load(std::sync::atomic::Ordering::SeqCst)
            .max(self.start_wall_ns)
    }

    pub fn with_log<T>(&self, f: impl FnOnce(&SqliteLog) -> T) -> T {
        f(&self.log.lock().unwrap())
    }

    /// Fold the WAL back into the file (see `SqliteLog::checkpoint`); a busy log is retried
    /// at the next call, so a failure is not an error here.
    pub fn checkpoint(&self, truncate: bool) {
        if let Err(e) = self.log.lock().unwrap().checkpoint(truncate) {
            eprintln!("checkpoint: {e:#}");
        }
    }

    fn scrub(&self, event: Event, raw: &[u8]) -> (Event, Vec<u8>) {
        let secrets = self.secrets.lock().unwrap();
        if secrets.is_empty() {
            return (event, raw.to_vec());
        }
        let mut raw = raw.to_vec();
        let (kind, mut payload) = event.to_columns();
        let mut touched = false;
        for s in secrets.iter() {
            raw = replace_bytes(&raw, s.as_bytes(), REDACTED.as_bytes());
            if payload.contains(s.as_str()) {
                payload = payload.replace(s.as_str(), REDACTED);
                touched = true;
            }
        }
        let event = if touched {
            Event::from_columns(&kind, &payload)
        } else {
            event
        };
        (event, raw)
    }
}

/// Every occurrence of `needle` in `hay` replaced by `with`.
pub fn replace_bytes(hay: &[u8], needle: &[u8], with: &[u8]) -> Vec<u8> {
    if needle.is_empty() {
        return hay.to_vec();
    }
    let mut out = Vec::with_capacity(hay.len());
    let mut i = 0;
    while i < hay.len() {
        if hay[i..].starts_with(needle) {
            out.extend_from_slice(with);
            i += needle.len();
        } else {
            out.push(hay[i]);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::log::LogReader;

    #[test]
    fn a_batch_lands_whole_or_not_at_all_and_still_scrubs() {
        let rec = Recorder::new(SqliteLog::in_memory().unwrap(), "r");
        rec.add_secret(&Secret::new("sk-live-0123456789"));
        let exec = |pid| Event::Exec {
            pid,
            argv: vec!["sh".into()],
            ppid: None,
        };
        let ids = rec
            .batch(|b| {
                let a = b.record_at(1, "a01", exec(1), b"one sk-live-0123456789", None)?;
                let c = b.record_at(2, "a01", exec(2), b"two", Some(a))?;
                Ok((a, c))
            })
            .unwrap();
        assert_eq!(ids.1, ids.0 + 1);
        let failed: Result<()> = rec.batch(|b| {
            b.record_at(3, "a01", exec(3), b"three", None)?;
            anyhow::bail!("a bad line")
        });
        assert!(failed.is_err());
        let events = rec.with_log(|l| l.events("r").unwrap());
        assert_eq!(events.len(), 2, "the failed batch rolled back");
        assert_eq!(events[0].raw, b"one [redacted]");
        assert_eq!(events[1].caused_by, Some(ids.0));
        // The recorder works as before after a batch.
        rec.record("a01", exec(4), b"four", None).unwrap();
        assert_eq!(rec.with_log(|l| l.events("r").unwrap()).len(), 3);
    }

    #[test]
    fn secrets_never_reach_the_log() {
        let rec = Recorder::new(SqliteLog::in_memory().unwrap(), "r");
        rec.add_secret(&Secret::new("sk-live-0123456789"));
        let argv = vec![
            "curl".into(),
            "-H".into(),
            "x-api-key: sk-live-0123456789".into(), // gitleaks:allow -- synthetic redaction fixture
        ];
        rec.record(
            "curl",
            Event::Exec {
                pid: 7,
                argv,
                ppid: None,
            },
            b"execve(... sk-live-0123456789 ...)",
            None,
        )
        .unwrap();
        let events = rec.with_log(|l| l.events("r").unwrap());
        let (_, payload) = events[0].event.to_columns();
        assert!(!payload.contains("sk-live") && payload.contains(REDACTED));
        assert_eq!(events[0].raw, b"execve(... [redacted] ...)");
    }
}
