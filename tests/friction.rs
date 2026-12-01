//! The friction report on a small hand-built swarm recording: two agents write the same file,
//! one of them gets an item wrong, and both make the same read.

use commonkernel::event::Event;
use commonkernel::friction::{Kind, report};
use commonkernel::log::{LogReader, NewRecord, SqliteLog};
use commonkernel::model::RunView;
use serde_json::json;

fn recording() -> RunView {
    let log = SqliteLog::in_memory().unwrap();
    let at = |ms: u64, actor: &str, event: Event| {
        log.append(NewRecord {
            ts_ns: ms * 1_000_000,
            wall_ns: 0,
            run_id: "r",
            actor,
            event,
            raw: b"",
            caused_by: None,
        })
        .unwrap()
    };
    for a in ["a01", "a02"] {
        at(
            0,
            a,
            Event::Exec {
                pid: 8,
                argv: vec!["ck-agent".into()],
                ppid: Some(1),
            },
        );
    }
    let read = || Event::ToolCall {
        id: "t".into(),
        name: "file".into(),
        input: json!({"action": "read", "path": "stubs/x.py"}),
    };
    at(10, "a01", read());
    at(11, "a02", read());
    let write = || Event::Openat {
        pid: 8,
        path: "/work/stubs/x.py".into(),
        flags: "O_WRONLY|O_CREAT|O_TRUNC".into(),
        fd: 3,
    };
    at(20, "a01", write());
    at(30, "a02", write());
    at(
        31,
        "a02",
        Event::Openat {
            pid: 8,
            path: "/work/stubs/y.py".into(),
            flags: "O_WRONLY|O_CREAT".into(),
            fd: 3,
        },
    );
    for a in ["a01", "a02"] {
        at(
            40,
            "check",
            Event::OutputFile {
                agent: a.into(),
                item: "x".into(),
                path: "stubs/x.py".into(),
                bytes: 10,
            },
        );
    }
    at(
        41,
        "check",
        Event::CheckItem {
            agent: "a01".into(),
            item: "x".into(),
            tests_passed: 3,
            tests_total: 3,
        },
    );
    at(
        42,
        "check",
        Event::CheckItem {
            agent: "a02".into(),
            item: "x".into(),
            tests_passed: 1,
            tests_total: 3,
        },
    );
    at(
        43,
        "check",
        Event::CheckSummary {
            workload: "w".into(),
            split: "all".into(),
            items: 2,
            done: 1,
            missing: vec!["y".into()],
        },
    );
    RunView::build("r", log.events("r").unwrap())
}

#[test]
fn duplicates_same_calls_and_failures_are_found_with_their_evidence() {
    let rv = recording();
    let f = report(&rv);
    assert_eq!(f[0].kind, Kind::Spend);
    assert!(
        f[0].title.contains("1/2 items done") && f[0].title.contains("not done: y"),
        "{}",
        f[0].title
    );

    let dup = f
        .iter()
        .find(|x| x.kind == Kind::Duplicate)
        .expect("x.py written twice");
    assert_eq!(dup.title, "stubs/x.py written by 2 agents (a01, a02)");
    assert!(
        dup.detail
            .starts_with("a01 did it first with a passing version"),
        "{}",
        dup.detail
    );
    // Evidence: both writes and both checks.
    assert_eq!(dup.events.len(), 4);
    assert!(
        f.iter().all(|x| !x.title.starts_with("stubs/y.py")),
        "one writer is not a duplicate"
    );

    let same = f
        .iter()
        .find(|x| x.kind == Kind::SameCall)
        .expect("the same read twice");
    assert!(
        same.title.starts_with("2 agents made the same call: file"),
        "{}",
        same.title
    );

    let failed = f
        .iter()
        .find(|x| x.kind == Kind::Failure)
        .expect("a02's x failed");
    assert_eq!(failed.title, "a02: 1 items failed their tests");
    assert_eq!(failed.detail, "x 1/3");
}

/// A turn that writes two files is split between them, never counted twice.
#[test]
fn a_multi_file_turn_is_split_not_double_counted() {
    let rv = recording();
    let f = report(&rv);
    let spend = &f[0];
    let dup_total: i128 = f
        .iter()
        .filter(|x| x.kind == Kind::Duplicate)
        .filter_map(|x| x.cost)
        .sum();
    assert!(
        dup_total <= spend.cost.unwrap_or(0),
        "duplicated {dup_total} > spent {:?}",
        spend.cost
    );
}
