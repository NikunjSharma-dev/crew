//! crew: many agents, one repo, clean history.
mod agents;
mod core;
mod fleet;
mod identity;
mod roles;
mod rules;

use crate::core::{now, Repo, Res};
use crate::fleet::{tell, Fleet};
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::path::Path;
use std::process::Command;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const OWN: &[(&str, &str)] = &[
    ("next", "where you are and what to do next"), ("snap", "back up all uncommitted work"), ("snaps", "list snapshots"),
    ("changes", "what changed since a snapshot"), ("rewind", "go back to a snapshot"), ("undo", "go back to the last different state"),
    ("save", "stage everything and commit, with a secret check"), ("check", "would merging this branch conflict?"),
    ("join", "register this worktree as a session"), ("claim", "claim files before editing"), ("release", "give up your claims"),
    ("board", "who is editing what"), ("news", "what other sessions did"), ("wait", "block until files are free, or work lands"),
    ("sync", "get new work from main"), ("land", "one commit on main, then notify everyone"), ("tidy", "drop old snapshots"),
    ("setup", "set up this repo for coding agents"), ("guard", "used by the pre-commit hook"),
    ("agent-hook", "used by coding agents"), ("mcp", "run the MCP server"),
    ("key", "show this machine's public key"), ("trust", "accept messages signed by a key"),
    ("untrust", "stop accepting a key"), ("who", "list trusted and unknown keys"),
    ("break", "remove someone else's claim (a person only)"), ("guard-push", "used by the pre-push hook"),
    ("owner", "set who manages members"), ("member", "add or remove a member"),
];
const RISKY: &[&str] = &["reset", "checkout", "restore", "switch", "clean", "rebase", "merge", "pull", "stash", "rm",
    "revert", "am", "apply", "cherry-pick", "read-tree", "checkout-index", "mv"];

/// Any other command is Git's. Run it unchanged, snapshotting first if it can lose work.
fn passthrough(argv: &[String]) -> i32 {
    let (mut i, mut place) = (0, std::path::PathBuf::from("."));
    while i < argv.len() && argv[i].starts_with('-') {
        let takes_value = ["-C", "-c", "--git-dir", "--work-tree", "--namespace"].contains(&argv[i].as_str());
        if argv[i] == "-C" {
            if let Some(v) = argv.get(i + 1) {
                place.push(v);
            }
        }
        i += if takes_value { 2 } else { 1 };
    }
    if argv.get(i).is_some_and(|c| RISKY.contains(&c.as_str())) {
        if let Ok(repo) = Repo::open(&place) {
            if let Err(e) = repo.snapshot(&format!("git {}", argv[i..].join(" ")), false) {
                eprintln!("crew: warning, no snapshot taken: {e}");
            }
        }
    }
    let mut git = Command::new("git");
    git.args(argv);
    #[cfg(unix)]
    {
        let e = std::os::unix::process::CommandExt::exec(&mut git); // only returns on failure
        eprintln!("crew: cannot run git: {e}");
        127
    }
    #[cfg(not(unix))]
    git.status().map(|s| s.code().unwrap_or(1)).unwrap_or(127)
}

struct Args {
    cmd: String,
    pos: Vec<String>,
    opts: Value,
}

fn parse(argv: &[String]) -> Res<Args> {
    let cmd = argv[0].clone();
    let (mut pos, mut opts, mut i, mut literal) = (vec![], json!({}), 1, false);
    while i < argv.len() {
        let a = argv[i].as_str();
        if literal || !a.starts_with('-') || a == "-" {
            pos.push(a.to_string());
        } else {
            let (name, inline) = a.split_once('=').map_or((a, None), |(n, v)| (n, Some(v)));
            let allowed = |c: &[&str]| c.contains(&cmd.as_str());
            match name {
                "--" => literal = true,
                "--json" => opts["json"] = json!(true),
                "-p" | "--patch" if allowed(&["changes"]) => opts["patch"] = json!(true),
                "--files-only" if allowed(&["rewind", "undo"]) => opts["files_only"] = json!(true),
                "--allow-secrets" if allowed(&["save"]) => opts["allow_secrets"] = json!(true),
                "--task" | "--timeout" | "--keep" | "--role" | "--paths" if allowed(match name { "--task" => &["claim"], "--timeout" => &["wait"], "--keep" => &["tidy"], _ => &["member"] }) => {
                    let v = match inline {
                        Some(v) => v.to_string(),
                        None => {
                            i += 1;
                            argv.get(i).ok_or(format!("{name} needs a value"))?.clone()
                        }
                    };
                    opts[&name[2..]] = if ["--task", "--role", "--paths"].contains(&name) { json!(v) } else { json!(v.parse::<u64>().map_err(|_| format!("{name} needs a number"))?) };
                }
                _ => return Err(format!("unknown option {a}")),
            }
        }
        i += 1;
    }
    let (min, max) = match cmd.as_str() {
        "snap" | "changes" | "join" => (0, 1),
        "rewind" | "save" | "check" | "land" | "untrust" => (1, 1),
        "trust" => (2, 2),
        "owner" => (0, 1),
        "member" => (2, 3),
        "claim" | "break" => (1, usize::MAX),
        "wait" | "setup" => (0, usize::MAX),
        _ => (0, 0),
    };
    if pos.len() < min || pos.len() > max {
        return Err(format!("wrong number of arguments for `crew {cmd}`"));
    }
    Ok(Args { cmd, pos, opts })
}

