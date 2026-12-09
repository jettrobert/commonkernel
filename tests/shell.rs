//! Snapshot tests: render the TUI from a seeded log into an off-screen `TestBackend`.
//!
//! Snapshots store the buffer's `Debug` form, which lists every cell's colors and modifiers,
//! not only its characters, so a styling regression fails the test too.
//! To accept intended changes: `INSTA_UPDATE=always cargo test`, then review the diff in git.

use commonkernel::log::SqliteLog;
use commonkernel::seed;
use commonkernel::tui::{App, draw};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::KeyCode::{self, *};
use ratatui::style::Color;

const W: u16 = 110;
const H: u16 = 24;
/// Selected-row background; mirrors `SEL` in src/tui/theme.rs.
const SEL: Color = Color::Rgb(31, 42, 68);

/// The seeded log, opened at its runs list: the seed's runs aren't filed, so they sit under
/// Unfiled › (no swarm).
fn seeded_app() -> App {
    let mut app = seeded_at_projects();
    press(&mut app, &[Enter, Enter]);
    app
}

fn seeded_at_projects() -> App {
    let log = SqliteLog::in_memory().unwrap();
    seed::seed(&log).unwrap();
    App::new("seeded.sqlite", Box::new(log)).unwrap()
}

fn render_sized(app: &mut App, w: u16, h: u16) -> Buffer {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| draw(f, app)).unwrap();
    term.backend().buffer().clone()
}

fn render(app: &mut App) -> Buffer {
    render_sized(app, W, H)
}

fn press(app: &mut App, keys: &[KeyCode]) {
    for &k in keys {
        assert!(app.handle(k), "{k:?} should not quit");
    }
}

