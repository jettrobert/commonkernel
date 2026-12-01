//! Command-line entry point. Argument parsing is by hand: a few commands, a few options each.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use commonkernel::catalog::Recipe;
use commonkernel::event::Event;
use commonkernel::log::{LogReader, SqliteLog};
use commonkernel::run::{KeyMode, RunOptions};
use commonkernel::{home, run, seed, tui};

const USAGE: &str = "usage:
  commonkernel                               open everything recorded: projects › swarms › runs ›
                                             actors › timeline › turn › event
  commonkernel run \"<swarm>\" [options]       run a saved swarm (options add to its saved ones)
  commonkernel run [options] -- <command…>   record a command in a container, through the proxy
                                             (the run starts in a process of its own and the
                                             cockpit opens on it: quitting the cockpit leaves it
                                             going; --detach starts it without the cockpit,
                                             --foreground keeps run and cockpit in one process,
                                             --no-cockpit runs it here with plain output)
  commonkernel surface show \"<project>\" <surface>
                                             a project surface as it stands (every run's writes)
  commonkernel surface write|append \"<project>\" <surface> <key> (--file <path> | --text \"…\")
                                             write to it as you, e.g. feedback for the next run
  commonkernel project add \"<project>\"     create a project (it shows in the overview before any swarm)
  commonkernel swarm add \"<swarm>\" --project \"<project>\" [--from <package>/<template>]
                       [run options]         save a swarm: the run options it runs with (a package's
                                             template's, plus yours)
  commonkernel swarm list                    saved swarms
  commonkernel runtime template              print an executable local runtime spec as JSON
  commonkernel runtime validate <file>       validate its ten parts and supported settings
  commonkernel runtime show <run-id> [--db <path>]
                                             print the effective spec recorded for a run
  commonkernel kill <run-id> [<agent>]       stop an agent and its sub-agents, or the whole run
  commonkernel knowledge --project <p>       a project's documents in the knowledge base
                                             (cortex-local; read <doc> shows one)
  commonkernel knowledge archive <doc> --project <p>
                                             take a document out of agents' briefs (history kept;
                                             adding it again restores it)
  commonkernel knowledge add <file.md> --project <p> [--kind <k>] [--slug <s>] [--for <agents>]
                                             add or replace a document; kind: identity, objective,
                                             policy, knowledge (default), reference
  commonkernel knowledge proposals | show <id> | approve <id> [--note <t>] | reject <id> --reason <t>
                                             review agents' proposed changes to knowledge
  commonkernel install <folder | git URL>    install a package (workloads, swarm templates)
  commonkernel package list                  installed packages, their workloads, templates, keys
  commonkernel keys set <role> <reference> [--env-file <path>]
                                             where this machine's key for a role is (@role in
                                             recipes): a variable name in an env file, or op://…
  commonkernel keys list                     roles bound on this machine (references, never keys)
  commonkernel tools add <name> (--url <MCP URL> | --api <API base>) [--key <ref>]
                       [--auth \"Bearer {{key}}\" | \"{{key}}\" | \"<header-name>: {{key}}\"]
                       [--client <name>] [--env-file <p>] [--reads a,b] [--writes c] [--strict]
                                             register an outside service: an MCP server (tools by
                                             name) or a raw API (requests pass through the proxy:
                                             GET runs, other methods wait for approval; --reads /
                                             --writes are path prefixes, * for any text; --strict:
                                             only --reads run). The key is a reference or @role,
                                             never a value; --url/--api may be an op:// field, read
                                             at run start
  commonkernel tools bind <role> <name>      let packages ask for it by role (@role in --tools)
  commonkernel tools grant <run-id> <name> [--agent <a>]   grant a registered connection to a
                                             running run (all agents, or one and its sub-agents);
                                             the key is resolved by the run; agents are told
  commonkernel tools [list]                  connections: possible (registered, by client), missing
                                             (roles packages need, unbound), given (runs, agents)
  commonkernel tools remove <name>
  commonkernel close <run-id> [--note \"…\"]     the run is over: the coordinator is told to finish
                                             and end; nothing is stopped (X then c in the cockpit)
  commonkernel say <run-id> <agent | all> (--text \"…\" | --file <p>) [--about <action id>]
                                             a note to an agent; --about makes it a question
                                             about one of its waiting actions (the agent answers
                                             to you; shown with the action)
                                             a note to an agent of a running run (or all of them)
  commonkernel actions [--run <id>]          writes agents asked for that wait for you
  commonkernel actions approve <id> [--note <t>] | reject <id> --reason <t> | approve-all [--run <id>]
  commonkernel answer <id> \"<text>\"           answer an agent's question (listed by actions; a
                                             question is held like a write; the answer reaches
                                             the agent as a message and wakes it if it finished)
  commonkernel evaluate [<swarm> | <run-id>] [--wait]
                                             run workloads' evaluators on finished runs (no name:
                                             every run still being evaluated, when due; --wait:
                                             keep going as each asks, until all say done)
  commonkernel review <run-id> <name> <value> [--agent <a>] [--item <i>] [--note <text>]
                                             record your own result for a run, an agent or an item
  commonkernel import <db> [--project \"<p>\"] [--swarm \"<s>\"]
                                             copy another log's runs into yours, filed under p › s
                                             (no --swarm: named from each run's workload and split)
  commonkernel replay <db>                   open another log file
  commonkernel web [--db <path>] [--port <n>]
                                             open the local browser viewer (127.0.0.1:8788)
  commonkernel seed <db>                     write the synthetic runs into <db> (created if missing)
  commonkernel formats fetch                 download (and checksum) the tokenizers used to rebuild
                                             what a model read and wrote

Everything lives in ~/.commonkernel (COMMONKERNEL_HOME moves it): the log, and saved swarms
under projects/<project>/swarms/.

run options:
  --project <name>     file the run under this project (saved swarms do this themselves)
  --swarm <name>       … and this swarm
  --db <path>          log file (default ~/.commonkernel/commonkernel.sqlite)
  --name <actor>       name in the log (default: the command's basename)
  --agent-held         put the key in the agent's environment (default: the proxy injects it)
  --key <ref>          DEEPSEEK_API_KEY (default, looked up in --env-file), op://vault/item/field,
                       or op-item://<item id>/<field> (an item by its 1Password id)
  --env-file <path>    dotenv file for --key (default .env)
  --cap-usd <n>        daily spend cap enforced by the proxy (default 5)
  --port <n>           proxy port (default 8787)
  --upstream <url>     where the Anthropic-format API is (default https://api.deepseek.com/anthropic;
                       Anthropic itself: https://api.anthropic.com)
  --agents <n>         run n agents at once, each in its own container (default 1)
  --workload <name>    give each agent a private copy of a workload and check it after; the
                       command defaults to ck-agent, with each agent's task appended. Built in:
                       none: they come from installed packages (commonkernel package list)
  --split <how>        all (default) | partition | shuffle: how the workload's items reach
                       each agent
  --seed <n>           seed for --split shuffle (default 1)
  --search-key <ref>   allow web search through the proxy with this key: TAVILY_API_KEY (looked
                       up in --env-file) or op://vault/item/field
  --search-upstream <url>  search API base (default https://api.tavily.com)
  --surface <name>     create a surface (shared state every agent can read, write, append to,
                       list and claim keys in); repeat for several
  --deliverable <d>    what the run hands over: one of its surfaces, or a file path in agents'
                       folders; the cockpit marks writes to it and shows it as it grows
  --task-note <text>   an extra instruction appended to every starting agent's task
  --knowledge <when>   give agents the project's knowledge base (cortex-local must be running):
                       their brief (documents for everyone or for them, in kind order) at start,
                       or before every model call (turn: changes reach running agents); plus a
                       knowledge tool to list, read and search; recorded per agent with versions
  --knowledge-from <p>  use project p's knowledge base instead of the run's own (e.g. two sets
                       of documents compared in one project)
  --knowledge-propose  let agents propose changes to the project's knowledge (you approve them:
                       commonkernel knowledge proposals | approve <id> | reject <id>)
  --knowledge-approve <who>  you (default): proposals wait for you | auto: applied as soon as
                       proposed (recorded as decided by auto); implies proposing. Identity,
                       objective and policy documents always wait for you
  --input-git <repo>[:<name>]  mount a snapshot of a git repo's tracked files, read-only, at
                       /work/<name>/ in every agent's container (spawned ones too; default name:
                       the repo's folder); ignored files (.env, build output) are never taken;
                       recorded with the commit
  --model <id>         the model agents call (default: the agent's own, deepseek-v4-flash); a
                       spawn may name a model for its child
  --runtime <file>     apply a local runtime spec here; later flags override its settings
  --provider <prefix>=<upstream>=<key>  send models whose id starts with <prefix> to another
                       provider with its own key (a reference or @role), e.g.
                       claude=https://api.anthropic.com=@anthropic; repeatable
  --shell              give agents a shell in their container (commands and output recorded;
                       outside APIs through the proxy: curl $CK_PROXY/api/<service>/<path>)
  --tools <names>      grant outside services registered on this machine (commonkernel tools
                       add), by name or @role, separated by commas; agents get a `service` tool
                       and every call is recorded; keys stay in the proxy
  --approve <who>      who lets a write to a service through: you (default: it waits in
                       commonkernel actions), swarm:<n> (n other agents endorse it; one
                       objection rejects), auto (writes run at once); reads always run
  --idle <min>[@HH:MM-HH:MM]  when no agent has recorded anything for <min> minutes (only
                       inside the local-time window, if given; it may cross midnight), tell
                       the coordinator: a note from the kernel; it decides whether the day
                       is over. e.g. 45@18:00-06:00
  --max-turns <n>      stop each agent after n model calls (default: no limit; budgets and the
                       spend cap are the bounds)
  --messages           let agents see each other (roster), look at what one is doing (peek, from
                       the recording) and send messages, delivered after the recipient's current
                       tool calls finish; an agent with messages waiting keeps going
  --fetch              let agents fetch web pages (any https URL) through the kernel, recorded
  --spawn <n>          let agents start other agents (a `spawn` tool), n in all for the run;
                       a child gets its parent's grants, and the parent chooses its task, a
                       share of its budget, its folder or an empty one, and whether to wait
  --budget-usd <n>     each starting agent's own budget for model calls (children's come out of
                       their parent's)
  --search-cache <s>   shared: a query any agent already made is answered from cache (0
                       credits) | none (default)";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["runtime", rest @ ..] => commonkernel::runtime_spec::command(rest),
        ["web", rest @ ..] => {
            let mut db = home::log_path();
            let mut port = 8788;
            let mut i = 0;
            while i < rest.len() {
                match rest[i] {
                    "--db" if i + 1 < rest.len() => db = PathBuf::from(rest[i + 1]),
                    "--port" if i + 1 < rest.len() => {
                        port = rest[i + 1].parse().context("invalid web port")?
                    }
                    "--help" => {
                        println!(
                            "commonkernel web [--db <path>] [--port <n>]\nLocal viewer at http://127.0.0.1:8788"
                        );
                        return Ok(());
                    }
                    arg => bail!("unknown or incomplete web option {arg:?}"),
                }
                i += 2;
            }
            commonkernel::web::serve(&db, port)
        }
        [] => {
            let path = home::log_path();
            std::fs::create_dir_all(home::dir())?;
            let log = SqliteLog::open(&path)?;
            let recipes = Recipe::all()?;
            tui::run(tui::App::with_recipes(
                path.display().to_string(),
                Box::new(log),
                &recipes,
                &commonkernel::catalog::declared_projects(),
            )?)
        }
        // A saved swarm by name, plus any extra options. By default the run is started in the
        // background (`detach`) and this returns; `--foreground` keeps the old shape (run and
        // cockpit in this process), `--no-cockpit` runs in this terminal with plain output.
        ["run", name, rest @ ..] if !name.starts_with('-') => {
            if let Some(started) = detach(&args[1..])? {
                return started;
            }
            let recipe = Recipe::find(name)?;
            let mut all = recipe.run_args.clone();
            all.extend(rest.iter().map(|s| s.to_string()));
            let (all, no_cockpit) = without_flag(all, "--no-cockpit");
            let (all, _) = without_flag(all, "--foreground");
            let mut opts = parse_run(&all)?;
            opts.filed = Some((recipe.project, recipe.name));
            start_run(opts, !no_cockpit)
        }
        ["run", ..] => {
            if let Some(started) = detach(&args[1..])? {
                return started;
            }
            let (rest, no_cockpit) = without_flag(args[1..].to_vec(), "--no-cockpit");
            let (rest, _) = without_flag(rest, "--foreground");
            start_run(parse_run(&rest)?, !no_cockpit)
        }
        ["surface", "write" | "append", project, surface, key, ..] => {
            // Your note on a project surface (feedback for the next run, say), from --file or
            // --text.
            let rest = &words[5..];
            let db = option(rest, "--db").map_or_else(home::log_path, PathBuf::from);
            let text = match (option(rest, "--file"), option(rest, "--text")) {
                (Some(f), _) => {
                    std::fs::read_to_string(f).with_context(|| format!("reading {f}"))?
                }
                (None, Some(t)) => t.to_string(),
                (None, None) => bail!("give the text with --file <path> or --text \"…\""),
            };
            let append = words[1] == "append";
            let run =
                commonkernel::surface::write_as_you(&db, project, surface, key, &text, append)?;
            println!(
                "{} {surface}/{key} in {project} as you ({run}); runs that use {surface}@project see it",
                if append { "appended to" } else { "wrote" }
            );
            Ok(())
        }
        ["surface", "show", project, surface, ..] => {
            let db = option(&words[4..], "--db").map_or_else(home::log_path, PathBuf::from);
            let log = SqliteLog::open_existing(&db)?;
            let entries = commonkernel::surface::project_state(&log, project, surface)?;
            if entries.is_empty() {
                println!("{surface} in {project} is empty");
            }
            for (key, by, text) in entries {
                println!("── {key} (last by {by})\n{text}\n");
            }
            Ok(())
        }
        ["project", "add", name] => {
            let dir = commonkernel::catalog::add_project(name)?;
            println!("project {name:?} at {}", dir.display());
            Ok(())
        }
        ["swarm", "add", name, rest @ ..] => swarm_add(name, rest),
        ["swarm", "list"] => {
            for r in Recipe::all()? {
                println!(
                    "{} › {}\n  {}\n  {}",
                    r.project,
                    r.name,
                    r.run_args.join(" "),
                    r.path().display()
                );
            }
            Ok(())
        }
        ["import", db, rest @ ..] => import(Path::new(db), rest),
        ["replay", db] => {
            let log = SqliteLog::open_existing(Path::new(db))?;
            tui::run(tui::App::new(*db, Box::new(log))?)
        }
        ["seed", db] => {
            let log = SqliteLog::open(Path::new(db))?;
            let n = seed::seed(&log)?;
            println!(
                "wrote {n} events to {db} as runs {}",
                seed::RUN_IDS.join(", ")
            );
            Ok(())
        }
        // `score` is the older name.
        ["evaluate" | "score", rest @ ..] => {
            let wait = rest.contains(&"--wait");
            let db = option(rest, "--db").map_or_else(home::log_path, PathBuf::from);
            match positional(rest, &["--db"]).as_slice() {
                [] => commonkernel::evaluate::evaluate(&db, None, wait),
                [t] => commonkernel::evaluate::evaluate(&db, Some(t), wait),
                _ => bail!("{USAGE}"),
            }
        }
        ["review", run_id, name, value, rest @ ..] => {
            // A number if it reads as one, otherwise text.
            let value = value
                .parse::<f64>()
                .map(|v| serde_json::json!(v))
                .unwrap_or_else(|_| serde_json::json!(value));
            let db = option(rest, "--db").map_or_else(home::log_path, PathBuf::from);
            commonkernel::evaluate::review(
                &db,
                run_id,
                name,
                value,
                option(rest, "--agent"),
                option(rest, "--item"),
                option(rest, "--note").unwrap_or_default(),
            )
        }
        // Knowledge: a project's documents and the proposals waiting on them.
        ["knowledge", rest @ ..] => knowledge_cmd(rest),
        // The kill switch from the command line.
        ["close", run_id, rest @ ..] => {
            let db = option(rest, "--db").map_or_else(home::log_path, PathBuf::from);
            let note = option(rest, "--note").unwrap_or_default();
            let to = commonkernel::control::close(&db, run_id, note)?;
            println!("closed {run_id}: {to} is told to finish and end (nothing is stopped)");
            Ok(())
        }
        ["kill", run_id, rest @ ..] => {
            let db = option(rest, "--db").map_or_else(home::log_path, PathBuf::from);
            let agent = positional(rest, &["--db"]).first().copied();
            let stopped = commonkernel::control::kill(&db, run_id, agent, "you")?;
            if stopped.is_empty() {
                println!("nothing running to stop");
            } else {
                println!("stopped {}", stopped.join(", "));
            }
            Ok(())
        }
        ["install", source] => {
            let p = commonkernel::package::install(source)?;
            println!(
                "installed {} {} → {}\nworkloads: {}",
                p.name,
                p.version,
                p.dir.display(),
                p.workloads().join(", ")
            );
            for (id, t) in p.templates()? {
                println!("swarm template {}/{id}: {}", p.name, t.name);
            }
            missing_keys(&p)
        }
        ["package", "list"] => {
            for p in commonkernel::package::installed()? {
                println!("{} {} · {}", p.name, p.version, p.description);
                println!("  workloads: {}", p.workloads().join(", "));
                for (id, t) in p.templates()? {
                    println!("  swarm template {}/{id}: {}", p.name, t.name);
                }
                missing_keys(&p)?;
            }
            Ok(())
        }
        ["keys", "set", role, reference, rest @ ..] => {
            let env_file = option(rest, "--env-file")
                .map(std::path::absolute)
                .transpose()?;
            commonkernel::credentials::bind(
                role,
                commonkernel::credentials::Binding {
                    reference: reference.to_string(),
                    env_file,
                },
            )?;
            println!("@{role} → {reference}");
            Ok(())
        }
        ["tools", "add", name, rest @ ..] => {
            // `--url`: an MCP server; `--api`: a raw HTTP API's base (requests pass through).
            let (url, is_api) = match (option(rest, "--url"), option(rest, "--api")) {
                (Some(u), _) => (u, false),
                (None, Some(a)) => (a, true),
                (None, None) => bail!("tools add needs --url <MCP URL> or --api <API base URL>"),
            };
            anyhow::ensure!(
                url.starts_with("http://")
                    || url.starts_with("https://")
                    || commonkernel::credentials::is_op(url),
                "--url is the server's http(s) URL, or an op:// reference to a 1Password field holding it"
            );
            let key = option(rest, "--key").map(String::from);
            if let Some(k) = &key {
                anyhow::ensure!(
                    !k.starts_with("sk-") && !k.contains("pat_") && k.len() < 120,
                    "that looks like a key itself; give where it is (a variable name with --env-file, op://…, or @role)"
                );
            }
            let list = |flag: &str| -> Vec<String> {
                option(rest, flag)
                    .map(|v| {
                        v.split(',')
                            .map(|t| t.trim().to_string())
                            .filter(|t| !t.is_empty())
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let mut r = commonkernel::service::registry()?;
            r.tools.insert(
                name.to_string(),
                commonkernel::service::Registered {
                    url: if commonkernel::credentials::is_op(url) || !is_api {
                        url.to_string()
                    } else {
                        String::new()
                    },
                    api: is_api.then(|| url.to_string()),
                    auth: option(rest, "--auth").map(String::from),
                    client: option(rest, "--client").map(String::from),
                    key,
                    env_file: option(rest, "--env-file")
                        .map(std::path::absolute)
                        .transpose()?,
                    reads: list("--reads"),
                    writes: list("--writes"),
                    strict: rest.contains(&"--strict"),
                    // `--header "Name: value"`, repeatable: sent with every request.
                    headers: rest
                        .windows(2)
                        .filter(|w| w[0] == "--header")
                        .map(|w| w[1].to_string())
                        .inspect(|h| {
                            if !h.contains(": ") {
                                eprintln!("--header wants `Name: value`, got `{h}`");
                            }
                        })
                        .collect(),
                },
            );
            commonkernel::service::save(&r)?;
            println!("{name} → {url} (grant it with --tools {name})");
            Ok(())
        }
        ["tools", "grant", run_id, name, rest @ ..] => {
            let db = option(rest, "--db").map_or_else(home::log_path, PathBuf::from);
            let to = option(rest, "--agent").unwrap_or("all");
            commonkernel::service::grant_request(&db, run_id, name, to)?;
            println!(
                "asked {run_id} to grant {name} to {to}; the run resolves the key and tells the agents"
            );
            Ok(())
        }
        ["tools", "bind", role, name] => {
            let mut r = commonkernel::service::registry()?;
            anyhow::ensure!(
                r.tools.contains_key(*name),
                "no service {name:?} registered (commonkernel tools list)"
            );
            r.roles.insert(role.to_string(), name.to_string());
            commonkernel::service::save(&r)?;
            println!("@{role} → {name}");
            Ok(())
        }
        ["tools", "remove", name] => {
            let mut r = commonkernel::service::registry()?;
            r.tools.remove(*name);
            r.roles.retain(|_, n| n != name);
            commonkernel::service::save(&r)?;
            println!("removed {name}");
            Ok(())
        }
        ["tools", "list"] | ["tools"] => {
            // Connections: possible, missing, given (also `c` on the projects screen).
            let log = SqliteLog::open(&home::log_path())?;
            for line in commonkernel::service::connections(&log)? {
                println!("{line}");
            }
            Ok(())
        }
        ["say", run_id, to, rest @ ..] => {
            // A note to a running (or finished: it's woken) agent, or to every agent of the run.
            let db = option(rest, "--db").map_or_else(home::log_path, PathBuf::from);
            let text = match (option(rest, "--file"), option(rest, "--text")) {
                (Some(f), _) => {
                    std::fs::read_to_string(f).with_context(|| format!("reading {f}"))?
                }
                (None, Some(t)) => t.to_string(),
                (None, None) => bail!("say needs --text \"…\" or --file <path>"),
            };
            let about = option(rest, "--about")
                .map(|a| a.parse::<i64>().context("--about is an action id"))
                .transpose()?;
            let id = commonkernel::message::say_about(&db, run_id, to, &text, about)?;
            println!(
                "note {id} to {to} in {run_id}; it reaches them at their next step (a finished agent is woken)"
            );
            Ok(())
        }
        ["actions", rest @ ..] => actions_cmd(rest),
        ["report", rest @ ..] => report_cmd(rest),
        // The digest is the workday's `day` report by another name: `digest communicated
        // example-publisher --text …` is `report day mark example-publisher communicated --text …`.
        ["digest", rest @ ..] => {
            let mut v: Vec<&str> = vec!["day"];
            match rest {
                [m @ ("communicated" | "check-on"), client, tail @ ..] => {
                    v.extend(["mark", client, m]);
                    v.extend(tail);
                }
                ["note", client, project, tail @ ..] => {
                    let page: &str = Box::leak(format!("{client} › {project}").into_boxed_str());
                    v.extend(["mark", page, "note"]);
                    v.extend(tail);
                }
                ["you", tail @ ..] => {
                    v.extend(["--page", "you"]);
                    v.extend(tail);
                }
                tail => v.extend(tail),
            }
            report_cmd(&v)
        }
        ["answer", id, text] => {
            let db = commonkernel::home::log_path();
            let id: i64 = id.parse().context("a question id is a number")?;
            let w = commonkernel::service::decide(&db, id, true, text)?;
            if w.service != "you" || w.tool != "ask" {
                println!(
                    "note: {id} is a write ({} {}), approved with your text as the note",
                    w.service, w.tool
                );
            }
            println!("answered {id} (asked by {}); the run delivers it", w.agent);
            if w.run_ended {
                println!("warning: that run has ended, so nothing will deliver it");
            }
            Ok(())
        }
        ["keys", "list"] => {
            for (role, b) in commonkernel::credentials::bindings()? {
                match b.env_file {
                    Some(f) => println!("@{role} → {} in {}", b.reference, f.display()),
                    None => println!("@{role} → {}", b.reference),
                }
            }
            Ok(())
        }
        ["formats", "fetch"] => commonkernel::formats::fetch(),
        ["-h" | "--help" | "help"] => {
            println!("{USAGE}");
            Ok(())
        }
        _ => bail!("{USAGE}"),
    }
}

/// Start the run in a process of its own (a new session, output to `runs/<id>.out`), then
/// open the cockpit on it as a viewer (quitting the viewer leaves the run going), unless
/// `--foreground` or `--no-cockpit` asks for this process, or stdout isn't a terminal (a
/// script wants the run here). `--detach` starts it and returns without the viewer. Robert,
/// 2026-10-26/27: the full interface is two columns, this chat and the TUI; a run that lived
/// inside a TUI window died with it, and `run` should still show the cockpit.
/// Returns Some(result) when the run was started elsewhere.
fn detach(run_args: &[String]) -> Result<Option<Result<()>>> {
    use std::io::IsTerminal;
    use std::os::unix::process::CommandExt;
    let end = run_args
        .iter()
        .position(|a| a == "--")
        .unwrap_or(run_args.len());
    let asks_here = run_args[..end]
        .iter()
        .any(|a| a == "--foreground" || a == "--no-cockpit" || a == "--run-id");
    if asks_here || !std::io::stdout().is_terminal() {
        return Ok(None);
    }
    let (run_args, detach_only) = without_flag(run_args.to_vec(), "--detach");
    let run_args = &run_args[..];
    let end = run_args
        .iter()
        .position(|a| a == "--")
        .unwrap_or(run_args.len());
    let run_id = run::new_run_id();
    let out_path = home::dir().join("runs").join(format!("{run_id}.out"));
    std::fs::create_dir_all(out_path.parent().expect("has a folder"))?;
    let out = std::fs::File::create(&out_path)?;
    let err = out.try_clone()?;
    let exe = std::env::current_exe().context("this program's path")?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("run");
    cmd.args(&run_args[..end]);
    cmd.args(["--no-cockpit", "--run-id", &run_id]);
    cmd.args(&run_args[end..]);
    cmd.stdin(std::process::Stdio::null())
        .stdout(out)
        .stderr(err);
    // SAFETY: setsid in the child before exec: its own session, so closing this terminal
    // doesn't end it.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = cmd.spawn().context("starting the run in the background")?;
    if detach_only {
        println!(
            "{run_id} started in the background (pid {}, output in {})\nwatch it: commonkernel (Enter on the run) · what waits for you: commonkernel actions · end the day: commonkernel close {run_id} · stop it: commonkernel kill {run_id}",
            child.id(),
            out_path.display()
        );
        return Ok(Some(Ok(())));
    }
    // Show the start as it happens (keys resolving, the image, what's left out), then ask.
    // Watch the log the run writes (`--db`), not necessarily the default one.
    let db = run_args[..end]
        .windows(2)
        .find(|w| w[0] == "--db")
        .map_or_else(home::log_path, |w| PathBuf::from(&w[1]));
    if !watch_start(&run_id, &mut child, &out_path, &db)? {
        return Ok(Some(Ok(())));
    }
    print!("Open the cockpit? [Y/n] ");
    use std::io::Write;
    std::io::stdout().flush()?;
    let mut answer = String::new();
    let read = std::io::stdin().read_line(&mut answer)?;
    // No answer at all (stdin closed): nobody is there to watch; leave it running.
    if read == 0 || answer.trim().eq_ignore_ascii_case("n") {
        println!(
            "running in the background · commonkernel (Enter on the run) · commonkernel actions · commonkernel close {run_id} · commonkernel kill {run_id}"
        );
        return Ok(Some(Ok(())));
    }
    // The cockpit as a viewer on the new run: the run is the child's; q here leaves it going.
    let path = home::log_path();
    let log = SqliteLog::open(&path)?;
    let recipes = Recipe::all().unwrap_or_default();
    let mut app = tui::App::with_recipes(
        path.display().to_string(),
        Box::new(log),
        &recipes,
        &commonkernel::catalog::declared_projects(),
    )?;
    app.open_cockpit(&run_id);
    Ok(Some(tui::run(app)))
}

/// The run's start, shown in the terminal as it happens (Robert, 2026-10-27: "nothing
/// happens until the op popup"): a spinner, each key as it resolves (from the run's
/// `credential` events), connections left out, the image build and other lines the run
/// prints, until its first agent is running (true) or its process has died (false, with
/// the reason).
fn watch_start(
    run_id: &str,
    child: &mut std::process::Child,
    out_path: &Path,
    db: &Path,
) -> Result<bool> {
    use commonkernel::event::Event;
    use commonkernel::log::LogReader;
    use std::io::Write;
    let frames = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    let registry = commonkernel::service::registry().unwrap_or_default();
    // Which connection a key reference belongs to, so "op-item://…" reads as "linear".
    let name_of = |reference: &str| -> String {
        registry
            .tools
            .iter()
            .find(|(_, r)| {
                r.key
                    .as_deref()
                    .is_some_and(|k| reference.ends_with(k) || k.ends_with(reference))
            })
            .map(|(n, _)| n.clone())
            .unwrap_or_else(|| {
                if reference.contains("DEEPSEEK") || reference.contains("Deepseek") {
                    "model".into()
                } else if reference.contains("nthropic") {
                    "anthropic".into()
                } else if reference.contains("avily") {
                    "search".into()
                } else {
                    reference
                        .rsplit('/')
                        .next()
                        .unwrap_or(reference)
                        .to_string()
                }
            })
    };
    let log = SqliteLog::open(db)?;
    let mut out = std::io::stdout();
    let mut last_line = String::new();
    let mut tick = 0usize;
    let started = std::time::Instant::now();
    loop {
        let events = log.events_lean(run_id).unwrap_or_default();
        let mut keys: Vec<String> = vec![];
        let mut left_out: Vec<String> = vec![];
        let mut live = false;
        for r in &events {
            match &r.event {
                Event::Credential { reference, .. } => {
                    let n = name_of(reference);
                    if !keys.contains(&n) {
                        keys.push(n);
                    }
                }
                Event::ServiceGranted {
                    service, ok: false, ..
                } => left_out.push(format!(
                    "{service} ({})",
                    String::from_utf8_lossy(&r.raw)
                        .trim_start_matches("left out of the run at start: ")
                        .lines()
                        .next()
                        .unwrap_or_default()
                )),
                Event::ContainerRun { .. } => live = true,
                _ => {}
            }
        }
        // The run's own last line (image build, adopted items, …).
        if let Ok(text) = std::fs::read_to_string(out_path)
            && let Some(l) = text.lines().rev().find(|l| !l.trim().is_empty())
        {
            last_line = l.chars().take(90).collect();
        }
        let status = if live {
            "live: the first agent is running".to_string()
        } else if keys.is_empty() {
            "resolving keys (1Password may ask you to approve)…".to_string()
        } else {
            format!("keys: {}", keys.join(" ✓ ") + " ✓")
        };
        print!(
            "\r\x1b[2K{} {run_id} · {status}{}",
            frames[tick % frames.len()],
            if last_line.is_empty() || live {
                String::new()
            } else {
                format!(" · {last_line}")
            }
        );
        out.flush()?;
        if live {
            println!();
            for l in &left_out {
                println!("  left out of this run: {l}");
            }
            println!(
                "  commonkernel actions · commonkernel close {run_id} · commonkernel kill {run_id} · output in {}",
                out_path.display()
            );
            return Ok(true);
        }
        if let Some(status) = child.try_wait()? {
            println!();
            let text = std::fs::read_to_string(out_path).unwrap_or_default();
            let tail: Vec<&str> = text
                .lines()
                .rev()
                .take(6)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            anyhow::bail!(
                "the run ended before its first agent started ({status}):\n  {}",
                tail.join("\n  ")
            );
        }
        if started.elapsed() > Duration::from_secs(600) {
            println!();
            anyhow::bail!(
                "still not live after 10 minutes; see {}",
                out_path.display()
            );
        }
        tick += 1;
        std::thread::sleep(Duration::from_millis(150));
    }
}

/// `args` without `flag` (before any `--`), and whether it was there. (It used to say
/// "absent", so `--detach` was read backwards: every start printed the background note
/// and nobody watched it; 2026-10-27.)
fn without_flag(args: Vec<String>, flag: &str) -> (Vec<String>, bool) {
    let end = args.iter().position(|a| a == "--").unwrap_or(args.len());
    let found = args[..end].iter().any(|a| a == flag);
    let kept = args
        .iter()
        .enumerate()
        .filter(|(i, a)| *i >= end || *a != flag)
        .map(|(_, a)| a.clone())
        .collect();
    (kept, found)
}

/// Run, with the cockpit when this is an interactive terminal (and not `--no-cockpit`): the
/// run works in the background of this process; everything it prints goes to
/// `~/.commonkernel/runs/<run>.out`; the cockpit draws on the terminal. Leaving the cockpit
/// waits for the run to finish (quitting while it's live asks to stop it first), then prints
/// the end of its output.
fn start_run(mut opts: RunOptions, cockpit: bool) -> Result<()> {
    use std::io::IsTerminal;
    use std::os::fd::AsRawFd;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    if !cockpit || !std::io::stdout().is_terminal() || !std::io::stdin().is_terminal() {
        return run::run(opts);
    }
    let run_id = run::new_run_id();
    opts.run_id = Some(run_id.clone());
    let db = opts.db.clone();
    if let Some(dir) = db.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)?;
    }
    let tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .context("opening the terminal for the cockpit (use --no-cockpit)")?;
    let out_path = home::dir().join("runs").join(format!("{run_id}.out"));
    std::fs::create_dir_all(out_path.parent().expect("has a folder"))?;
    let out = std::fs::File::create(&out_path)?;
    // SAFETY: plain file-descriptor duplication on this process's own stdout/stderr; the
    // originals are kept and put back below.
    let saved = unsafe { (libc::dup(1), libc::dup(2)) };
    unsafe {
        libc::dup2(out.as_raw_fd(), 1);
        libc::dup2(out.as_raw_fd(), 2);
    }
    let done = Arc::new(AtomicBool::new(false));
    let failed: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
    let (finished, why) = (done.clone(), failed.clone());
    let worker = std::thread::spawn(move || {
        let r = run::run(opts);
        if let Err(e) = &r {
            eprintln!("run failed: {e:#}");
            *why.lock().unwrap() = Some(format!("{e:#}"));
        }
        finished.store(true, Ordering::SeqCst);
        r
    });
    let ui = (|| -> Result<()> {
        let log = SqliteLog::open(&db)?;
        let recipes = Recipe::all().unwrap_or_default();
        let mut app = tui::App::with_recipes(
            db.display().to_string(),
            Box::new(log),
            &recipes,
            &commonkernel::catalog::declared_projects(),
        )?;
        app.open_cockpit(&run_id);
        app.own_run = Some((run_id.clone(), done));
        app.own_run_error = Some(failed);
        tui::run_on_tty(app, tty)
    })();
    let result = worker
        .join()
        .unwrap_or_else(|_| Err(anyhow::anyhow!("the run panicked")));
    unsafe {
        libc::dup2(saved.0, 1);
        libc::dup2(saved.1, 2);
        libc::close(saved.0);
        libc::close(saved.1);
    }
    let text = std::fs::read_to_string(&out_path).unwrap_or_default();
    let tail: Vec<&str> = text.lines().rev().take(12).collect();
    for line in tail.iter().rev() {
        println!("{line}");
    }
    println!("full output: {}", out_path.display());
    ui?;
    result
}

/// The value after `--name` in `args`, if present.
fn option<'a>(args: &[&'a str], name: &str) -> Option<&'a str> {
    let i = args.iter().position(|a| *a == name)?;
    args.get(i + 1).copied()
}

/// Arguments that are neither flags nor the values of `with_values` flags.
fn positional<'a>(args: &[&'a str], with_values: &[&str]) -> Vec<&'a str> {
    let mut out = vec![];
    let mut skip = false;
    for a in args {
        if skip {
            skip = false;
        } else if with_values.contains(a) {
            skip = true;
        } else if !a.starts_with("--") {
            out.push(*a);
        }
    }
    out
}