/// The operations shared by the command line and MCP. Names follow the MCP tools.
fn run(repo: &Repo, op: &str, a: &Value) -> Res<Value> {
    let f = Fleet { r: repo };
    let s = |k: &str| a[k].as_str();
    let flag = |k: &str| a[k].as_bool().unwrap_or(false);
    let need = |k: &str| a[k].as_str().ok_or_else(|| format!("missing {k}"));
    let paths = || -> Vec<String> {
        a["paths"].as_array().map(|v| v.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
    };
    match op {
        "join" => f.join(s("name")),
        "claim" => {
            let mut p = paths();
            if a["repo"].is_string() {
                p = p.iter().map(|x| repo.root.join(x).display().to_string()).collect();
            }
            if p.is_empty() {
                return Err("missing paths".into());
            }
            f.claim(&p, s("task").unwrap_or(""))
        }
        "release" => f.release(),
        "break" => f.break_claims(&paths()),
        "board" => f.board(),
        "news" => f.news().map(Value::from),
        "wait" => f.wait(&paths(), a["timeout"].as_u64().unwrap_or(1800)),
        "sync" => f.sync(),
        "land" => f.land(need("message")?),
        "status" => f.status(),
        "snap" => repo.snapshot(s("reason").unwrap_or("manual"), false),
        "log" => repo.snapshots().map(Value::from),
        "diff" => repo.diff(s("id"), flag("patch")).map(Value::from),
        "restore" => repo.restore(s("id"), flag("files_only")),
        "undo" => repo.undo(flag("files_only")),
        "save" => repo.save(need("message")?, flag("allow_secrets")),
        "check" => repo.conflicts(need("branch")?),
        "prune" => repo.prune(a["keep"].as_u64().unwrap_or(200) as usize),
        _ => Err(format!("unknown command {op}")),
    }
}

fn age(t: u64) -> String {
    let s = now().saturating_sub(t);
    for (size, unit) in [(86400, "d"), (3600, "h"), (60, "m")] {
        if s >= size {
            return format!("{}{unit} ago", s / size);
        }
    }
    format!("{s}s ago")
}

fn show(cmd: &str, r: &Value) {
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    let items = |v: &Value| -> Vec<String> { v.as_array().map(|a| a.iter().map(s).collect()).unwrap_or_default() };
    match cmd {
        "next" => {
            let op = r["operation"].as_str().map(|o| format!(", {o} in progress")).unwrap_or_default();
            println!("On {}{op}", r["branch"].as_str().unwrap_or("(no branch)"));
            if let Some(me) = r["session"].as_str() {
                println!("You are session {me}.");
            }
            for key in ["conflicts", "staged", "changed", "new"] {
                let v = items(&r[key]);
                if !v.is_empty() {
                    let more = if v.len() > 8 { format!(" (+{})", v.len() - 8) } else { String::new() };
                    println!("  {key}: {}{more}", v[..v.len().min(8)].join(", "));
                }
            }
            println!("Next: {}", s(&r["next"]));
        }
        "snaps" => {
            let v = r.as_array().cloned().unwrap_or_default();
            if v.is_empty() {
                println!("No snapshots yet.");
            }
            for (n, x) in v.iter().enumerate() {
                println!("{:>3}  {:>8}  {}  {}", n + 1, age(x["time"].as_u64().unwrap_or(0)), x["branch"].as_str().unwrap_or("-"), s(&x["reason"]));
            }
        }
        "snap" => {
            println!("{}", if r["new"] == true { "Snapshot saved." } else { "No change since the last snapshot." });
            if !items(&r["skipped"]).is_empty() {
                println!("Not backed up (over 50 MB): {}", items(&r["skipped"]).join(", "));
            }
        }
        "rewind" | "undo" => {
            let moved = if r["branch_moved"] == true { ", branch moved back" } else { "" };
            println!("Restored: {} written, {} removed{moved}.", r["written"], r["deleted"]);
            if let Some(n) = r["note"].as_str() {
                println!("{n}");
            }
            println!("To reverse this: crew rewind {}", s(&r["undo_with"]));
        }
        "save" => println!("Committed {} on {}.", s(&r["commit"]), s(&r["branch"])),
        "check" if r["clean"] == true => println!("Merging {} is clean.", s(&r["with"])),
        "check" => println!("Merging {} would conflict in: {}", s(&r["with"]), items(&r["files"]).join(", ")),
        "join" => {
            println!("Joined as {}.", s(&r["session"]));
            if let Some(w) = r["warning"].as_str() {
                println!("Warning: {w}");
            }
        }
        "claim" => println!("Claimed: {}", items(&r["claimed"]).join(", ")),
        "release" | "break" => {
            let v = items(&r["released"]);
            println!("Released: {}", if v.is_empty() { "nothing".into() } else { v.join(", ") });
        }
        "board" => {
            match r["claims"].as_object() {
                Some(c) if !c.is_empty() => c.iter().for_each(|(p, c)| {
                    let left = c["minutes_left"].as_u64().map(|m| format!("{m}m left")).unwrap_or_else(|| "no expiry".into());
                    println!("{p}  {}  {left}  {}", s(&c["by"]), s(&c["task"]));
                }),
                _ => println!("No files are claimed."),
            }
            if let Some(w) = r["warning"].as_str() {
                println!("Warning: {w}");
            }
        }
        "news" => {
            let t = tell(r.as_array().map(Vec::as_slice).unwrap_or(&[]));
            println!("{}", if t.is_empty() { "No news from other sessions." } else { &t });
        }
        "wait" => {
            println!("{}", tell(r["news"].as_array().map(Vec::as_slice).unwrap_or(&[])));
            println!("{}", if r["ready"] == true { "Ready." } else { "Still waiting (timed out)." });
        }
        "sync" => println!("Up to date at {}.", s(&r["synced"])),
        "land" => println!("Landed {}: {}. Your claims are released.", s(&r["commit"]), items(&r["files"]).join(", ")),
        "tidy" => println!("Removed {} old snapshots.", r["removed"]),
        _ => {}
    }
}

fn tools() -> Value {
    let (st, b, l) = (json!({"type": "string"}), json!({"type": "boolean"}), json!({"type": "array", "items": {"type": "string"}}));
    let tool = |name: &str, desc: &str, props: Value, required: &[&str]| {
        let mut p = props;
        p["repo"] = json!({"type": "string", "description": "Path inside the repository"});
        let mut req = vec!["repo"];
        req.extend(required);
        json!({"name": name, "description": desc, "inputSchema": {"type": "object", "properties": p, "required": req}})
    };
    json!([
        tool("status", "Repository state and the suggested next step.", json!({}), &[]),
        tool("snap", "Back up all uncommitted work, including new files. Call before risky changes.", json!({"reason": st}), &[]),
        tool("log", "List snapshots, newest first.", json!({}), &[]),
        tool("diff", "What changed since a snapshot.", json!({"id": st, "patch": b}), &[]),
        tool("restore", "Restore files to a snapshot. The current state is backed up first.", json!({"id": st, "files_only": b}), &["id"]),
        tool("save", "Stage everything and commit, refusing likely secrets.", json!({"message": st}), &["message"]),
        tool("check", "Predict merge conflicts with a branch without changing anything.", json!({"branch": st}), &["branch"]),
        tool("join", "Register this worktree as a session.", json!({"name": st}), &[]),
        tool("claim", "Claim files before editing them.", json!({"paths": l, "task": st}), &["paths"]),
        tool("board", "Which session holds which files.", json!({}), &[]),
        tool("news", "What other sessions did since you last looked.", json!({}), &[]),
        tool("sync", "Get new work from main, keeping uncommitted changes.", json!({}), &[]),
        tool("land", "Put all your work on main as one commit and notify others. Run tests first.", json!({"message": st}), &["message"]),
    ])
}

fn mcp() {
    let tools = tools();
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        let (Some(id), method, params) = (msg.get("id"), msg["method"].as_str().unwrap_or(""), &msg["params"]) else { continue };
        let mut reply = json!({"jsonrpc": "2.0", "id": id});
        match method {
            "initialize" => reply["result"] = json!({"protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                "capabilities": {"tools": {}}, "serverInfo": {"name": "crew", "version": VERSION}}),
            "ping" => reply["result"] = json!({}),
            "tools/list" => reply["result"] = json!({"tools": tools}),
            "tools/call" => {
                let name = params["name"].as_str().unwrap_or("");
                let mut args = params["arguments"].clone();
                // the secrets override is for a person at the terminal, not an agent
                if let Some(o) = args.as_object_mut() {
                    o.remove("allow_secrets");
                }
                let known = tools.as_array().is_some_and(|t| t.iter().any(|t| t["name"] == name));
                let out = if !known { Err(format!("unknown tool {name}")) } else {
                    args["repo"].as_str().ok_or_else(|| "missing repo".to_string())
                        .and_then(|p| Repo::open(Path::new(p))).and_then(|r| run(&r, name, &args))
                };
                reply["result"] = match out {
                    Ok(v) => json!({"content": [{"type": "text", "text": v.as_str().map(String::from).unwrap_or_else(|| v.to_string())}]}),
                    Err(e) => json!({"content": [{"type": "text", "text": e}], "isError": true}),
                };
            }
            _ => reply["error"] = json!({"code": -32601, "message": "method not found"}),
        }
        let mut out = std::io::stdout().lock();
        if writeln!(out, "{reply}").and_then(|_| out.flush()).is_err() {
            break;
        }
    }
}

fn cli(a: Args) -> Res<i32> {
    let here = || Repo::open(Path::new("."));
    match a.cmd.as_str() {
        "agent-hook" => return agents::hook(),
        "mcp" => {
            mcp();
            return Ok(0);
        }
        "setup" => {
            print!("{}", agents::setup(&here()?, &a.pos)?);
            return Ok(0);
        }
        "guard" => return Fleet { r: &here()? }.guard(),
        "key" => {
            let public = identity::Identity::load()?.public;
            println!("{public}\nOn another machine, a person runs:  crew trust <a-name-for-this-one> {public}");
            return Ok(0);
        }
        "trust" => {
            identity::trust(&here()?, &a.pos[0], &a.pos[1])?;
            println!("Trusted {}.", a.pos[0]);
            return Ok(0);
        }
        "untrust" => {
            identity::untrust(&here()?, &a.pos[0])?;
            println!("No longer trusting {}.", a.pos[0]);
            return Ok(0);
        }
        "owner" => {
            let key = roles::set_owner(&here()?, a.pos.first().map(String::as_str))?;
            println!("Owner set. Others run:  crew owner {key}");
            return Ok(0);
        }
        "member" => {
            let repo = here()?;
            match (a.pos[0].as_str(), a.pos.len()) {
                ("add", 3) => roles::add(&repo, &a.pos[1], &a.pos[2], a.opts["role"].as_str().unwrap_or("member"),
                                        a.opts["paths"].as_str().unwrap_or(""))?,
                ("remove", 2) => roles::remove(&repo, &a.pos[1])?,
                _ => return Err("use: crew member add <name> <key> [--role observer] [--paths a/,b/]  or  crew member remove <name>".into()),
            }
            println!("Member list updated.");
            return Ok(0);
        }
        "who" => {
            print!("{}", Fleet { r: &here()? }.who()?);
            return Ok(0);
        }
        "guard-push" => {
            let mut lines = String::new();
            std::io::Read::read_to_string(&mut std::io::stdin(), &mut lines).map_err(|e| e.to_string())?;
            return Fleet { r: &here()? }.guard_push(&lines);
        }
        _ => {}
    }
    let op = match a.cmd.as_str() {
        "next" => "status", "snaps" => "log", "changes" => "diff", "rewind" => "restore", "tidy" => "prune", c => c,
    };
    let mut args = a.opts.clone();
    if let Some(key) = match a.cmd.as_str() {
        "snap" => Some("reason"), "changes" | "rewind" => Some("id"), "save" | "land" => Some("message"),
        "check" => Some("branch"), "join" => Some("name"), _ => None,
    } {
        if let Some(v) = a.pos.first() {
            args[key] = json!(v);
        }
    }
    args["paths"] = json!(a.pos);
    let out = run(&here()?, op, &args)?;
    if let Some(text) = out.as_str() {
        print!("{text}");
    } else if a.opts["json"] == true {
        println!("{}", serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?);
    } else {
        show(&a.cmd, &out);
    }
    Ok(0)
}

fn main() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if info.to_string().contains("Broken pipe") {
            std::process::exit(0);
        }
        default(info)
    }));
    let argv: Vec<String> = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned()).collect();
    let first = argv.first().map(String::as_str);
    let code = match first {
        Some("--version") => {
            println!("{VERSION}");
            0
        }
        None | Some("-h" | "--help") => {
            println!("crew {VERSION}: Git for many agents. Any command not listed here is passed to git.\n");
            OWN.iter().for_each(|(n, h)| println!("  {n:<14}{h}"));
            if first.is_none() { 2 } else { 0 }
        }
        Some(c) if !OWN.iter().any(|o| o.0 == c) => passthrough(&argv),
        _ => match parse(&argv).map_err(|e| (e, 2)).and_then(|a| cli(a).map_err(|e| (e, 1))) {
            Ok(code) => code,
            Err((e, code)) => {
                eprintln!("crew: {e}");
                code
            }
        },
    };
    std::process::exit(code);
}