/// Characters of one screen row.
fn row_text(buf: &Buffer, y: u16) -> String {
    (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect()
}

fn screen_text(buf: &Buffer) -> String {
    (0..buf.area.height)
        .map(|y| row_text(buf, y) + "\n")
        .collect()
}

/// Runs list (newest first) → the run's cockpit → its actors list (`a`), synthetic-swarm.
const OPEN_SWARM: &[KeyCode] = &[Enter, Char('a')];

#[test]
fn projects_then_swarms_then_runs() {
    let mut app = seeded_at_projects();
    let text = screen_text(&render(&mut app));
    assert!(
        text.contains("projects") && text.contains("Unfiled"),
        "{text}"
    );
    press(&mut app, &[Enter]);
    let text = screen_text(&render(&mut app));
    assert!(
        text.contains("(no swarm)") && text.contains("failed"),
        "{text}"
    );
    press(&mut app, &[Enter]);
    let text = screen_text(&render(&mut app));
    assert!(
        text.contains("no saved recipe") && text.contains("10-22-2026 | V2"),
        "{text}"
    );
    assert!(text.contains("Unfiled › (no swarm)"), "breadcrumb: {text}");
}

#[test]
fn runs_view() {
    let mut app = seeded_app();
    insta::assert_debug_snapshot!(render(&mut app));
}

#[test]
fn swarm_view_with_infrastructure_rows() {
    let mut app = seeded_app();
    press(&mut app, OPEN_SWARM);
    // Tall enough for all 40 agents plus the launcher and proxy rows.
    let buf = render_sized(&mut app, 120, 50);
    let text = screen_text(&buf);
    assert!(text.contains("launcher") && text.contains("proxy"));
    insta::assert_debug_snapshot!(buf);
}

#[test]
fn agent_view() {
    let mut app = seeded_app();
    press(&mut app, OPEN_SWARM);
    press(&mut app, &[Enter]); // a01
    insta::assert_debug_snapshot!(render(&mut app));
}

#[test]
fn turn_trace_mechanics_off_then_on() {
    let mut app = seeded_app();
    press(&mut app, OPEN_SWARM);
    press(&mut app, &[Enter, Down, Down, Enter]); // a01 › turn #2
    let off = render_sized(&mut app, W, 30);
    assert!(row_text(&off, 0).contains("mechanics: OFF"));
    insta::assert_debug_snapshot!("trace_off", off);
    press(&mut app, &[Char('m')]);
    let on = render_sized(&mut app, W, 30);
    assert!(row_text(&on, 0).contains("mechanics: ON"));
    // Mechanics are indented under the event that caused them, and the proxy's work for this
    // agent is tagged with who did it.
    let text = screen_text(&on);
    assert!(text.contains("    [proxy] http.response 200"), "{text}");
    assert!(text.contains("  openat"), "{text}");
    insta::assert_debug_snapshot!("trace_on", on);
}

#[test]
fn mechanics_setting_carries_across_agents() {
    let mut app = seeded_app();
    press(&mut app, OPEN_SWARM);
    press(
        &mut app,
        &[Enter, Enter, Char('m'), Esc, Esc, Down, Enter, Enter],
    );
    assert!(row_text(&render(&mut app), 0).contains("mechanics: ON"));
}

#[test]
fn infrastructure_row_opens_its_own_trace() {
    let mut app = seeded_app();
    press(&mut app, OPEN_SWARM);
    press(&mut app, &[Char('G'), Enter]); // proxy, the last row
    let buf = render(&mut app);
    assert!(row_text(&buf, 1).ends_with("› proxy") || row_text(&buf, 1).contains("› proxy "));
    assert!(screen_text(&buf).contains("spend.check"));
}

#[test]
fn detail_view_text_and_hex() {
    let mut app = seeded_app();
    // synthetic-1 › curl › whole timeline, mechanics on, then down to the proxy's upstream POST.
    press(
        &mut app,
        &[Down, Enter, Char('a'), Enter, Enter, Char('m'), Char('g')],
    );
    select_row(
        &mut app,
        "[proxy] http.request POST https://api.deepseek.com",
    );
    press(&mut app, &[Enter]);
    insta::assert_debug_snapshot!("detail_text", render(&mut app));
    press(&mut app, &[Char('x')]);
    insta::assert_debug_snapshot!("detail_hex", render(&mut app));
}

#[test]
fn esc_restores_position() {
    let mut app = seeded_app();
    press(&mut app, OPEN_SWARM);
    press(&mut app, &[Down, Down, Down, Enter, Char('G'), Up]);
    let before = render(&mut app);
    press(&mut app, &[Enter]);
    assert_ne!(render(&mut app), before, "Enter should open the trace");
    press(&mut app, &[Esc]);
    assert_eq!(
        render(&mut app),
        before,
        "Esc should restore the agent view exactly"
    );
    // Esc at the root stays at the root.
    for _ in 0..5 {
        press(&mut app, &[Esc]);
    }
    assert!(row_text(&render(&mut app), 1).starts_with(" projects"));
}

#[test]
fn selected_row_is_highlighted_across_its_width() {
    // The spike's text-only check once missed a highlight bug; assert the style directly.
    let mut app = seeded_app();
    press(&mut app, OPEN_SWARM);
    press(&mut app, &[Down, Down]);
    let buf = render(&mut app);
    // Header 2 lines, border 1, config line 1, gap 1, table header 1 → first data row is y = 6.
    let selected_y = 8;
    assert!(row_text(&buf, selected_y).contains("a03"));
    for x in 1..W - 2 {
        assert_eq!(buf[(x, selected_y)].bg, SEL, "x={x} on the selected row");
        assert_ne!(buf[(x, selected_y - 1)].bg, SEL, "x={x} on the row above");
    }
}

#[test]
fn quit_key() {
    let mut app = seeded_app();
    assert!(!app.handle(Char('q')));
}

#[test]
fn lanes_layout_with_inspector() {
    let mut app = seeded_app();
    // synthetic-1 › curl › whole timeline, mechanics on, lanes, first event.
    press(
        &mut app,
        &[Down, Enter, Enter, Enter, Char('m'), Char('l'), Char('g')],
    );
    let first = render_sized(&mut app, W, 30);
    let text = screen_text(&first);
    assert!(text.contains("· lanes "), "{text}");
    assert!(
        text.contains("event 2 · credential"),
        "inspector shows the selection: {text}"
    );
    insta::assert_debug_snapshot!("lanes", first);

    // → walks through time; ↓ jumps to the nearest event on the next lane.
    press(&mut app, &[Right, Right, Down]);
    let moved = render_sized(&mut app, W, 30);
    assert_ne!(moved, first);
    insta::assert_debug_snapshot!("lanes_moved", moved);

    // l switches back to the list, on the same event.
    press(&mut app, &[Char('l')]);
    assert!(row_text(&render(&mut app), H - 1).contains("l lanes"));
}

#[test]
fn container_block_opens_and_closes_the_agents_timeline() {
    let mut app = seeded_app();
    press(&mut app, OPEN_SWARM);
    press(&mut app, &[Enter, Enter, Char('m')]); // a01 › all, mechanics on
    let top = render_sized(&mut app, 130, 16);
    let text = screen_text(&top);
    // image → docker run → started (strace as pid 1) → the agent as its child, with the gaps.
    let order = [
        "container.run docker run ck-synthetic-swarm-a01 · local-orbstack",
        "container.start running · +",
        "after docker run · pid 1 strace · ",
        "image cached",
        "exec pid 7 ← pid 1 · +",
        "after container start  agent --task t01",
    ];
    let mut at = 0;
    for needle in order {
        let found = text[at..]
            .find(needle)
            .unwrap_or_else(|| panic!("{needle:?} after byte {at}:\n{text}"));
        at += found + needle.len();
    }
    insta::assert_debug_snapshot!("container_block_start", top);

    // … agent exit → container stopped → removed.
    press(&mut app, &[Char('G')]);
    let end = screen_text(&render_sized(&mut app, 130, 16));
    let exit = end.find("exit pid 7  code 0").expect("agent exit");
    let stopped = end
        .find("container.exit code 0 · +")
        .expect("container exit");
    let removed = end.find("container.removed · +").expect("removal");
    assert!(exit < stopped && stopped < removed, "{end}");
}

#[test]
fn mechanics_can_be_set_from_the_agent_view() {
    let mut app = seeded_app();
    press(&mut app, OPEN_SWARM);
    press(&mut app, &[Enter]); // a01's turns
    assert!(row_text(&render(&mut app), H - 1).contains("m mechanics: OFF"));
    press(&mut app, &[Char('m')]);
    assert!(row_text(&render(&mut app), H - 1).contains("m mechanics: ON"));
    press(&mut app, &[Enter]); // the whole timeline opens with mechanics already on
    let trace = render(&mut app);
    assert!(row_text(&trace, 0).contains("mechanics: ON"));
    assert!(screen_text(&trace).contains("container.run"));
}

/// Opens synthetic-1 › curl › turn #1 (mechanics off).
const OPEN_CURL_TURN: &[KeyCode] = &[Down, Enter, Enter, Down, Enter];

#[test]
fn thinking_then_answer_at_the_agent_level() {
    let mut app = seeded_app();
    press(&mut app, OPEN_CURL_TURN);
    let buf = render(&mut app);
    let text = screen_text(&buf);
    let thinking = text.find("thinking · ").expect("thinking block");
    let answer = text.find("answer · ").expect("answer block");
    let response = text.find("turn #1 response").expect("response row");
    assert!(thinking < answer && answer < response, "{text}");
    assert!(
        text.contains("Hi there, hope you're well!"),
        "answer text assembled: {text}"
    );
    // Thinking is styled apart from the answer.
    let y = (0..H)
        .find(|&y| row_text(&buf, y).contains("Six words, friendly."))
        .unwrap();
    let x = row_text(&buf, y).find("Six").unwrap() as u16;
    let x = row_text(&buf, y)[..x as usize].chars().count() as u16;
    assert!(
        buf[(x, y)]
            .modifier
            .contains(ratatui::style::Modifier::ITALIC)
    );
    insist_no_chunks(&text);
    insta::assert_debug_snapshot!("turn_blocks", buf);

    // Enter on the thinking block reads it whole, with the frames it came from.
    press(&mut app, &[Down, Enter, Char('a')]);
    let read = screen_text(&render(&mut app));
    assert!(read.contains("frames, in arrival order"), "{read}");
    assert!(
        read.contains("for the whole reply (usage does not split it by block)"),
        "{read}"
    );
}

/// With mechanics off, stream frames are not listed one by one.
fn insist_no_chunks(text: &str) {
    assert!(!text.contains("sse content_block_delta"), "{text}");
}

#[test]
fn raw_bytes_wrap_instead_of_being_cut() {
    let mut app = seeded_app();
    // synthetic-1 › curl › whole timeline, mechanics on, to the message_delta frame.
    press(&mut app, &[Down, Enter, Char('a'), Enter, Enter, Char('m')]);
    press(&mut app, &[Char('g')]);
    loop {
        let buf = render(&mut app);
        let sel = (0..H)
            .map(|y| row_text(&buf, y))
            .find(|l| l.contains("turn #1 response"));
        let selected_y = (0..H).find(|&y| buf[(2, y)].bg == SEL);
        if let (Some(_), Some(y)) = (sel, selected_y)
            && row_text(&buf, y).contains("turn #1 response")
        {
            break;
        }
        press(&mut app, &[Down]);
    }
    press(&mut app, &[Enter]);
    // Narrow, so the frame's JSON is far wider than the screen.
    let narrow = screen_text(&render_sized(&mut app, 60, 60));
    let joined: String = narrow.split_whitespace().collect();
    assert!(
        joined.contains("\"output_tokens\":97"),
        "usage cut off:\n{narrow}"
    );
    assert!(
        narrow.contains("the JSON above, pretty-printed"),
        "{narrow}"
    );

    // w: no wrapping, scroll sideways instead.
    press(&mut app, &[Char('w')]);
    let before = render_sized(&mut app, 60, 60);
    assert!(row_text(&before, 59).contains("w wrap"));
    press(&mut app, &[Right, Right]);
    assert_ne!(render_sized(&mut app, 60, 60), before, "→ scrolls sideways");
}

#[test]
fn agent_view_shows_whole_timeline_and_turn_spans() {
    let mut app = seeded_app();
    press(&mut app, &[Down, Enter, Char('a'), Enter]); // synthetic-1 › curl
    let text = screen_text(&render(&mut app));
    assert!(
        text.contains("whole timeline 00:00.000–00:01.318"),
        "{text}"
    );
    assert!(
        text.contains("turn #1        00:00.011–00:01.232"),
        "{text}"
    );
}

/// Walk the selection down until the selected row contains `needle`.
fn select_row(app: &mut App, needle: &str) {
    for _ in 0..400 {
        let buf = render(app);
        if (0..H).any(|y| buf[(3, y)].bg == SEL && row_text(&buf, y).contains(needle)) {
            return;
        }
        press(app, &[Down]);
    }
    panic!("no row containing {needle:?}");
}

#[test]
fn request_detail_shows_the_context_diff() {
    let mut app = seeded_app();
    press(&mut app, OPEN_SWARM);
    press(&mut app, &[Enter, Down, Down, Enter]); // a01 › turn #2
    select_row(&mut app, "turn #2 request");
    press(&mut app, &[Enter]);
    let text = screen_text(&render_sized(&mut app, W, 30));
    assert!(text.contains("context vs turn #1 · body"), "{text}");
    assert!(
        text.contains("kept 1 messages unchanged · added 2 · dropped or rewritten 0"),
        "{text}"
    );
    assert!(
        text.contains("+ assistant:") && text.contains("+ user:"),
        "{text}"
    );
}

#[test]
fn openat_detail_follows_the_file() {
    let mut app = seeded_app();
    press(&mut app, OPEN_SWARM);
    press(&mut app, &[Enter, Down, Down, Enter, Char('m')]); // a01 › turn #2, mechanics on
    select_row(&mut app, "openat pid 7  src/lib.rs");
    press(&mut app, &[Enter]);
    let text = screen_text(&render(&mut app));
    assert!(
        text.contains("follow the file · src/lib.rs · fd 5"),
        "{text}"
    );
    assert!(text.contains("read 2908 B · close at"), "{text}");
}

#[test]
fn credential_detail_lists_its_uses() {
    let mut app = seeded_app();
    press(
        &mut app,
        &[Down, Enter, Char('a'), Enter, Enter, Char('m'), Char('g')],
    ); // synthetic-1 › curl › whole
    select_row(&mut app, "credential .env");
    press(&mut app, &[Enter]);
    let text = screen_text(&render(&mut app));
    assert!(text.contains("uses of this credential · 1"), "{text}");
    assert!(text.contains("x-api-key for curl"), "{text}");
}

#[test]
fn run_config_collapsed_expanded_and_linked() {
    let mut app = seeded_app();
    press(&mut app, &[Down, Enter, Char('a')]); // synthetic-1's swarm
    let collapsed = screen_text(&render(&mut app));
    assert!(
        collapsed.contains("config  commonkernel-agent:7dfd7e1e967e (cached) · local-orbstack · proxy-injected · cap $5 "),
        "{collapsed}"
    );
    press(&mut app, &[Char('c')]);
    let open = render_sized(&mut app, W, 40);
    let text = screen_text(&open);
    assert!(
        text.contains("grant") && text.contains("strace attaches to the agent with ptrace(2)"),
        "{text}"
    );
    assert!(
        text.contains("not traced") && text.contains("mmap"),
        "{text}"
    );
    // Which price data priced the run, and the local rules on top of it.
    assert!(
        text.contains("price data") && text.contains("@ 3c7d375"),
        "{text}"
    );
    assert!(text.contains("local price rule"), "{text}");
    insta::assert_debug_snapshot!("config_open", open);
    // Enter on the first grant opens the container start, where it took effect.
    select_row(&mut app, "CAP_SYS_PTRACE");
    press(&mut app, &[Enter]);
    assert!(row_text(&render(&mut app), 1).contains("container.start"));
}

#[test]
fn run_without_config_says_so() {
    let mut app = seeded_app();
    press(&mut app, OPEN_SWARM);
    assert!(
        screen_text(&render(&mut app))
            .contains("config  not recorded (this run predates run.config)")
    );
}

#[test]
fn read_and_wrote_rebuilds_the_turn_and_checks_it_against_the_bill() {
    let mut app = seeded_app();
    press(&mut app, &[Down, Enter, Char('a'), Enter, Down, Char('r')]); // synthetic-1 › curl › turn #1
    let text = screen_text(&render_sized(&mut app, W, 60));
    assert!(
        text.contains("what the model read and wrote · turn #1 · reconstruction"),
        "{text}"
    );
    assert!(text.contains("not observed on the wire"), "{text}");
    // (Full-width markers like `｜` take two cells on screen, so match the prompt text itself.)
    assert!(text.contains("Say hi in six words."), "{text}");
    let f = commonkernel::formats::for_model("deepseek-v4-flash").unwrap();
    if commonkernel::formats::tokenizer(f).is_some() {
        // The seeded request is the real M1 prompt, so its rebuilt size is the real bill (36).
        assert!(text.contains("read       36 tokens = billed 36"), "{text}");
        // The seeded reply is made up, so its rebuilt size doesn't match its made-up usage.
        assert!(text.contains("≠ billed 97"), "{text}");
    } else {
        assert!(text.contains("commonkernel formats fetch"), "{text}");
    }
}

#[test]
fn friction_report_opens_from_the_swarm_view() {
    let mut app = seeded_app();
    press(&mut app, OPEN_SWARM);
    assert!(row_text(&render(&mut app), H - 1).contains("f friction"));
    press(&mut app, &[Char('f')]);
    let text = screen_text(&render(&mut app));
    assert!(text.contains("· friction"), "{text}");
    // The seed has no workload check, and says so rather than inventing one.
    assert!(text.contains("no workload check recorded"), "{text}");
}

#[test]
fn o_gathers_an_agents_output_on_one_screen() {
    let mut app = seeded_app();
    press(&mut app, OPEN_SWARM);
    press(&mut app, &[Char('o')]); // the first agent row
    let text = screen_text(&render(&mut app));
    assert!(text.contains("a01 output"), "{text}");
    assert!(
        text.contains("files it ended with") && text.contains("final answer"),
        "{text}"
    );
    press(&mut app, &[Esc, Char('G'), Char('o')]); // proxy: infrastructure has no output
    assert!(!screen_text(&render(&mut app)).contains("output ─"));
}

#[test]
fn knowledge_view_reads_what_an_agent_knew() {
    use commonkernel::event::{Event, KnowledgeRef};
    use commonkernel::log::NewRecord;
    let log = SqliteLog::in_memory().unwrap();
    seed::seed(&log).unwrap();
    let doc = |name: &str, v: &str, kind: &str| KnowledgeRef {
        name: name.into(),
        version: v.into(),
        kind: kind.into(),
        bytes: 0,
    };
    let add = |ts: u64, event: Event, raw: &[u8], caused_by: Option<i64>| {
        log.append(NewRecord {
            ts_ns: ts,
            wall_ns: ts as i64,
            run_id: "synthetic-swarm",
            actor: "a01",
            event,
            raw,
            caused_by,
        })
        .unwrap()
    };
    add(
        1_000_000,
        Event::KnowledgeGiven {
            project: "agent-niches".into(),
            docs: vec![doc("rules", "1", "policy"), doc("lessons", "1", "knowledge")],
            bytes: 40,
        },
        b"# Tier 1\n\n## Rules (rules) [policy]\n\nBe brief.\n\n## Lessons (lessons) [knowledge]\n\n- One.",
        None,
    );
    let p = add(
        2_000_000_000,
        Event::KnowledgeProposal {
            project: "agent-niches".into(),
            doc: "lessons".into(),
            change: "append".into(),
            reason: "seen twice".into(),
            correction: Some("c1".into()),
        },
        b"- Two.",
        None,
    );
    add(
        2_000_100_000,
        Event::KnowledgeDecision {
            proposal: p,
            approved: true,
            by: "auto".into(),
            reason: String::new(),
            version: None,
        },
        b"",
        Some(p),
    );
    add(
        3_000_000_000,
        Event::KnowledgeGiven {
            project: "agent-niches".into(),
            docs: vec![doc("rules", "1", "policy"), doc("lessons", "2", "knowledge")],
            bytes: 48,
        },
        b"# Tier 1\n\n## Rules (rules) [policy]\n\nBe brief.\n\n## Lessons (lessons) [knowledge]\n\n- One.\n- Two.",
        None,
    );
    let mut app = App::new("seeded.sqlite", Box::new(log)).unwrap();
    press(&mut app, &[Enter, Enter]);
    // The appended events make synthetic-swarm the second row; open it, then a01's knowledge.
    let text = screen_text(&render(&mut app));
    if text.find("synthetic-1") < text.find("synthetic-swarm") {
        press(&mut app, &[Down]);
    }
    press(&mut app, OPEN_SWARM);
    press(&mut app, &[Enter, Char('k')]);
    let buf = render_sized(&mut app, W, 40);
    let text = screen_text(&buf);
    for want in [
        "knowledge · a01",
        "what it knew last",
        "rules v1 (policy) · lessons v2 (knowledge)",
        "Be brief.",
        "lessons v1 → v2",
        "append lessons",
        "applied by auto",
        "why: seen twice",
    ] {
        assert!(text.contains(want), "missing {want:?}:\n{text}");
    }
    insta::assert_debug_snapshot!(buf);
}

#[test]
fn stopping_takes_a_menu_not_a_navigation_key() {
    let mut app = seeded_app();
    press(&mut app, &[Enter]); // synthetic-swarm's cockpit, agents pane
    press(&mut app, &[Char('k')]);
    assert!(
        !screen_text(&render(&mut app)).contains("can't be undone"),
        "k only moves"
    );
    press(&mut app, &[Char('X')]);
    let text = screen_text(&render(&mut app));
    assert!(
        text.contains("a = a01 and its sub-agents")
            && text.contains("r = the whole run")
            && text.contains("c = close the run"),
        "{text}"
    );
    // y used to confirm; now it cancels, like every key but a and r.
    press(&mut app, &[Char('y')]);
    assert!(screen_text(&render(&mut app)).contains("cancelled: nothing stopped"));
}

#[test]
fn talk_view_shows_messages_and_what_followed() {
    use commonkernel::event::Event;
    use commonkernel::log::NewRecord;
    let log = SqliteLog::in_memory().unwrap();
    seed::seed(&log).unwrap();
    let add = |ts: u64, actor: &str, event: Event, raw: &[u8]| {
        log.append(NewRecord {
            ts_ns: ts,
            wall_ns: ts as i64,
            run_id: "synthetic-swarm",
            actor,
            event,
            raw,
            caused_by: None,
        })
        .unwrap()
    };
    add(
        1_000_000_000,
        "a02",
        Event::AgentPeek {
            target: "a01".into(),
        },
        b"a01 (running)",
    );
    let asked = add(
        1_100_000_000,
        "a02",
        Event::MessageSent {
            to: "a01".into(),
            recipients: vec!["a01".into()],
            reply_to: None,
        },
        b"Your CAM audit overlaps mine. Who keeps it?",
    );
    add(
        2_000_000_000,
        "a01",
        Event::MessageDelivered {
            message: asked,
            from: "a02".into(),
        },
        b"Your CAM audit overlaps mine. Who keeps it?",
    );
    add(
        2_100_000_000,
        "a01",
        Event::ToolCall {
            id: "t1".into(),
            name: "search".into(),
            input: serde_json::json!({"query": "CPSC eFiling certificates"}),
        },
        b"",
    );
    add(
        2_200_000_000,
        "a01",
        Event::MessageSent {
            to: "a02".into(),
            recipients: vec!["a02".into()],
            reply_to: Some(asked),
        },
        b"Keep it; I'm switching to CPSC certificates.",
    );
    let mut app = App::new("seeded.sqlite", Box::new(log)).unwrap();
    press(&mut app, &[Enter, Enter]);
    let text = screen_text(&render(&mut app));
    if text.find("synthetic-1") < text.find("synthetic-swarm") {
        press(&mut app, &[Down]);
    }
    press(&mut app, OPEN_SWARM);
    press(&mut app, &[Enter, Char('t')]);
    let buf = render_sized(&mut app, W, 30);
    let text = screen_text(&buf);
    for want in [
        "talk · a01",
        "1 sent · 1 received · 0 peeks",
        "a02 looked at what a01 is doing",
        "← a02",
        "Who keeps it?",
        "then: search \"CPSC eFiling certificates\"",
        "→ a02",
        "answering",
        "I'm switching to CPSC certificates.",
    ] {
        assert!(text.contains(want), "missing {want:?}:\n{text}");
    }
    insta::assert_debug_snapshot!(buf);
}

#[test]
fn agents_talking_stand_out_in_the_cockpit() {
    use commonkernel::event::Event;
    use commonkernel::log::NewRecord;
    const TEAL: Color = Color::Rgb(86, 212, 221);
    use commonkernel::log::LogReader;
    let log = SqliteLog::in_memory().unwrap();
    seed::seed(&log).unwrap();
    // During the run: a minute after its last event, so it's the newest entry in the log.
    let last = log
        .events("synthetic-swarm")
        .unwrap()
        .into_iter()
        .map(|r| (r.ts_ns, r.wall_ns))
        .max()
        .unwrap();
    log.append(NewRecord {
        ts_ns: last.0 + 60_000_000_000,
        wall_ns: last.1 + 60_000_000_000,
        run_id: "synthetic-swarm",
        actor: "a02",
        event: Event::MessageSent {
            to: "all".into(),
            recipients: vec!["a01".into()],
            reply_to: None,
        },
        raw: b"I'm taking CAM audits; skip them.",
        caused_by: None,
    })
    .unwrap();
    let mut app = App::new("seeded.sqlite", Box::new(log)).unwrap();
    press(&mut app, &[Enter, Enter]);
    let text = screen_text(&render(&mut app));
    if text.find("synthetic-1") < text.find("synthetic-swarm") {
        press(&mut app, &[Down]);
    }
    press(&mut app, &[Enter]); // the run's cockpit
    let teal_bold = |buf: &Buffer| {
        (0..buf.area.height).find_map(|y| {
            let row = row_text(buf, y);
            let x = row.find("✉ to everyone: I'm taking CAM audits")?;
            let x = row[..x].chars().count() as u16;
            let cell = &buf[(x, y)];
            Some(cell.fg == TEAL && cell.modifier.contains(ratatui::style::Modifier::BOLD))
        })
    };
    let buf = render_sized(&mut app, 140, 50);
    assert_eq!(
        teal_bold(&buf),
        Some(true),
        "contributions:\n{}",
        screen_text(&buf)
    );
    // The log, with only problems shown: the message is still there.
    press(&mut app, &[Char('l'), Char('1')]);
    let buf = render_sized(&mut app, 140, 50);
    assert_eq!(teal_bold(&buf), Some(true), "log:\n{}", screen_text(&buf));
}

#[test]
fn cockpit_refreshes_in_the_background_and_keeps_the_selection() {
    use commonkernel::event::Event;
    use commonkernel::log::{LogReader, NewRecord};
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("log.sqlite");
    let log = SqliteLog::open(&path).unwrap();
    seed::seed(&log).unwrap();
    // A live run (no run.end yet): a few contributions, newest first.
    let start = log
        .events("synthetic-swarm")
        .unwrap()
        .into_iter()
        .map(|r| r.wall_ns)
        .max()
        .unwrap();
    let say = |n: i64, text: &str| {
        log.append(NewRecord {
            ts_ns: (start + n * 1_000_000_000) as u64,
            wall_ns: start + n * 1_000_000_000,
            run_id: "live",
            actor: "a01",
            event: Event::MessageSent {
                to: "a02".into(),
                recipients: vec!["a02".into()],
                reply_to: None,
            },
            raw: text.as_bytes(),
            caused_by: None,
        })
        .unwrap();
    };
    say(1, "first note");
    say(2, "second note");
    say(3, "third note");
    let mut app = App::new(
        path.display().to_string(),
        Box::new(SqliteLog::open(&path).unwrap()),
    )
    .unwrap();
    app.open_cockpit("live");
    // Into the right-hand pane, onto the second newest ("second note").
    press(&mut app, &[Tab, Down]);
    let selected = |app: &mut App| {
        let buf = render_sized(app, 140, 30);
        (0..buf.area.height)
            .find(|&y| (0..buf.area.width).any(|x| buf[(x, y)].bg == SEL && x > 70))
            .map(|y| row_text(&buf, y))
            .unwrap_or_default()
    };
    assert!(
        selected(&mut app).contains("second note"),
        "{}",
        selected(&mut app)
    );
    // Two newer entries arrive; the refresh happens in the background and is swapped in.
    say(4, "fourth note");
    say(5, "fifth note");
    std::thread::sleep(std::time::Duration::from_millis(950));
    app.tick(); // starts the background refresh
    for _ in 0..100 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        app.tick();
        if screen_text(&render_sized(&mut app, 140, 30)).contains("fifth note") {
            break;
        }
    }
    assert!(
        screen_text(&render_sized(&mut app, 140, 30)).contains("fifth note"),
        "refreshed"
    );
    assert!(
        selected(&mut app).contains("second note"),
        "still on the same entry: {}",
        selected(&mut app)
    );
}