/// `knowledge [list] --project p`, `knowledge read <doc> --project p`,
/// `knowledge add <file.md> --project p [--kind k] [--slug s] [--for a,b]`,
/// `knowledge proposals [--project p]`,
/// `knowledge show <id>`, `knowledge approve <id> [--note t]`, `knowledge reject <id> --reason t`.
fn knowledge_cmd(rest: &[&str]) -> Result<()> {
    use commonkernel::knowledge;
    let db = option(rest, "--db").map_or_else(home::log_path, PathBuf::from);
    let project = option(rest, "--project");
    let words = positional(
        rest,
        &[
            "--db",
            "--project",
            "--note",
            "--reason",
            "--kind",
            "--slug",
            "--for",
        ],
    );
    match words.as_slice() {
        [] | ["list"] => {
            let project = project.context("which project: --project \"<project>\"")?;
            let reply = commonkernel::cortex::Cortex::new(project, false)
                .call("kb_list", serde_json::json!({}))?;
            let docs: Vec<serde_json::Value> =
                serde_json::from_str(&reply.text).with_context(|| reply.text.clone())?;
            if docs.is_empty() {
                println!(
                    "{project}: no documents yet (commonkernel knowledge add <file.md> --project …)"
                );
            }
            for d in docs {
                println!(
                    "  {:<40} v{:<3} {}",
                    d["slug"].as_str().unwrap_or_default(),
                    d["version"],
                    d["title"].as_str().unwrap_or_default()
                );
            }
            Ok(())
        }
        ["read", doc] => {
            let project = project.context("which project: --project \"<project>\"")?;
            let reply = commonkernel::cortex::Cortex::new(project, false)
                .call("kb_read", serde_json::json!({"slug": doc}))?;
            let d: serde_json::Value =
                serde_json::from_str(&reply.text).with_context(|| reply.text.clone())?;
            println!(
                "{} ({}, v{})\n\n{}",
                d["slug"].as_str().unwrap_or_default(),
                d["doc_type"].as_str().unwrap_or_default(),
                d["version"],
                d["content"].as_str().unwrap_or_default()
            );
            Ok(())
        }
        ["archive", doc] => {
            // Taken out of every brief; its history stays, and adding it again restores it.
            let project = project.context("which project: --project \"<project>\"")?;
            let reply = commonkernel::cortex::Cortex::new(project, false)
                .call("kb_archive", serde_json::json!({"slug": doc}))?;
            if reply.is_error {
                bail!("{}", reply.text);
            }
            println!("{}", reply.text);
            Ok(())
        }
        ["add", file] => {
            let project = project.context("which project: --project \"<project>\"")?;
            let for_agents: Vec<String> = option(rest, "--for")
                .map(|f| {
                    f.split(',')
                        .map(|a| a.trim().to_string())
                        .filter(|a| !a.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let said = knowledge::add(
                project,
                Path::new(file),
                option(rest, "--slug"),
                option(rest, "--kind").unwrap_or("knowledge"),
                &for_agents,
            )?;
            println!("{said}");
            Ok(())
        }
        ["proposals"] => {
            let log = SqliteLog::open_existing(&db)?;
            let waiting = knowledge::pending(&log, project)?;
            if waiting.is_empty() {
                println!("no proposals waiting");
            }
            for p in waiting {
                println!(
                    "{}  {} › {} {} · by {} in {}\n     why: {}\n     {}",
                    p.id,
                    p.project,
                    p.change,
                    p.doc,
                    p.agent,
                    p.run_id,
                    p.reason,
                    p.text.lines().next().unwrap_or_default()
                );
            }
            Ok(())
        }
        ["show", id] => {
            let log = SqliteLog::open_existing(&db)?;
            let id: i64 = id.parse().context("a proposal id is a number")?;
            let p = knowledge::pending(&log, None)?
                .into_iter()
                .find(|p| p.id == id)
                .with_context(|| format!("no pending proposal {id}"))?;
            println!(
                "{} › {} {} · by {} in {}\nwhy: {}\n\n{}",
                p.project, p.change, p.doc, p.agent, p.run_id, p.reason, p.text
            );
            Ok(())
        }
        ["approve", id] => {
            let id: i64 = id.parse().context("a proposal id is a number")?;
            let v = knowledge::decide(&db, id, true, option(rest, "--note").unwrap_or_default())?;
            println!(
                "approved {id}: the document is now version {}",
                v.unwrap_or_default()
            );
            Ok(())
        }
        ["reject", id] => {
            let id: i64 = id.parse().context("a proposal id is a number")?;
            let reason = option(rest, "--reason")
                .context("reject needs --reason \"…\" (it's kept as a lesson)")?;
            knowledge::decide(&db, id, false, reason)?;
            println!("rejected {id}");
            Ok(())
        }
        _ => bail!("{USAGE}"),
    }
}

/// Say which of a package's key and service roles aren't bound on this machine yet.
fn missing_keys(p: &commonkernel::package::Package) -> Result<()> {
    let bound = commonkernel::credentials::bindings()?;
    for (role, what) in &p.needs.keys {
        if !bound.contains_key(role) {
            println!("  needs @{role} ({what}): commonkernel keys set {role} <reference>");
        }
    }
    let services = commonkernel::service::registry()?;
    for (role, what) in &p.needs.tools {
        if !services.roles.contains_key(role) {
            println!("  needs service @{role} ({what}): commonkernel tools bind {role} <name>");
        }
    }
    Ok(())
}

/// `actions [--run id]`, `actions approve <id> [--note t]`, `actions reject <id> --reason t`,
/// `actions approve-all [--run id]`: the writes agents asked for that wait for you.
/// `commonkernel report [<name>] [--project P] [--at YYYY-MM-DD] [--page <page>]`: a package's
/// report over the project's facts, printed; `report [<name>] mark <page> <mark> --text "…"`:
/// one of its marks, written as you. `digest` is the workday's `day` report by another name.
fn report_cmd(rest: &[&str]) -> Result<()> {
    use commonkernel::report;
    let db = option(rest, "--db").map_or_else(home::log_path, PathBuf::from);
    let log = SqliteLog::open_existing(&db)?;
    let project = match option(rest, "--project") {
        Some(p) => p.to_string(),
        None => latest_project(&log)?,
    };
    let at = match option(rest, "--at").or(option(rest, "--day")) {
        Some(d) => {
            chrono::NaiveDate::parse_from_str(d, "%Y-%m-%d").context("--at is YYYY-MM-DD")?
        }
        None => report::today(),
    };
    let words = positional(
        rest,
        &["--db", "--project", "--at", "--day", "--page", "--text"],
    );
    let (name, words): (Option<&str>, &[&str]) = match words.as_slice() {
        ["mark", rest @ ..] => (None, rest),
        [n, "mark", rest @ ..] => (Some(n), rest),
        [n] => (Some(n), &[]),
        [] => (None, &[]),
        other => {
            bail!("report [<name>] | report [<name>] mark <page> <mark> --text …; got {other:?}")
        }
    };
    let (package, name, spec) = report::find(&project, name)?;
    let rendered = report::render(&log, &package, &name, &spec, &project, at)?;
    match words {
        [] => {
            println!("{}", rendered.title);
            let only = option(rest, "--page");
            for p in &rendered.pages {
                if only.is_some_and(|o| o != p.name) {
                    continue;
                }
                println!("\n{}", p.text.trim_end());
            }
            Ok(())
        }
        [page, mark] => {
            drop(log);
            let m = rendered
                .marks_on(page)
                .find(|m| m.name == *mark)
                .cloned()
                .with_context(|| {
                    format!(
                        "no mark {mark:?} on page {page:?} (pages: {}; marks: {})",
                        rendered
                            .pages
                            .iter()
                            .map(|p| p.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", "),
                        rendered
                            .marks
                            .iter()
                            .map(|m| m.name.as_str())
                            .collect::<std::collections::BTreeSet<_>>()
                            .into_iter()
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                })?;
            let text = option(rest, "--text").context("say it with --text \"…\"")?;
            println!("{}", report::mark(&db, &project, &m, text)?);
            Ok(())
        }
        other => bail!("report mark <page> <mark> --text …; got {other:?}"),
    }
}

/// The project of the most recent filed run: what `report` shows by default.
fn latest_project(log: &SqliteLog) -> Result<String> {
    use commonkernel::event::Event;
    use commonkernel::log::LogReader;
    log.events_of_kinds(&["run.filed"])?
        .into_iter()
        .rev()
        .find_map(|r| match r.event {
            Event::RunFiled { project, .. } => Some(project),
            _ => None,
        })
        .context("no filed run yet: give --project")
}

fn actions_cmd(rest: &[&str]) -> Result<()> {
    use commonkernel::service;
    let db = option(rest, "--db").map_or_else(home::log_path, PathBuf::from);
    let run = option(rest, "--run");
    let words = positional(rest, &["--db", "--run", "--note", "--reason"]);
    let show = |w: &service::Waiting| {
        println!(
            "{}  {} › {} {} · by {}{}\n     {}{}",
            w.id,
            w.run_id,
            w.service,
            w.tool,
            w.agent,
            match (&w.carried_by, w.run_ended) {
                (Some(c), false) => format!(" · taken over by {c}"),
                (Some(c), true) => format!(
                    " · taken over by {c}, which has ended: the next run of the swarm takes it"
                ),
                (None, true) =>
                    " · THE RUN HAS ENDED (or its process is gone): a decision now waits for the next run of the swarm, which carries it out".to_string(),
                (None, false) => String::new(),
            },
            w.args.chars().take(400).collect::<String>(),
            if w.reviews.is_empty() {
                String::new()
            } else {
                format!("\n     reviews: {}", w.reviews.join("; "))
            }
        );
        for line in &w.thread {
            println!("     {line}");
        }
    };
    match words.as_slice() {
        [] | ["list"] => {
            let log = SqliteLog::open_existing(&db)?;
            let waiting = service::waiting(&log, run)?;
            let (yours, theirs): (Vec<_>, Vec<_>) =
                waiting.iter().partition(|w| w.recheck.is_none());
            if yours.is_empty() {
                println!("no actions waiting for you");
            }
            for w in &yours {
                show(w);
            }
            // Writes their agents still have to re-check: shown so nothing is hidden, apart
            // so they aren't mistaken for decisions to make (reject still works).
            if !theirs.is_empty() {
                println!(
                    "\n{} held back for the agent's re-check (not yours yet; the agent confirms or withdraws each):",
                    theirs.len()
                );
                for w in &theirs {
                    show(w);
                    println!("     ⟲ {}", w.recheck.as_deref().unwrap_or_default());
                }
            }
            Ok(())
        }
        ["approve", id] => {
            let id: i64 = id.parse().context("an action id is a number")?;
            let w = service::decide(&db, id, true, option(rest, "--note").unwrap_or_default())?;
            println!(
                "approved {id} ({} {}); the run makes the call",
                w.service, w.tool
            );
            if w.run_ended {
                println!("warning: that run has ended, so nothing will make it");
            }
            Ok(())
        }
        ["reject", id] => {
            let id: i64 = id.parse().context("an action id is a number")?;
            let reason = option(rest, "--reason")
                .context("reject needs --reason \"…\" (the agent reads it)")?;
            service::decide(&db, id, false, reason)?;
            println!("rejected {id}");
            Ok(())
        }
        ["approve-all"] => {
            let log = SqliteLog::open_existing(&db)?;
            let waiting = service::waiting(&log, run)?;
            drop(log);
            for w in waiting.iter().filter(|w| w.recheck.is_none()) {
                service::decide(&db, w.id, true, "approved all")?;
                println!("approved {} ({} {})", w.id, w.service, w.tool);
            }
            if waiting.is_empty() {
                println!("no actions waiting");
            }
            Ok(())
        }
        _ => bail!("{USAGE}"),
    }
}

/// `swarm add "<name>" --project "<p>" [--from <package>/<template>] [run options]`: start
/// from a template's options if given, add yours, check they parse, make paths absolute, save.
fn swarm_add(name: &str, rest: &[&str]) -> Result<()> {
    let project = option(rest, "--project").context("swarm add needs --project \"<name>\"")?;
    let mut run_args = match option(rest, "--from") {
        Some(id) => commonkernel::package::template(id)?.run_args,
        None => vec![],
    };
    let mut it = rest.iter();
    while let Some(a) = it.next() {
        match *a {
            "--project" | "--from" => {
                it.next();
            }
            "--swarm" => bail!("the swarm's name is the one after `swarm add`"),
            "--env-file" | "--db" => {
                let v = it.next().with_context(|| format!("{a} needs a value"))?;
                run_args.push(a.to_string());
                run_args.push(std::path::absolute(v)?.display().to_string());
            }
            other => run_args.push(other.to_string()),
        }
    }
    parse_run(&run_args).context("these run options don't parse")?;
    let recipe = Recipe {
        name: name.to_string(),
        project: project.to_string(),
        run_args,
    };
    let path = recipe.save()?;
    println!(
        "saved {} › {} to {}\nrun it: commonkernel run \"{}\"",
        recipe.project,
        recipe.name,
        path.display(),
        recipe.name
    );
    Ok(())
}

/// `import <db> [--project p] [--swarm s]`: copy every run not already here, filed.
fn import(from: &Path, rest: &[&str]) -> Result<()> {
    let source = SqliteLog::open_existing(from)?;
    std::fs::create_dir_all(home::dir())?;
    let target_path = option(rest, "--db").map_or_else(home::log_path, PathBuf::from);
    let target = SqliteLog::open(&target_path)?;
    let project = option(rest, "--project");
    let swarm = option(rest, "--swarm");
    // Each run's config, to name its swarm when none is given.
    let configs: std::collections::HashMap<String, String> = source
        .events_of_kinds(&["run.config"])?
        .into_iter()
        .filter_map(|r| match r.event {
            Event::RunConfig(c) => Some((
                r.run_id,
                match &c.swarm {
                    Some(sw) => format!("{} · {}", sw.workload, sw.split),
                    None => c.command.first().cloned().unwrap_or_default(),
                },
            )),
            _ => None,
        })
        .collect();
    for run in source.runs()? {
        let n = target.import_run(&source, &run.run_id)?;
        if n == 0 {
            println!("{} already in {}", run.run_id, target_path.display());
            continue;
        }
        let filed = match (project, swarm) {
            (Some(p), Some(s)) => Some((p.to_string(), s.to_string())),
            (Some(p), None) => Some((
                p.to_string(),
                configs
                    .get(&run.run_id)
                    .cloned()
                    .unwrap_or_else(|| commonkernel::catalog::UNFILED_SWARM.into()),
            )),
            _ => None,
        };
        let note = match filed {
            Some((p, s)) => {
                let e = Event::RunFiled {
                    project: p,
                    swarm: s,
                };
                let raw = format!("{} (imported from {})", e.summary(), from.display());
                let now = commonkernel::recorder::now_wall_ns();
                let note = e.summary();
                target.append(commonkernel::log::NewRecord {
                    ts_ns: (now - run.started_wall_ns).max(0) as u64,
                    wall_ns: now,
                    run_id: &run.run_id,
                    actor: "import",
                    event: e,
                    raw: raw.as_bytes(),
                    caused_by: None,
                })?;
                format!("filed under {note}")
            }
            None => "unfiled".to_string(),
        };
        println!("{} → {} events, {note}", run.run_id, n);
    }
    Ok(())
}

/// Options up to `--`, then the command.
fn parse_run(args: &[String]) -> Result<RunOptions> {
    let mut o = RunOptions::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().with_context(|| format!("{a} needs a value"));
        match a.as_str() {
            "--" => break,
            "--runtime" => {
                commonkernel::runtime_spec::RuntimeSpec::load(Path::new(value()?))?
                    .apply(&mut o)?;
            }
            "--project" => {
                let p = value()?.clone();
                let s = o
                    .filed
                    .take()
                    .map(|f| f.1)
                    .unwrap_or_else(|| commonkernel::catalog::UNFILED_SWARM.into());
                o.filed = Some((p, s));
            }
            "--swarm" => {
                let s = value()?.clone();
                let p = o
                    .filed
                    .take()
                    .map(|f| f.0)
                    .unwrap_or_else(|| commonkernel::catalog::UNFILED_PROJECT.into());
                o.filed = Some((p, s));
            }
            "--db" => o.db = value()?.into(),
            "--name" => o.name = Some(value()?.clone()),
            "--agent-held" => o.mode = KeyMode::AgentHeld,
            "--key" => o.key = value()?.clone(),
            "--env-file" => o.env_file = value()?.into(),
            // Exact: the decimal as typed, in picodollars (no float on the way).
            "--cap-usd" => {
                o.cap = commonkernel::pricing::money::scaled(value()?, 12)
                    .filter(|(_, exact)| *exact)
                    .map(|(p, _)| p)
                    .context("--cap-usd must be a dollar amount like 5 or 0.25")?
            }
            "--port" => o.port = value()?.parse().context("--port")?,
            "--upstream" => o.upstream = value()?.clone(),
            "--agents" => o.agents = value()?.parse().context("--agents")?,
            "--workload" => o.workload = Some(value()?.clone()),
            "--split" => o.split = commonkernel::workload::Split::parse(value()?)?,
            "--seed" => o.seed = value()?.parse().context("--seed")?,
            "--search-key" => o.search_key = Some(value()?.clone()),
            "--surface" => o.surfaces.push(value()?.clone()),
            "--fetch" => o.fetch = true,
            "--deliverable" => o.deliverable = Some(value()?.clone()),
            "--task-note" => o.task_note = Some(value()?.clone()),
            "--knowledge" => o.knowledge = Some(value()?.clone()),
            "--knowledge-from" => o.knowledge_from = Some(value()?.clone()),
            "--messages" => o.messages = true,
            "--input-git" => o.inputs.push(value()?.clone()),
            "--model" => o.model = Some(value()?.clone()),
            "--provider" => o.providers.push(value()?.clone()),
            "--tools" => o.tools.push(value()?.clone()),
            "--shell" => o.shell = true,
            "--approve" => o.approve = value()?.clone(),
            "--run-id" => o.run_id = Some(value()?.clone()),
            "--max-turns" => {
                o.max_turns = Some(value()?.parse().context("--max-turns is a number")?)
            }
            "--idle" => o.idle = Some(commonkernel::run::Idle::parse(value()?)?),
            "--knowledge-propose" => o.knowledge_propose = true,
            "--knowledge-approve" => match value()?.as_str() {
                "you" => o.knowledge_auto_approve = false,
                // Approving automatically means proposing is granted too.
                "auto" => {
                    o.knowledge_auto_approve = true;
                    o.knowledge_propose = true;
                }
                other => bail!("--knowledge-approve is you or auto, not {other:?}"),
            },
            "--spawn" => o.spawn = value()?.parse().context("--spawn <how many in all>")?,
            "--budget-usd" => {
                o.budget = Some(
                    commonkernel::pricing::money::scaled(value()?, 12)
                        .filter(|(_, exact)| *exact)
                        .map(|(p, _)| p)
                        .context("--budget-usd must be a dollar amount like 0.5")?,
                )
            }
            "--search-cache" => {
                o.search_cache = match value()?.as_str() {
                    "shared" => true,
                    "none" => false,
                    other => bail!("--search-cache must be shared or none, not {other:?}"),
                }
            }
            "--search-upstream" => o.search_upstream = value()?.clone(),
            other => bail!("unknown option {other}\n\n{USAGE}"),
        }
    }
    o.argv = it.cloned().collect();
    if let Some(spec) = &o.runtime_spec {
        spec.resolved(&o)?;
    }
    Ok(o)
}

#[cfg(test)]
mod runtime_tests {
    use super::*;

    #[test]
    fn runtime_options_follow_command_line_order_and_preserve_local_settings() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("runtime.json");
        let mut spec = commonkernel::runtime_spec::RuntimeSpec::template();
        spec.granules.max_turns = Some(4);
        std::fs::write(&file, serde_json::to_vec(&spec).unwrap()).unwrap();
        let args = [
            "--max-turns",
            "2",
            "--key",
            "@model",
            "--runtime",
            file.to_str().unwrap(),
            "--max-turns",
            "7",
            "--",
            "ck-agent",
            "task",
        ]
        .map(String::from);
        let opts = parse_run(&args).unwrap();
        assert_eq!(opts.max_turns, Some(7));
        assert_eq!(opts.key, "@model");
        assert_eq!(
            opts.runtime_spec
                .as_ref()
                .unwrap()
                .resolved(&opts)
                .unwrap()
                .granules
                .max_turns,
            Some(7)
        );
    }
}
