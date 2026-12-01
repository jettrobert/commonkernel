use std::process::Command;

use commonkernel::event::Event;
use commonkernel::log::{LogReader, NewRecord, SqliteLog};
use commonkernel::run::RunOptions;
use commonkernel::runtime_spec::{RuntimeSpec, SlotState};

fn command(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_commonkernel"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn spec_changes_execution_options_and_records_later_overrides() {
    let mut spec = RuntimeSpec::template();
    spec.name = "bounded-research".into();
    spec.granules.model = Some("example-model".into());
    spec.granules.max_turns = Some(4);
    spec.granules.cap_usd = "0.25".into();
    spec.granules.budget_usd = Some("0.10".into());
    spec.granules.tools = vec!["@knowledge".into()];
    spec.granules.surfaces = vec!["notes@project".into()];
    spec.granules.messages = true;
    spec.granules.spawn = 2;
    let mut opts = RunOptions {
        argv: vec!["ck-agent".into(), "test task".into()],
        ..RunOptions::default()
    };
    spec.apply(&mut opts).unwrap();
    assert_eq!(opts.cap, 250_000_000_000);
    assert_eq!(opts.budget, Some(100_000_000_000));
    assert_eq!(opts.max_turns, Some(4));
    assert!(opts.messages);
    assert_eq!(opts.tools, ["@knowledge"]);
    assert_eq!(opts.surfaces, ["notes@project"]);
    assert_eq!(opts.spawn, 2);
    opts.max_turns = Some(7); // A later CLI flag.
    let actual = spec.resolved(&opts).unwrap();
    assert_eq!(actual.granules.max_turns, Some(7));
    assert_eq!(spec.granules.max_turns, Some(4));
    assert_eq!(actual.name, "bounded-research");
}

#[test]
fn unsupported_engines_and_misleading_slot_states_are_rejected() {
    for (part, value, state) in [
        ("engine", "opencode", SlotState::Fixed),
        ("placement", "remote", SlotState::Fixed),
        ("engine", "ck-agent", SlotState::Free),
        (
            "context_assembly",
            "ck-agent.history+cortex",
            SlotState::Opaque,
        ),
    ] {
        let mut spec = RuntimeSpec::template();
        let slot = spec.slots.get_mut(part).unwrap();
        slot.value = value.into();
        slot.state = state;
        assert!(spec.validate().is_err(), "accepted unsupported {part}");
    }
    let mut spec = RuntimeSpec::template();
    let slot = spec.slots.remove("ingress").unwrap();
    spec.slots.insert("typo".into(), slot);
    assert!(spec.validate().is_err());
    spec = RuntimeSpec::template();
    spec.schema = "commonkernel.runtime/v2".into();
    assert!(spec.validate().is_err());
}

#[test]
fn bad_values_and_secret_bearing_fields_fail_before_use() {
    let original = serde_json::to_value(RuntimeSpec::template()).unwrap();
    for (field, value) in [
        ("max_turns", serde_json::json!(0)),
        ("knowledge", serde_json::json!("sometimes")),
        ("approve", serde_json::json!("swarm:0")),
        (
            "upstream",
            serde_json::json!("https://name:secret@example.invalid"),
        ),
        (
            "upstream",
            serde_json::json!("https://example.invalid?key=secret"),
        ),
        ("cap_usd", serde_json::json!("-1")),
        (
            "cap_usd",
            serde_json::json!("9999999999999999999999999999999999999999999"),
        ),
        ("cap_usd", serde_json::json!("0.0000000000001")),
        ("surfaces", serde_json::json!(["notes@unknown"])),
        ("api_key", serde_json::json!("not-a-real-key")),
    ] {
        let mut json = original.clone();
        json["granules"][field] = value;
        let valid = serde_json::from_value::<RuntimeSpec>(json)
            .ok()
            .is_some_and(|s| s.validate().is_ok());
        assert!(!valid, "accepted invalid {field}");
    }
}

#[test]
fn spec_does_not_label_arbitrary_programs_as_the_reference_loop() {
    let spec = RuntimeSpec::template();
    let mut opts = RunOptions {
        argv: vec!["python3".into(), "agent.py".into()],
        ..RunOptions::default()
    };
    assert!(spec.resolved(&opts).is_err());
    opts.argv.clear();
    assert!(spec.resolved(&opts).is_err());
    opts.workload = Some("examples/stubs-py".into());
    assert!(spec.resolved(&opts).is_ok());
}

#[test]
fn old_logs_keep_their_shape_and_new_specs_can_be_read_through_the_cli() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("recording.sqlite");
    let log = SqliteLog::open(&db).unwrap();
    commonkernel::seed::seed(&log).unwrap();
    let configs = log.events_of_kinds(&["run.config"]).unwrap();
    let Event::RunConfig(mut config) = configs[0].event.clone() else {
        panic!("missing config")
    };
    let old = serde_json::to_value(&config).unwrap();
    assert!(old.get("runtime_spec").is_none());
    assert!(
        serde_json::from_value::<commonkernel::event::RunConfig>(old)
            .unwrap()
            .runtime_spec
            .is_none()
    );
    let opts = RunOptions {
        argv: vec!["ck-agent".into(), "task".into()],
        ..RunOptions::default()
    };
    let spec = RuntimeSpec::template().resolved(&opts).unwrap();
    config.command = opts.argv;
    config.runtime_spec = Some(spec.clone());
    log.append(NewRecord {
        ts_ns: 0,
        wall_ns: 0,
        run_id: "runtime-test",
        actor: "launcher",
        event: Event::RunConfig(config),
        raw: b"",
        caused_by: None,
    })
    .unwrap();
    drop(log);
    let output = command(&[
        "runtime",
        "show",
        "runtime-test",
        "--db",
        db.to_str().unwrap(),
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<RuntimeSpec>(&output.stdout).unwrap(),
        spec
    );
    let legacy = command(&[
        "runtime",
        "show",
        &configs[0].run_id,
        "--db",
        db.to_str().unwrap(),
    ]);
    assert!(!legacy.status.success());
    assert!(String::from_utf8_lossy(&legacy.stderr).contains("no runtime spec recorded"));
}

#[test]
fn cli_template_roundtrips_and_validation_never_launches_an_agent() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("runtime.json");
    let template = command(&["runtime", "template"]);
    assert!(template.status.success());
    std::fs::write(&file, template.stdout).unwrap();
    let output = command(&["runtime", "validate", file.to_str().unwrap()]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("no run executed"));
    let output = command(&[
        "run",
        "--runtime",
        file.to_str().unwrap(),
        "--",
        "python3",
        "agent.py",
    ]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("requires ck-agent"));
}