#[test]
fn approvals_pane_decides_and_types_notes() {
    use commonkernel::event::Event;
    use commonkernel::log::{LogReader, NewRecord};
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("log.sqlite");
    let log = SqliteLog::open(&path).unwrap();
    seed::seed(&log).unwrap();
    let last = log
        .events("synthetic-swarm")
        .unwrap()
        .into_iter()
        .map(|r| (r.ts_ns, r.wall_ns))
        .max()
        .unwrap();
    let add = |n: u64, actor: &str, event: Event, raw: &[u8]| {
        log.append(NewRecord {
            ts_ns: last.0 + n * 1_000_000_000,
            wall_ns: last.1 + n as i64 * 1_000_000_000,
            run_id: "synthetic-swarm",
            actor,
            event,
            raw,
            caused_by: None,
        })
        .unwrap()
    };
    let held = add(
        1,
        "a02",
        Event::ServiceCall {
            service: "crm".into(),
            tool: "PATCH /contacts/1".into(),
            held: true,
            approved_by: None,
        },
        b"PATCH /contacts/1\nreason: deal closed today\n{\"stage\":\"won\"}",
    );
    add(
        2,
        "a03",
        Event::ActionReview {
            action: held,
            endorse: true,
        },
        b"matches the signed order",
    );
    let mut app = App::new(
        path.display().to_string(),
        Box::new(SqliteLog::open(&path).unwrap()),
    )
    .unwrap();
    app.open_cockpit("synthetic-swarm");
    press(&mut app, &[Char('x')]);
    let text = screen_text(&render_sized(&mut app, 140, 40));
    assert!(text.contains("waiting for you · 1"), "{text}");
    assert!(
        text.contains("crm PATCH /contacts/1")
            && text.contains("deal closed today")
            && text.contains("a03 endorses"),
        "{text}"
    );
    // n: a reason is typed and recorded as the rejection.
    press(&mut app, &[Char('n')]);
    assert!(screen_text(&render_sized(&mut app, 140, 40)).contains("reason: "));
    for c in "wrong deal".chars() {
        press(&mut app, &[Char(c)]);
    }
    press(&mut app, &[Enter]);
    let text = screen_text(&render_sized(&mut app, 140, 40));
    assert!(text.contains("rejected"), "{text}");
    let decided = SqliteLog::open(&path)
        .unwrap()
        .events("synthetic-swarm")
        .unwrap()
        .into_iter()
        .find_map(|r| match r.event {
            Event::ActionDecision {
                action,
                approved,
                by,
                reason,
            } if action == held => Some((approved, by, reason)),
            _ => None,
        });
    assert_eq!(decided, Some((false, "you".into(), "wrong deal".into())));
    // T: a note to the coordinator (the first agent), recorded as a message from you.
    press(&mut app, &[Char('T')]);
    for c in "focus on healthcare".chars() {
        press(&mut app, &[Char(c)]);
    }
    press(&mut app, &[Enter]);
    let note = SqliteLog::open(&path)
        .unwrap()
        .events("synthetic-swarm")
        .unwrap()
        .into_iter()
        .find(|r| {
            r.actor == "you" && matches!(&r.event, Event::MessageSent { to, .. } if to == "a01")
        });
    assert!(
        note.is_some_and(|r| r.raw == b"focus on healthcare"),
        "{}",
        screen_text(&render_sized(&mut app, 140, 40))
    );
}

