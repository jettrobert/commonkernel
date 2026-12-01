//! The event log: the contract between recording and viewing.
//!
//! Recorders append; viewers read. Views only see the `LogReader` trait, so a later log that
//! streams from a server can replace the local SQLite file without touching the TUI.

use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::OptionalExtension;
use rusqlite::{Connection, params};

use crate::event::Event;

/// One row of the log.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub id: i64,
    /// Nanoseconds since the run started (monotonic clock).
    pub ts_ns: u64,
    /// Wall-clock nanoseconds since the Unix epoch, UTC.
    pub wall_ns: i64,
    pub run_id: String,
    /// Who did it: a process/container/agent id, or `proxy`.
    pub actor: String,
    /// The layer as stored. Usually equals `event.layer()`, but for undecodable rows this is
    /// the only trustworthy value.
    pub layer: String,
    pub event: Event,
    /// The exact bytes observed (a syscall line, a request body, an SSE frame).
    pub raw: Vec<u8>,
    /// The event this one follows from, when known.
    pub caused_by: Option<i64>,
}

/// What a recorder hands to `append`. The log assigns `id` and derives `layer`.
pub struct NewRecord<'a> {
    pub ts_ns: u64,
    pub wall_ns: i64,
    pub run_id: &'a str,
    pub actor: &'a str,
    pub event: Event,
    pub raw: &'a [u8],
    pub caused_by: Option<i64>,
}

/// One line per run, for the runs list.
#[derive(Debug, Clone, PartialEq)]
pub struct RunSummary {
    pub run_id: String,
    pub events: u64,
    pub actors: u64,
    /// ts_ns of the last event (runs start at 0).
    pub span_ns: u64,
    /// Wall clock of the first event.
    pub started_wall_ns: i64,
}

/// Read access to a log, wherever it lives.
pub trait LogReader {
    fn runs(&self) -> Result<Vec<RunSummary>>;
    fn events(&self, run_id: &str) -> Result<Vec<Record>>;
    /// Events of these kinds from every run, in the order they were recorded. Lets overviews
    /// (projects, swarms) summarize many runs without loading all of their events.
    fn events_of_kinds(&self, kinds: &[&str]) -> Result<Vec<Record>>;
    /// A run's events without the bulk a live view never shows: strace's `read`, `write`,
    /// `close` and plain `syscall` lines, and every SSE chunk but `message_delta`. On
    /// 2026-10-26 a four-hour run held 1.1 million events (900k of them `read`, 300 MB), and
    /// the cockpit re-reading all of it every second made the screen crawl. A `RunView` built
    /// from this shows agents, turns, cost, tools, surfaces and messages, not the byte-level
    /// trace (open an agent for that: it reads the run in full).
    fn events_lean(&self, run_id: &str) -> Result<Vec<Record>> {
        Ok(self.events(run_id)?.into_iter().filter(is_lean).collect())
    }
    /// The lean events recorded after event `after` (by id): what a live view adds to what
    /// it already holds. On 2026-10-27 a run's lean events reached 250k rows and 170 MB (shell
    /// pipelines open thousands of files; every model request carries the whole
    /// conversation), and re-reading all of it per refresh made the cockpit crawl again.
    fn events_lean_since(&self, run_id: &str, after: i64) -> Result<Vec<Record>> {
        Ok(self
            .events_lean(run_id)?
            .into_iter()
            .filter(|r| r.id > after)
            .collect())
    }
}

/// Whether a live view keeps this event (see `LogReader::events_lean`).
pub fn is_lean(r: &Record) -> bool {
    !matches!(
        r.event.kind().as_str(),
        "read" | "write" | "close" | "syscall"
    ) && !matches!(&r.event, Event::SseChunk { event, .. } if event != "message_delta")
}

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS events (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    ts_ns     INTEGER NOT NULL,
    wall_ns   INTEGER NOT NULL,
    run_id    TEXT    NOT NULL,
    actor     TEXT    NOT NULL,
    layer     TEXT    NOT NULL,
    kind      TEXT    NOT NULL,
    payload   TEXT    NOT NULL,
    raw       BLOB    NOT NULL,
    caused_by INTEGER REFERENCES events(id)
);
CREATE INDEX IF NOT EXISTS events_run ON events(run_id, ts_ns);
CREATE INDEX IF NOT EXISTS events_kind ON events(kind);