/// A question waiting for you opens on its own page from the approvals pane (Enter): the
/// question, its context, the board entry it points at, its options; ↑↓ picks one, typing
/// adds words, Enter records the answer. A write opens the same page with approve / reject.
#[test]
fn answer_page_picks_an_option_and_records_the_answer() {
    use commonkernel::event::Event;
    use commonkernel::log::{LogReader, NewRecord};
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("log.sqlite");
    let log = SqliteLog::open(&path).unwrap();
    seed::seed(&log).unwrap();
    let last = log
        .events("synthetic-swarm")
        .unwrap()
        .into_iter()
        .map(|r| (r.ts_ns, r.wall_ns))
        .max()
        .unwrap();
    let add = |n: u64, actor: &str, event: Event, raw: &[u8]| {
        log.append(NewRecord {
            ts_ns: last.0 + n * 1_000_000_000,
            wall_ns: last.1 + n as i64 * 1_000_000_000,
            run_id: "synthetic-swarm",
            actor,
            event,
            raw,
            caused_by: None,
        })
        .unwrap()
    };
    // The question points at a board key that an earlier surface write put there.
    add(
        1,
        "a05",
        Event::SurfaceOp {
            surface: "board".into(),
            op: "write".into(),
            key: "day/tasks/helpdesk".into(),
            ok: true,
            note: String::new(),
            scope: "run".into(),
        },
        br#"{"request":{"key":"day/tasks/helpdesk","value":"Helpdesk integration for Example Publishing: Alex is waiting on the scope."}}"#,
    );
    let asked = add(
        2,
        "a05",
        Event::ServiceCall {
            service: "you".into(),
            tool: "ask".into(),
            held: true,
            approved_by: None,
        },
        b"reason: Which part of the Helpdesk integration goes to Casey?\n1. All of it; the swarm drafts the requirements\n2. Only the webhook part\n\ncontext: Read STE-35 and Alex's Slack message of Friday.\nkeys: day/tasks/helpdesk",
    );
    let mut app = App::new(
        path.display().to_string(),
        Box::new(SqliteLog::open(&path).unwrap()),
    )
    .unwrap();
    app.open_cockpit("synthetic-swarm");
    press(&mut app, &[Char('x'), Enter]);
    let text = screen_text(&render_sized(&mut app, 140, 40));
    assert!(
        text.contains("a05 asks you")
            && text.contains("Which part of the Helpdesk integration")
            && text.contains("Read STE-35")
            && text.contains("board · day/tasks/helpdesk")
            && text.contains("Alex is waiting on the scope")
            && text.contains("▶ 1  All of it"),
        "{text}"
    );
    // ↓ picks the second option; typed words are added to it; Enter records the answer.
    press(&mut app, &[Down]);
    for c in "and tell Alex".chars() {
        press(&mut app, &[Char(c)]);
    }
    press(&mut app, &[Enter]);
    let decided = SqliteLog::open(&path)
        .unwrap()
        .events("synthetic-swarm")
        .unwrap()
        .into_iter()
        .find_map(|r| match r.event {
            Event::ActionDecision {
                action,
                approved,
                reason,
                ..
            } if action == asked => Some((approved, reason)),
            _ => None,
        });
    assert_eq!(
        decided,
        Some((true, "Only the webhook part — and tell Alex".into()))
    );
    let text = screen_text(&render_sized(&mut app, 140, 40));
    assert!(text.contains("answered"), "back in the cockpit: {text}");
}

/// Typing more than a line's worth into the answer box wraps it instead of running off the
/// right edge; the box grows and the end of the text stays visible.
#[test]
fn answer_box_wraps_long_text() {
    use commonkernel::event::Event;
    use commonkernel::log::{LogReader, NewRecord};
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("log.sqlite");
    let log = SqliteLog::open(&path).unwrap();
    seed::seed(&log).unwrap();
    let last = log
        .events("synthetic-swarm")
        .unwrap()
        .into_iter()
        .map(|r| (r.ts_ns, r.wall_ns))
        .max()
        .unwrap();
    log.append(NewRecord {
        ts_ns: last.0 + 1_000_000_000,
        wall_ns: last.1 + 1_000_000_000,
        run_id: "synthetic-swarm",
        actor: "a05",
        event: Event::ServiceCall {
            service: "you".into(),
            tool: "ask".into(),
            held: true,
            approved_by: None,
        },
        raw: b"reason: Ship it?\n1. yes\n2. no",
        caused_by: None,
    })
    .unwrap();
    let mut app = App::new(
        path.display().to_string(),
        Box::new(SqliteLog::open(&path).unwrap()),
    )
    .unwrap();
    app.open_cockpit("synthetic-swarm");
    press(&mut app, &[Char('x'), Enter]);
    let long = "yes but only after the publisher linking change has been merged and tested on the staging workspace with Alex watching the first ten runs END";
    for c in long.chars() {
        press(&mut app, &[Char(c)]);
    }
    let text = screen_text(&render_sized(&mut app, 80, 40));
    assert!(
        text.contains("watching the first ten runs END"),
        "the end is visible:\n{text}"
    );
    assert!(
        !text
            .lines()
            .any(|l| l.contains("yes but only after") && l.contains("END")),
        "wrapped onto several lines:\n{text}"
    );
}