-- Append-only is enforced by the database itself, not by convention.
CREATE TRIGGER IF NOT EXISTS events_no_update BEFORE UPDATE ON events
BEGIN SELECT RAISE(ABORT, 'events is append-only'); END;
CREATE TRIGGER IF NOT EXISTS events_no_delete BEFORE DELETE ON events
BEGIN SELECT RAISE(ABORT, 'events is append-only'); END;

-- Per-run numbers the overview needs (events, span, start) and the actors seen, kept by a
-- trigger on every insert: a GROUP BY over the events took 23 s on 7.7 M rows and the
-- projects screen asked for it every two seconds (2026-10-27). Rebuilt once from the events
-- by `init` (meta.summary_built), inside a write transaction so no insert slips past.
CREATE TABLE IF NOT EXISTS run_summary (
    run_id          TEXT PRIMARY KEY,
    events          INTEGER NOT NULL,
    span_ns         INTEGER NOT NULL,
    started_wall_ns INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS run_actors (
    run_id TEXT NOT NULL,
    actor  TEXT NOT NULL,
    PRIMARY KEY (run_id, actor)
);
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TRIGGER IF NOT EXISTS events_summary AFTER INSERT ON events
BEGIN
    INSERT INTO run_summary (run_id, events, span_ns, started_wall_ns)
        VALUES (NEW.run_id, 1, NEW.ts_ns, NEW.wall_ns)
        ON CONFLICT(run_id) DO UPDATE SET
            events = events + 1,
            span_ns = MAX(span_ns, excluded.span_ns),
            started_wall_ns = MIN(started_wall_ns, excluded.started_wall_ns);
    INSERT OR IGNORE INTO run_actors (run_id, actor) VALUES (NEW.run_id, NEW.actor);
END;
";

/// Rebuild the per-run summaries from the events, once per log (older logs have events the
/// trigger never saw). The slow part, a scan up to the newest id at the start, runs outside
/// any transaction so a live run keeps writing (its inserts count themselves through the
/// trigger); a short write transaction then replaces the summaries with the scan's rows plus
/// whatever arrived after that id. Exact, and the lock is held for milliseconds.
fn backfill_summaries(conn: &Connection) -> Result<()> {
    let max_id: i64 =
        conn.query_row("SELECT COALESCE(MAX(id), 0) FROM events", [], |r| r.get(0))?;
    let mut rows: Vec<(String, i64, i64, i64)> = vec![];
    {
        let mut stmt = conn.prepare(
            "SELECT run_id, COUNT(*), MAX(ts_ns), MIN(wall_ns) FROM events WHERE id <= ?1 GROUP BY run_id",
        )?;
        for r in stmt.query_map([max_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })? {
            rows.push(r?);
        }
    }
    let mut actors: Vec<(String, String)> = vec![];
    {
        let mut stmt = conn.prepare("SELECT DISTINCT run_id, actor FROM events WHERE id <= ?1")?;
        for r in stmt.query_map([max_id], |r| Ok((r.get(0)?, r.get(1)?)))? {
            actors.push(r?);
        }
    }
    conn.execute_batch("BEGIN IMMEDIATE; DELETE FROM run_summary; DELETE FROM run_actors;")?;
    for (run, events, span, started) in &rows {
        conn.execute(
            "INSERT INTO run_summary (run_id, events, span_ns, started_wall_ns) VALUES (?1, ?2, ?3, ?4)",
            params![run, events, span, started],
        )?;
    }
    for (run, actor) in &actors {
        conn.execute(
            "INSERT OR IGNORE INTO run_actors (run_id, actor) VALUES (?1, ?2)",
            params![run, actor],
        )?;
    }
    conn.execute(
        "INSERT INTO run_summary (run_id, events, span_ns, started_wall_ns)
             SELECT run_id, COUNT(*), MAX(ts_ns), MIN(wall_ns) FROM events WHERE id > ?1 GROUP BY run_id
         ON CONFLICT(run_id) DO UPDATE SET
             events = events + excluded.events,
             span_ns = MAX(span_ns, excluded.span_ns),
             started_wall_ns = MIN(started_wall_ns, excluded.started_wall_ns)",
        [max_id],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO run_actors (run_id, actor) SELECT DISTINCT run_id, actor FROM events WHERE id > ?1",
        [max_id],
    )?;
    conn.execute_batch(
        "INSERT OR REPLACE INTO meta (key, value) VALUES ('summary_built', '1'); COMMIT;",
    )?;
    Ok(())
}

pub struct SqliteLog {
    conn: Connection,
}

impl SqliteLog {
    /// Open (or create) a log file.
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
        // WAL: several runs can write at once while the TUI reads, without readers blocking
        // writers (the setting stays with the file).
        conn.pragma_update(None, "journal_mode", "WAL")?;
        Self::init(conn)
    }

    /// Fold the WAL back into the database file. A run writes without pause while the cockpit
    /// reads every second, which starves SQLite's automatic checkpoint: on 2026-10-26 the WAL
    /// reached 2.7 GB and every read crawled. `RESTART` waits for current readers (busy
    /// timeout) and lets the WAL start over; `truncate` also shrinks the file (at run end).
    pub fn checkpoint(&self, truncate: bool) -> Result<()> {
        let mode = if truncate { "TRUNCATE" } else { "RESTART" };
        self.conn
            .execute_batch(&format!("PRAGMA wal_checkpoint({mode});"))
            .with_context(|| format!("wal_checkpoint({mode})"))?;
        Ok(())
    }

    /// Open an existing log, failing instead of creating an empty file at a mistyped path.
    pub fn open_existing(path: &Path) -> Result<Self> {
        anyhow::ensure!(path.exists(), "no such log: {}", path.display());
        Self::open(path)
    }

    pub fn in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        // A run writes while the cockpit reads and records (a kill): wait for each other's
        // writes instead of failing.
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        conn.execute_batch(SCHEMA)?;
        let built: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'summary_built'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if built.is_none() {
            backfill_summaries(&conn)?;
        }
        Ok(Self { conn })
    }

    /// The newest `limit` events of these kinds by one actor in a run, newest first (what
    /// another agent sees when it peeks).
    pub fn recent_by(
        &self,
        run_id: &str,
        actor: &str,
        kinds: &[&str],
        limit: usize,
    ) -> Result<Vec<Record>> {
        let marks = vec!["?"; kinds.len()].join(", ");
        let mut stmt = self.conn.prepare(&format!(
            "SELECT id, ts_ns, wall_ns, run_id, actor, layer, kind, payload, raw, caused_by
             FROM events WHERE run_id = ? AND actor = ? AND kind IN ({marks})
             ORDER BY id DESC LIMIT {limit}"
        ))?;
        let params: Vec<&str> = [run_id, actor]
            .into_iter()
            .chain(kinds.iter().copied())
            .collect();
        read_records(&mut stmt, rusqlite::params_from_iter(params))
    }

    /// The command an agent's container was started with (its task is the last word).
    pub fn container_argv(&self, run_id: &str, agent: &str) -> Result<Option<Vec<String>>> {
        let mut stmt = self.conn.prepare(
            "SELECT payload FROM events WHERE run_id = ?1 AND kind = 'container.run'
             AND json_extract(payload, '$.agent') = ?2 ORDER BY id LIMIT 1",
        )?;
        let mut rows = stmt.query(rusqlite::params![run_id, agent])?;
        Ok(match rows.next()? {
            Some(row) => {
                let payload: String = row.get(0)?;
                serde_json::from_str::<serde_json::Value>(&payload)?["argv"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(String::from))
                            .collect()
                    })
            }
            None => None,
        })
    }

    /// Run `f` inside one transaction: all of its appends land, or none do. Also much faster
    /// than committing each row separately.
    pub fn batch<T>(&self, f: impl FnOnce() -> Result<T>) -> Result<T> {
        self.conn.execute_batch("BEGIN")?;
        match f() {
            Ok(v) => {
                self.conn.execute_batch("COMMIT")?;
                Ok(v)
            }
            Err(e) => {
                let _ = self.conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    /// Copy one run from another log into this one, row for row: same times, actors, layers,
    /// kinds, payloads and raw bytes (copied as stored, never re-encoded). Ids are new here, so
    /// each `caused_by` is pointed at the copy of the event it pointed at. Returns the number
    /// of events copied, or 0 if this log already has the run.
    pub fn import_run(&self, from: &SqliteLog, run_id: &str) -> Result<usize> {
        let exists: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM events WHERE run_id = ?1",
            [run_id],
            |r| r.get(0),
        )?;
        if exists > 0 {
            return Ok(0);
        }
        let mut stmt = from.conn.prepare(
            "SELECT id, ts_ns, wall_ns, actor, layer, kind, payload, raw, caused_by
             FROM events WHERE run_id = ?1 ORDER BY id",
        )?;
        type Row = (
            i64,
            i64,
            i64,
            String,
            String,
            String,
            String,
            Vec<u8>,
            Option<i64>,
        );
        let rows: Vec<Row> = stmt
            .query_map([run_id], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        self.batch(|| {
            let mut new_id = std::collections::HashMap::new();
            for (id, ts, wall, actor, layer, kind, payload, raw, caused_by) in &rows {
                self.conn.execute(
                    "INSERT INTO events (ts_ns, wall_ns, run_id, actor, layer, kind, payload, raw, caused_by)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    params![
                        ts,
                        wall,
                        run_id,
                        actor,
                        layer,
                        kind,
                        payload,
                        raw,
                        caused_by.and_then(|c| new_id.get(&c).copied())
                    ],
                )?;
                new_id.insert(*id, self.conn.last_insert_rowid());
            }
            Ok(rows.len())
        })
    }

    /// Append one event and return its id.
    pub fn append(&self, r: NewRecord) -> Result<i64> {
        let (kind, payload) = r.event.to_columns();
        self.conn.execute(
            "INSERT INTO events (ts_ns, wall_ns, run_id, actor, layer, kind, payload, raw, caused_by)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                r.ts_ns as i64,
                r.wall_ns,
                r.run_id,
                r.actor,
                r.event.layer().as_str(),
                kind,
                payload,
                r.raw,
                r.caused_by
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }
}

impl LogReader for SqliteLog {
    /// Newest run first: the one just recorded is the one usually wanted. From the summary
    /// table the insert trigger keeps, not a scan of the events.
    fn runs(&self) -> Result<Vec<RunSummary>> {
        let mut stmt = self.conn.prepare(
            "SELECT s.run_id, s.events,
                    (SELECT COUNT(*) FROM run_actors a WHERE a.run_id = s.run_id),
                    s.span_ns, s.started_wall_ns
             FROM run_summary s ORDER BY s.started_wall_ns DESC, s.run_id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(RunSummary {
                run_id: row.get(0)?,
                events: row.get::<_, i64>(1)? as u64,
                actors: row.get::<_, i64>(2)? as u64,
                span_ns: row.get::<_, i64>(3)? as u64,
                started_wall_ns: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn events_lean(&self, run_id: &str) -> Result<Vec<Record>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, ts_ns, wall_ns, run_id, actor, layer, kind, payload, raw, caused_by
             FROM events WHERE run_id = ?1
               AND kind NOT IN ('read', 'write', 'close', 'syscall')
               AND NOT (kind = 'sse.chunk' AND payload NOT LIKE '%\"message_delta\"%')
             ORDER BY ts_ns, id",
        )?;
        read_records(&mut stmt, rusqlite::params_from_iter([run_id]))
    }

    fn events_lean_since(&self, run_id: &str, after: i64) -> Result<Vec<Record>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, ts_ns, wall_ns, run_id, actor, layer, kind, payload, raw, caused_by
             FROM events WHERE run_id = ?1 AND id > ?2
               AND kind NOT IN ('read', 'write', 'close', 'syscall')
               AND NOT (kind = 'sse.chunk' AND payload NOT LIKE '%\"message_delta\"%')
             ORDER BY ts_ns, id",
        )?;
        read_records(&mut stmt, rusqlite::params![run_id, after])
    }

    fn events(&self, run_id: &str) -> Result<Vec<Record>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, ts_ns, wall_ns, run_id, actor, layer, kind, payload, raw, caused_by
             FROM events WHERE run_id = ?1 ORDER BY ts_ns, id",
        )?;
        read_records(&mut stmt, rusqlite::params_from_iter([run_id]))
    }

    fn events_of_kinds(&self, kinds: &[&str]) -> Result<Vec<Record>> {
        let marks = vec!["?"; kinds.len()].join(", ");
        let mut stmt = self.conn.prepare(&format!(
            "SELECT id, ts_ns, wall_ns, run_id, actor, layer, kind, payload, raw, caused_by
             FROM events WHERE kind IN ({marks}) ORDER BY id"
        ))?;
        read_records(&mut stmt, rusqlite::params_from_iter(kinds))
    }
}