/// The answer page walks the waiting list: Enter sends and moves to the next item, Tab moves
/// without sending, the footer counts, and `?` asks the agent about the item (a question
/// recorded against it, shown on the page once the cockpit refreshes).
#[test]
fn answer_page_moves_on_and_can_ask_the_agent() {
    use commonkernel::event::Event;
    use commonkernel::log::{LogReader, NewRecord};
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("log.sqlite");
    let log = SqliteLog::open(&path).unwrap();
    seed::seed(&log).unwrap();
    let last = log
        .events("synthetic-swarm")
        .unwrap()
        .into_iter()
        .map(|r| (r.ts_ns, r.wall_ns))
        .max()
        .unwrap();
    let ask = |n: u64, actor: &str, q: &str| {
        log.append(NewRecord {
            ts_ns: last.0 + n * 1_000_000_000,
            wall_ns: last.1 + n as i64 * 1_000_000_000,
            run_id: "synthetic-swarm",
            actor,
            event: Event::ServiceCall {
                service: "you".into(),
                tool: "ask".into(),
                held: true,
                approved_by: None,
            },
            raw: format!("reason: {q}\n1. yes\n2. no").as_bytes(),
            caused_by: None,
        })
        .unwrap()
    };
    let first = ask(1, "a05", "First?");
    let second = ask(2, "a06", "Second?");
    let mut app = App::new(
        path.display().to_string(),
        Box::new(SqliteLog::open(&path).unwrap()),
    )
    .unwrap();
    app.open_cockpit("synthetic-swarm");
    press(&mut app, &[Char('x'), Enter]);
    let text = screen_text(&render_sized(&mut app, 140, 40));
    assert!(
        text.contains("First?") && text.contains("1 of 2 waiting"),
        "{text}"
    );
    // Tab: the next one, nothing sent.
    press(&mut app, &[Tab]);
    let text = screen_text(&render_sized(&mut app, 140, 40));
    assert!(
        text.contains("Second?") && text.contains("2 of 2 waiting"),
        "{text}"
    );
    press(&mut app, &[Tab]);
    assert!(screen_text(&render_sized(&mut app, 140, 40)).contains("First?"));
    // ?: a question to the agent about this item, recorded against it.
    press(&mut app, &[Char('?')]);
    for c in "which deal?".chars() {
        press(&mut app, &[Char(c)]);
    }
    press(&mut app, &[Enter]);
    let asked = SqliteLog::open(&path)
        .unwrap()
        .events("synthetic-swarm")
        .unwrap()
        .into_iter()
        .find(|r| {
            r.actor == "you" && matches!(&r.event, Event::MessageSent { to, .. } if to == "a05")
        })
        .expect("the question was sent to a05");
    assert_eq!(asked.caused_by, Some(first));
    assert_eq!(asked.raw, b"which deal?");
    // The agent replies; the page shows the exchange as a chat, your bubble on the right
    // and the agent's on the left, between the evidence and the options.
    SqliteLog::open(&path)
        .unwrap()
        .append(NewRecord {
            // After your question (sent at the wall clock's now, far past the seeded run).
            ts_ns: asked.ts_ns + 1_000_000,
            wall_ns: asked.wall_ns + 1_000_000,
            run_id: "synthetic-swarm",
            actor: "a05",
            event: Event::MessageSent {
                to: "you".into(),
                recipients: vec!["you".into()],
                reply_to: Some(asked.id),
            },
            raw: b"the Acme one, closed on Friday",
            caused_by: Some(first),
        })
        .unwrap();
    // The cockpit beneath the page refreshes from the log in the background; wait for it.
    std::thread::sleep(std::time::Duration::from_millis(950));
    app.tick();
    let mut text = String::new();
    for _ in 0..100 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        app.tick();
        text = screen_text(&render_sized(&mut app, 140, 40));
        if text.contains("the Acme one") {
            break;
        }
    }
    let rows: Vec<&str> = text.lines().collect();
    let yours = rows
        .iter()
        .position(|l| l.contains("╭─ you "))
        .unwrap_or_else(|| panic!("your bubble:\n{text}"));
    let theirs = rows
        .iter()
        .position(|l| l.contains("╭─ a05 "))
        .unwrap_or_else(|| panic!("the agent's bubble:\n{text}"));
    let col = |i: usize| rows[i].find('╭').unwrap();
    assert!(col(yours) > col(theirs) + 20, "yours on the right:\n{text}");
    assert!(
        rows[yours + 1].contains("which deal?") && rows[theirs + 1].contains("the Acme one"),
        "{text}"
    );
    let options = rows
        .iter()
        .position(|l| {
            l.trim_start_matches('│')
                .trim_start()
                .starts_with("options")
        })
        .unwrap();
    assert!(
        yours < theirs && theirs < options,
        "chat above the options:\n{text}"
    );
    // Enter on an option answers and moves on to the next item.
    press(&mut app, &[Enter]);
    let text = screen_text(&render_sized(&mut app, 140, 40));
    assert!(text.contains("Second?"), "moved on:\n{text}");
    let decided: Vec<i64> = SqliteLog::open(&path)
        .unwrap()
        .events("synthetic-swarm")
        .unwrap()
        .into_iter()
        .filter_map(|r| match r.event {
            Event::ActionDecision { action, .. } => Some(action),
            _ => None,
        })
        .collect();
    assert_eq!(decided, vec![first]);
    let _ = second;
}

/// A long item (a big case) pushes its options below the fold; the page follows the
/// highlighted option so ↑↓ is never invisible.
#[test]
fn answer_page_follows_the_highlighted_option() {
    use commonkernel::event::Event;
    use commonkernel::log::{LogReader, NewRecord};
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("log.sqlite");
    let log = SqliteLog::open(&path).unwrap();
    seed::seed(&log).unwrap();
    let last = log
        .events("synthetic-swarm")
        .unwrap()
        .into_iter()
        .map(|r| (r.ts_ns, r.wall_ns))
        .max()
        .unwrap();
    let evidence: Vec<String> = (1..=40).map(|i| format!("\"evidence line {i}\"")).collect();
    let raw = format!(
        "PATCH /contacts/1\nreason: long case\ncase: {{\"evidence\":[{}]}}\n{{\"stage\":\"won\"}}",
        evidence.join(",")
    );
    log.append(NewRecord {
        ts_ns: last.0 + 1_000_000_000,
        wall_ns: last.1 + 1_000_000_000,
        run_id: "synthetic-swarm",
        actor: "a02",
        event: Event::ServiceCall {
            service: "crm".into(),
            tool: "PATCH /contacts/1".into(),
            held: true,
            approved_by: None,
        },
        raw: raw.as_bytes(),
        caused_by: None,
    })
    .unwrap();
    let mut app = App::new(
        path.display().to_string(),
        Box::new(SqliteLog::open(&path).unwrap()),
    )
    .unwrap();
    app.open_cockpit("synthetic-swarm");
    press(&mut app, &[Char('x'), Enter]);
    // 24 rows: the 40 evidence lines alone overflow; the picked option must still show.
    let text = screen_text(&render_sized(&mut app, 120, 24));
    assert!(text.contains("▶ 1  Approve"), "{text}");
    press(&mut app, &[Down]);
    let text = screen_text(&render_sized(&mut app, 120, 24));
    assert!(text.contains("▶ 2  Reject"), "{text}");
}