/// Rows from a `SELECT id, ts_ns, wall_ns, run_id, actor, layer, kind, payload, raw, caused_by`.
fn read_records(
    stmt: &mut rusqlite::Statement,
    params: impl rusqlite::Params,
) -> Result<Vec<Record>> {
    let rows = stmt.query_map(params, |row| {
        let kind: String = row.get(6)?;
        let payload: String = row.get(7)?;
        Ok(Record {
            id: row.get(0)?,
            ts_ns: row.get::<_, i64>(1)? as u64,
            wall_ns: row.get(2)?,
            run_id: row.get(3)?,
            actor: row.get(4)?,
            layer: row.get(5)?,
            event: Event::from_columns(&kind, &payload),
            raw: row.get(8)?,
            caused_by: row.get(9)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(event: Event) -> NewRecord<'static> {
        NewRecord {
            ts_ns: 5,
            wall_ns: 7,
            run_id: "r1",
            actor: "a",
            event,
            raw: b"bytes",
            caused_by: None,
        }
    }

    #[test]
    fn run_summaries_match_the_events_and_a_rebuild_agrees() {
        let log = SqliteLog::in_memory().unwrap();
        for (ts, wall, run, actor) in [
            (5u64, 105i64, "a", "x"),
            (1, 101, "a", "y"),
            (9, 109, "a", "x"),
            (2, 202, "b", "z"),
        ] {
            log.append(NewRecord {
                ts_ns: ts,
                wall_ns: wall,
                run_id: run,
                actor,
                event: Event::RunEnd { agents: 1 },
                raw: b"",
                caused_by: None,
            })
            .unwrap();
        }
        let runs = log.runs().unwrap();
        let a = runs.iter().find(|r| r.run_id == "a").unwrap();
        assert_eq!(
            (a.events, a.actors, a.span_ns, a.started_wall_ns),
            (3, 2, 9, 101)
        );
        let b = runs.iter().find(|r| r.run_id == "b").unwrap();
        assert_eq!(
            (b.events, b.actors, b.span_ns, b.started_wall_ns),
            (1, 1, 2, 202)
        );
        assert_eq!(runs[0].run_id, "b", "newest first");
        // A rebuild from the events (what an older log gets on first open) says the same.
        backfill_summaries(&log.conn).unwrap();
        assert_eq!(log.runs().unwrap().len(), 2);
        let a2 = log
            .runs()
            .unwrap()
            .into_iter()
            .find(|r| r.run_id == "a")
            .unwrap();
        assert_eq!(
            (a2.events, a2.actors, a2.span_ns, a2.started_wall_ns),
            (3, 2, 9, 101)
        );
    }

    #[test]
    fn append_then_read_back() {
        let log = SqliteLog::in_memory().unwrap();
        let id = log.append(rec(Event::Exit { pid: 1, code: 0 })).unwrap();
        let events = log.events("r1").unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].id, id);
        assert_eq!(events[0].layer, "os");
        assert_eq!(events[0].event, Event::Exit { pid: 1, code: 0 });
        assert_eq!(events[0].raw, b"bytes");
    }

    #[test]
    fn rows_cannot_be_changed_or_deleted() {
        let log = SqliteLog::in_memory().unwrap();
        log.append(rec(Event::Exit { pid: 1, code: 0 })).unwrap();
        assert!(
            log.conn
                .execute("UPDATE events SET actor = 'x'", [])
                .is_err()
        );
        assert!(log.conn.execute("DELETE FROM events", []).is_err());
    }

    #[test]
    fn open_existing_refuses_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        assert!(SqliteLog::open_existing(&dir.path().join("nope.sqlite")).is_err());
    }
}