/// The report screen: a package's report program run over the project's facts, its pages on
/// the left, the selected one rendered, the marks it declares bound to keys and written as
/// you. The workday's `day` report (the digest) is the program under test.
#[test]
fn report_screen_shows_a_packages_report_and_takes_its_marks() {
    use commonkernel::event::Event;
    use commonkernel::log::NewRecord;
    if std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("python3 not available; skipping");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("log.sqlite");
    let log = SqliteLog::open(&path).unwrap();
    let local_now = chrono::Local::now();
    let today = local_now.date_naive();
    // Keep fixture events on the queried local day, even when CI runs just
    // after midnight. Subtracting an hour from the real clock selected yesterday.
    let fixture_start = today
        .and_hms_opt(12, 0, 0)
        .unwrap()
        .and_local_timezone(*local_now.offset())
        .single()
        .unwrap()
        .timestamp_nanos_opt()
        .unwrap();
    let mut n = 0;
    let mut rec = |actor: &str, event: Event, raw: &str, caused_by: Option<i64>| {
        n += 1;
        log.append(NewRecord {
            ts_ns: n,
            wall_ns: fixture_start + n as i64 * 1_000_000_000,
            run_id: "day-1",
            actor,
            event,
            raw: raw.as_bytes(),
            caused_by,
        })
        .unwrap()
    };
    rec(
        "launcher",
        Event::RunFiled {
            project: "Example Org".into(),
            swarm: "Workday".into(),
        },
        "",
        None,
    );
    let key = format!(
        "digest/{}/example-publisher/publisher-linking",
        today.format("%Y-%m-%d")
    );
    rec(
        "ck-agent",
        Event::SurfaceOp {
            surface: "board".into(),
            op: "write".into(),
            key: key.clone(),
            ok: true,
            note: String::new(),
            scope: "project".into(),
        },
        &serde_json::json!({"request": {"key": key, "value": "context:\n- PR #41\nactions:\n- EX-37 fix staged on PR #41\nconclusions:\n- EX-36 open"}}).to_string(),
        None,
    );
    let call = rec(
        "ck-agent",
        Event::ServiceCall {
            service: "linear".into(),
            tool: "POST /graphql".into(),
            held: true,
            approved_by: None,
        },
        "POST /graphql\nreason: comment on EX-37 with the fix\n{}",
        None,
    );
    rec(
        "you",
        Event::ActionDecision {
            action: call,
            approved: true,
            by: "you".into(),
            reason: String::new(),
        },
        "",
        Some(call),
    );
    drop(log);
    let package =
        commonkernel::package::Package::load(std::path::Path::new("packages/workday")).unwrap();
    let spec = package
        .reports
        .get("day")
        .expect("the workday ships a day report")
        .clone();
    let mut app = App::new(
        path.display().to_string(),
        Box::new(SqliteLog::open(&path).unwrap()),
    )
    .unwrap();
    app.open_report_with("Example Org", &package, "day", &spec, today);
    let text = screen_text(&render_sized(&mut app, 140, 40));
    assert!(
        text.contains("Example Org › digest")
            && text.contains("you today · 1")
            && text.contains("example-publisher"),
        "{text}"
    );
    // The you page comes first: your approval, with the agent's reason.
    assert!(
        text.contains("approved") && text.contains("comment on EX-37"),
        "{text}"
    );
    // Down to the client page: not yet communicated; the project's entry is there.
    press(&mut app, &[Down]);
    let text = screen_text(&render_sized(&mut app, 140, 40));
    assert!(
        text.contains("✗ not yet") && text.contains("EX-37 fix staged"),
        "{text}"
    );
    assert!(
        text.contains("c communicated") && text.contains("n check-on"),
        "the page's marks:\n{text}"
    );
    // c: the report's own mark, typed; written to the board as you; the re-run shows ✓.
    press(&mut app, &[Char('c')]);
    for ch in "told Casey on Slack".chars() {
        press(&mut app, &[Char(ch)]);
    }
    press(&mut app, &[Enter]);
    let text = screen_text(&render_sized(&mut app, 140, 40));
    assert!(text.contains("✓ told Casey on Slack"), "{text}");
    press(&mut app, &[Char('n')]);
    for ch in "the Helpdesk key".chars() {
        press(&mut app, &[Char(ch)]);
    }
    press(&mut app, &[Enter]);
    let text = screen_text(&render_sized(&mut app, 140, 40));
    assert!(text.contains("the Helpdesk key"), "{text}");
    let marks = commonkernel::surface::project_state(
        &SqliteLog::open(&path).unwrap(),
        "Example Org",
        "board",
    )
    .unwrap();
    assert!(
        marks
            .iter()
            .any(|(k, by, t)| k.ends_with("/example-publisher/communicated")
                && by.starts_with("you ")
                && t == "told Casey on Slack"),
        "{marks:?}"
    );
    // ← yesterday: nothing of yours; → back to today.
    press(&mut app, &[Left]);
    let text = screen_text(&render_sized(&mut app, 140, 40));
    let yesterday = today.pred_opt().unwrap();
    assert!(
        text.contains(&yesterday.format("%a %-d %b %Y").to_string())
            && text.contains("you today · 0"),
        "{text}"
    );
    press(&mut app, &[Right]);
    let text = screen_text(&render_sized(&mut app, 140, 40));
    assert!(
        text.contains(&today.format("%a %-d %b %Y").to_string()),
        "{text}"
    );
}
