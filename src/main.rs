mod agent;
mod gain;
mod timeutil;
mod usage;

use agent::Agent;
use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

fn home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from)
}

fn env_u64(k: &str) -> Option<u64> {
    std::env::var(k).ok().and_then(|v| v.trim().parse().ok())
}

/// What the last non-empty usage entry of a transcript says.
#[derive(Debug, PartialEq)]
struct Ctx {
    tokens: u64,
    ts: Option<f64>,
    /// Seconds the prompt cache lives after a request, from the latest cache write (1 h or 5 min).
    ttl: f64,
}

/// Context size from the last non-empty usage entry. Reads a growing tail of the transcript,
/// so a large tool result after the last usage entry does not hide it.
fn context_tokens(path: &str) -> Option<Ctx> {
    let mut f = std::fs::File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    for tail in [512u64 << 10, 4 << 20, 32 << 20, u64::MAX] {
        f.seek(SeekFrom::Start(len.saturating_sub(tail))).ok()?;
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).ok()?;
        let text = String::from_utf8_lossy(&buf);
        let mut found: Option<Ctx> = None;
        for l in text.lines().rev() {
            let Ok(v) = serde_json::from_str::<Value>(l) else { continue };
            let Some(u) = v.get("message").and_then(|m| m.get("usage")) else { continue };
            let g = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
            let t = g("input_tokens").saturating_add(g("cache_read_input_tokens")).saturating_add(g("cache_creation_input_tokens"));
            if t == 0 {
                continue;
            }
            if found.is_none() {
                let ts = v.get("timestamp").and_then(Value::as_str).and_then(timeutil::parse_iso);
                found = Some(Ctx { tokens: t, ts, ttl: 300.0 });
            }
            // The newest entry that wrote to the cache says which lifetime it has.
            if g("cache_creation_input_tokens") > 0 {
                let h1 = u.pointer("/cache_creation/ephemeral_1h_input_tokens").and_then(Value::as_u64).unwrap_or(0);
                if let Some(c) = found.as_mut() {
                    c.ttl = if h1 > 0 { 3600.0 } else { 300.0 };
                }
                break;
            }
        }
        if found.is_some() || tail >= len {
            return found;
        }
    }
    None
}

/// Cache location: the user's own cache directory, never the shared temp dir. One file per log
/// root, so two Claude config dirs (work, personal) never mix their usage.
fn data_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(PathBuf::from))
        .or_else(|| home().map(|h| h.join(".cache")))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("alt")
}

fn default_cache(root: &std::path::Path) -> PathBuf {
    let dir = data_dir();
    let _ = std::fs::create_dir_all(&dir);
    let h = root.to_string_lossy().bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    dir.join(format!("alt-cache-{h:016x}.json"))
}

/// Which note fields are on. ALT_FIELDS is a comma list of ctx,cache,meter,out,5h,7d,limit,reset (default: all).
fn field_on(name: &str) -> bool {
    match std::env::var("ALT_FIELDS") {
        Ok(v) => v.split(',').any(|f| f.trim().eq_ignore_ascii_case(name)),
        Err(_) => true,
    }
}

fn claude_logs() -> Option<PathBuf> {
    let base = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).or_else(|| home().map(|h| h.join(".claude")))?;
    Some(base.join("projects"))
}

/// Log whose context the hook should read: inside a subagent that is the subagent's own log.
fn context_path(input: &agent::HookInput) -> Option<PathBuf> {
    match (input.agent_id.as_deref(), input.transcript.as_deref()) {
        (Some(id), Some(t)) => {
            let sub = std::path::Path::new(t).with_extension("").join("subagents").join(format!("agent-{id}.jsonl"));
            Some(if sub.is_file() { sub } else { PathBuf::from(t) })
        }
        (None, Some(t)) => Some(PathBuf::from(t)),
        _ => None,
    }
}

/// Session totals as one segment: turn, tokens in (with the cached share) and out, cost, minutes elapsed.
/// The price is not in any log, so the cost shows only when ALT_PRICE is set ("in,cached,write,out", USD per million).
fn meter_segment(m: &usage::Meter) -> String {
    let price = std::env::var("ALT_PRICE").ok().and_then(|s| {
        let v: Vec<f64> = s.split(',').filter_map(|x| x.trim().parse().ok()).collect();
        <[f64; 4]>::try_from(v).ok()
    });
    usage::meter_segment(m, timeutil::now(), price)
}

/// The note's text. `prompt` is true when it goes out on a user prompt rather than after a tool call.
/// `bare` drops the per-event output size (used by `alt meter`, which is not tied to an event).
fn build_note(agent: Agent, v: &Value, prompt: bool, bare: bool) -> String {
    let input = agent.parse(v);
    let mut parts: Vec<String> = Vec::new();
    if agent == Agent::Claude && (field_on("ctx") || field_on("cache") || field_on("meter") || bare) {
        // Inside a subagent the hook still names the main transcript; the subagent's own log is beside it.
        let path = context_path(&input);
        let c = path.as_deref().and_then(|p| context_tokens(&p.to_string_lossy()));
        if field_on("ctx") {
            let tok = c.as_ref().map_or("?".to_string(), |c| c.tokens.to_string());
            match env_u64("ALT_CONTEXT_WINDOW") {
                Some(w) => parts.push(format!("ctx {tok} / {w} tok")),
                None => parts.push(format!("ctx {tok} tok")),
            }
        }
        // Warm while the last request is younger than the cache lifetime; an unknown or future age says nothing.
        if let (true, Some(Ctx { ts: Some(ts), ttl, .. })) = (field_on("cache"), c.as_ref()) {
            let age = timeutil::now() - ts;
            if age >= -60.0 {
                parts.push(if age <= *ttl { "cache warm" } else { "cache cold" }.to_string());
            }
        }
        if let (true, Some(m)) = (field_on("meter") || bare, path.as_deref().and_then(usage::session_meter)) {
            parts.push(meter_segment(&m));
        }
    }
    if field_on("out") && prompt {
        let spent = input.transcript.as_deref().and_then(|t| usage::last_turn_spend(std::path::Path::new(t)));
        if let Some(t) = spent {
            parts.push(format!("last turn spent {} tok", usage::fmt_tok(t)));
        }
    } else if field_on("out") && !bare {
        // The subagent's own log is <session>/subagents/agent-<id>.jsonl beside the main transcript.
        let spend = input.subagent_id.as_deref().zip(input.transcript.as_deref()).and_then(|(id, t)| {
            let t = std::path::Path::new(t);
            usage::log_spend(&t.with_extension("").join("subagents").join(format!("agent-{id}.jsonl")))
        });
        match spend {
            Some(t) => parts.push(format!("subagent spent {} tok", usage::fmt_tok(t))),
            None => parts.push(format!("this output ~{} tok", input.output_chars.div_ceil(4))),
        }
    }
    let (b5, b7) = (env_u64("ALT_BUDGET_5H"), env_u64("ALT_BUDGET_7D"));
    // Usage windows come from the agent's own logs; only Claude's log format is read so far.
    let wants_usage = ["5h", "7d", "limit", "reset"].iter().any(|f| field_on(f));
    if let Some(root) = claude_logs().filter(|_| agent == Agent::Claude && wants_usage) {
        let now = timeutil::now();
        let cache_path = std::env::var_os("ALT_CACHE").map(PathBuf::from).unwrap_or_else(|| default_cache(&root));
        let mut cache = usage::Cache::load(&cache_path, &root.to_string_lossy());
        // Walking thousands of log files costs hundreds of ms, so rescan at most every ALT_SCAN_SECS.
        let every = env_u64("ALT_SCAN_SECS").unwrap_or(30) as f64;
        if now - cache.scanned_at >= every || cache.scanned_at > now {
            cache.scan(&root, now - usage::D7);
            cache.scanned_at = now;
            cache.save(&cache_path);
        }
        let s = usage::summarize(&cache.entries(), now, b5, b7);
        let t = usage::render_with(&s, field_on);
        if !t.is_empty() {
            parts.push(t);
        }
    }
    if parts.is_empty() {
        return String::new();
    }
    format!("[alt] {}", parts.join(" | "))
}

/// Never fails the tool call: bad input still prints valid JSON and exits 0.
fn hook(agent: Agent, prompt: bool) -> i32 {
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    let v: Value = serde_json::from_str(&input).unwrap_or(Value::Null);
    let note = build_note(agent, &v, prompt, false);
    if !note.is_empty() {
        if let Some(t) = agent.parse(&v).transcript.as_deref().and_then(|t| std::path::Path::new(t).file_stem()) {
            gain::record(&data_dir(), &t.to_string_lossy(), if prompt { "prompt" } else { "tool" }, note.chars().count());
        }
    }
    let event = if prompt { agent.prompt_event().unwrap_or(agent.event()) } else { agent.event() };
    if note.is_empty() {
        println!("{{}}");
    } else {
        println!("{}", agent.render_for(event, &note));
    }
    0
}

/// Register the hook in an agent's settings file. Idempotent, repairs a stale path, keeps other
/// settings, and refuses (exit 1, file untouched) anything it cannot read as the expected shape.
/// True when the command is alt itself ("<path>/alt[.exe] hook <agent> ..."), not a tool whose path merely contains "alt".
fn is_alt_hook(c: &str, sub: &str) -> bool {
    let Some(i) = c.find(&format!(" {sub}")) else { return false };
    let before = c[..i].trim_end();
    // The program is the last word, or the last quoted string when the path has spaces.
    let prog = match before.chars().last() {
        Some(q @ ('"' | '\'')) => before[..before.len() - 1].rsplit(q).next().unwrap_or(""),
        _ => before.rsplit(char::is_whitespace).next().unwrap_or(""),
    };
    let stem = prog.rsplit(['/', '\\']).next().unwrap_or("");
    let own = std::env::current_exe().ok().and_then(|p| p.file_stem().map(|s| s.to_string_lossy().into_owned()));
    stem.strip_suffix(".exe").unwrap_or(stem) == "alt" || own.is_some_and(|o| stem.strip_suffix(".exe").unwrap_or(stem) == o)
}

fn init(agent: Agent, path: &str, prompt: bool) -> i32 {
    init_with(agent, path, prompt, false)
}

fn init_with(agent: Agent, path: &str, prompt: bool, dry: bool) -> i32 {
    let exe = std::env::current_exe().map(|p| p.display().to_string().replace('\\', "/")).unwrap_or_else(|_| "alt".into());
    let Some(event) = (if prompt { agent.prompt_event() } else { Some(agent.event()) }) else {
        eprintln!("{} has no prompt hook yet", agent.name());
        return 2;
    };
    let cmd = format!("\"{exe}\" hook {}{}", agent.name(), if prompt { " --prompt" } else { "" });
    let mut root: Value = match std::fs::read_to_string(path) {
        Ok(t) => match serde_json::from_str(&t) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("{path} is not valid JSON, leaving it unchanged: {e}");
                return 1;
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(e) => {
            eprintln!("cannot read {path}, leaving it unchanged: {e}");
            return 1;
        }
    };
    let wrong = |what: &str| {
        eprintln!("{path}: {what}, leaving it unchanged");
        1
    };
    let Some(obj) = root.as_object_mut() else { return wrong("top level is not an object") };
    let Some(hooks) = obj.entry("hooks").or_insert_with(|| json!({})).as_object_mut() else { return wrong("hooks is not an object") };
    if hooks.entry(event).or_insert_with(|| json!([])).as_array_mut().is_none() {
        return wrong("the hook list is not an array");
    };
    let (mut found, mut changed) = (false, false);
    // The two modes are exclusive: drop alt's hook from the other event.
    let other = if prompt { Some(agent.event()) } else { agent.prompt_event() };
    let cmd_other = format!("hook {}", agent.name());
    if let Some(oe) = other {
        if let Some(oa) = hooks.get_mut(oe).and_then(Value::as_array_mut) {
            let mut emptied: Vec<bool> = Vec::new();
            for e in oa.iter_mut() {
                if let Some(hs) = e.get_mut("hooks").and_then(Value::as_array_mut) {
                    let n = hs.len();
                    hs.retain(|h| !h.get("command").and_then(Value::as_str).is_some_and(|c| is_alt_hook(c, &cmd_other)));
                    if hs.len() != n {
                        changed = true;
                        emptied.push(hs.is_empty());
                        continue;
                    }
                }
                emptied.push(false);
            }
            let mut it = emptied.into_iter();
            oa.retain(|_| !it.next().unwrap_or(false));
        }
        if hooks.get(oe).and_then(Value::as_array).is_some_and(Vec::is_empty) {
            hooks.remove(oe);
        }
    }
    let Some(arr) = hooks.get_mut(event).and_then(Value::as_array_mut) else { return wrong("the hook list is not an array") };
    for e in arr.iter_mut() {
        for h in e.get_mut("hooks").and_then(Value::as_array_mut).into_iter().flatten() {
            let old = h.get("command").and_then(Value::as_str).map(String::from);
            if let Some(c) = old.filter(|c| is_alt_hook(c, &cmd_other)) {
                found = true;
                if c != cmd {
                    h["command"] = json!(cmd);
                    changed = true;
                }
            }
        }
    }
    if !found {
        arr.push(json!({"matcher": "*", "hooks": [{"type": "command", "command": cmd}]}));
        changed = true;
    }
    if dry {
        println!("would {} {path}", if changed { "register in" } else { "leave as is:" });
        return 0;
    }
    if let Some(dir) = std::path::Path::new(path).parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    match std::fs::write(path, serde_json::to_string_pretty(&root).unwrap_or_default()) {
        Ok(_) => {
            println!("{} {path}", if changed { "registered in" } else { "already registered in" });
            install_instructions(agent, std::path::Path::new(path));
            0
        }
        Err(e) => {
            eprintln!("write failed: {e}");
            1
        }
    }
}

/// Claude config dirs to install into: the one in use (CLAUDE_CONFIG_DIR, else ~/.claude) and,
/// with `all`, every ~/.claude* folder that holds settings, credentials or session logs.
fn claude_dirs(all: bool) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    match std::env::var_os("CLAUDE_CONFIG_DIR") {
        Some(d) => v.push(PathBuf::from(d)),
        None => v.extend(home().map(|h| h.join(".claude"))),
    }
    if all {
        let found = home().and_then(|h| std::fs::read_dir(h).ok()).into_iter().flatten().flatten();
        let mut extra: Vec<PathBuf> = found
            .map(|e| e.path())
            .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with(".claude")))
            .filter(|p| ["settings.json", ".credentials.json", "projects"].iter().any(|f| p.join(f).exists()))
            .collect();
        extra.sort();
        for p in extra {
            if !v.contains(&p) {
                v.push(p);
            }
        }
    }
    v
}

/// Undo init: drop alt's hooks from both events, the @ALT.md import and ALT.md. Other settings stay.
fn uninstall(agent: Agent, path: &str, dry: bool) -> i32 {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            println!("nothing to remove in {path}");
            return 0;
        }
        Err(e) => {
            eprintln!("cannot read {path}, leaving it unchanged: {e}");
            return 1;
        }
    };
    let Ok(mut root) = serde_json::from_str::<Value>(&text) else {
        eprintln!("{path} is not valid JSON, leaving it unchanged");
        return 1;
    };
    let sub = format!("hook {}", agent.name());
    let mut changed = false;
    if let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) {
        for ev in hooks.keys().cloned().collect::<Vec<_>>() {
            let Some(arr) = hooks.get_mut(&ev).and_then(Value::as_array_mut) else { continue };
            let mut keep = Vec::new();
            for mut e in std::mem::take(arr) {
                if let Some(hs) = e.get_mut("hooks").and_then(Value::as_array_mut) {
                    let n = hs.len();
                    hs.retain(|h| !h.get("command").and_then(Value::as_str).is_some_and(|c| is_alt_hook(c, &sub)));
                    if hs.len() != n {
                        changed = true;
                        if hs.is_empty() {
                            continue;
                        }
                    }
                }
                keep.push(e);
            }
            *arr = keep;
            if arr.is_empty() {
                hooks.remove(&ev);
            }
        }
        if hooks.is_empty() {
            root.as_object_mut().map(|o| o.remove("hooks"));
        }
    }
    let dir = std::path::Path::new(path).parent();
    let mem = dir.zip(agent.memory_file()).map(|(d, m)| d.join(m));
    let mem_text = mem.as_ref().and_then(|p| std::fs::read_to_string(p).ok());
    let import = mem_text.as_deref().is_some_and(|t| t.lines().any(|l| l.trim() == "@ALT.md"));
    if dry {
        println!("would remove alt from {path}{}", if changed || import { "" } else { " (nothing found)" });
        return 0;
    }
    if changed {
        if let Err(e) = std::fs::write(path, serde_json::to_string_pretty(&root).unwrap_or_default()) {
            eprintln!("write failed: {e}");
            return 1;
        }
    }
    if let (Some(p), Some(t), true) = (mem, mem_text, import) {
        let kept: Vec<&str> = t.lines().filter(|l| l.trim() != "@ALT.md").collect();
        let nl = if t.contains("\r\n") { "\r\n" } else { "\n" };
        let out = if kept.is_empty() { String::new() } else { kept.join(nl) + nl };
        let _ = std::fs::write(p, out);
    }
    if let Some(d) = dir {
        let _ = std::fs::remove_file(d.join("ALT.md"));
    }
    println!("{} {path}", if changed { "removed alt from" } else { "no alt hook in" });
    0
}

const ALT_MD: &str = include_str!("../ALT.md");

/// Put ALT.md next to the settings file and have the agent's memory file import it.
fn install_instructions(agent: Agent, settings: &std::path::Path) {
    let Some(dir) = settings.parent() else { return };
    if let Err(e) = std::fs::write(dir.join("ALT.md"), ALT_MD) {
        eprintln!("cannot write {}: {e}", dir.join("ALT.md").display());
        return;
    }
    let Some(mem) = agent.memory_file() else { return };
    let p = dir.join(mem);
    let cur = match std::fs::read(&p) {
        Ok(b) => match String::from_utf8(b) {
            Ok(s) => s,
            Err(_) => return eprintln!("{} is not UTF-8; add @ALT.md to it yourself", p.display()),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return eprintln!("cannot read {}: {e}", p.display()),
    };
    if !cur.lines().any(|l| l.trim() == "@ALT.md") {
        let nl = if cur.contains("\r\n") { "\r\n" } else { "\n" };
        let sep = if cur.is_empty() || cur.ends_with('\n') { "" } else { nl };
        if let Err(e) = std::fs::write(&p, format!("{cur}{sep}@ALT.md{nl}")) {
            eprintln!("cannot write {}: {e}", p.display());
        }
    }
}

/// The session meter for the given log, else for this shell's own session (Claude Code exports its id),
/// else for the newest log of this directory's Claude project.
fn meter_command(path: Option<&str>) -> Option<String> {
    let file = match path {
        Some(p) => {
            let p = PathBuf::from(p);
            if !p.is_file() {
                return None;
            }
            p
        }
        None => {
            let cwd = std::env::current_dir().ok()?.to_string_lossy().into_owned();
            // The shell the model starts inherits the session id and config directory, which name the log exactly.
            if let (Some(id), Some(root)) = (std::env::var("CLAUDE_CODE_SESSION_ID").ok().filter(|i| !i.is_empty() && !i.contains(['/', '\\'])), claude_logs()) {
                let exact = std::fs::read_dir(&root).ok()?.flatten().map(|e| e.path().join(format!("{id}.jsonl"))).find(|p| p.is_file());
                if let Some(p) = exact {
                    return build_meter(&p);
                }
            }
            let root = claude_logs()?;
            let slug: String = cwd.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
            let newest = |dir: PathBuf| {
                std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| p.extension().and_then(|e| e.to_str()) == Some("jsonl")).max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
            };
            newest(root.join(slug))?
        }
    };
    build_meter(&file)
}

fn build_meter(file: &std::path::Path) -> Option<String> {
    let note = build_note(Agent::Claude, &json!({"transcript_path": file.to_string_lossy()}), false, true);
    if note.is_empty() { None } else { Some(note) }
}

const USAGE: &str = "usage: alt hook <agent> [--prompt] | alt gain [--days N] | alt meter [log.jsonl] | alt init [-g] [--all] [--dry-run] [--agent <agent>] [--mode tool|prompt] [settings.json] | alt uninstall [--all] [--dry-run] [settings.json]   (agents: claude, gemini)";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    let code = match a.as_slice() {
        ["hook", name, rest @ ..] if rest.is_empty() || *rest == ["--prompt"] => match Agent::from_name(name) {
            Some(ag) => hook(ag, !rest.is_empty()),
            None => {
                eprintln!("{USAGE}");
                2
            }
        },
        ["gain"] | ["gain", "--days", _] => {
            let days = match a.get(2) {
                Some(d) => d.parse().ok(),
                None => Some(30),
            };
            let Some(days) = days else {
                eprintln!("{USAGE}");
                std::process::exit(2);
            };
            match claude_logs() {
                Some(root) => {
                    print!("{}", gain::report(&data_dir(), &root, timeutil::now(), days));
                    0
                }
                None => {
                    eprintln!("alt gain: no Claude config directory found (set CLAUDE_CONFIG_DIR)");
                    2
                }
            }
        }
        ["meter"] | ["meter", _] => match meter_command(a.get(1).copied()) {
            Some(line) => {
                println!("{line}");
                0
            }
            None => {
                eprintln!("alt meter: no session log found (pass its .jsonl path)");
                1
            }
        },
        ["uninstall", rest0 @ ..] | ["init", rest0 @ ..] if rest0.iter().any(|f| ["-g", "--all", "--dry-run"].contains(f)) || a[0] == "uninstall" => {
            let undo = a[0] == "uninstall";
            let (all, dry) = (rest0.contains(&"--all"), rest0.contains(&"--dry-run"));
            let plain: Vec<&str> = rest0.iter().copied().filter(|f| !["-g", "--all", "--dry-run"].contains(f)).collect();
            let prompt = plain.windows(2).any(|w| w == ["--mode", "prompt"]);
            let explicit = plain.iter().copied().find(|f| f.ends_with(".json"));
            let ag = Agent::Claude;
            let paths: Vec<String> = match explicit {
                Some(p) => vec![p.to_string()],
                None => claude_dirs(all).iter().map(|d| d.join("settings.json").display().to_string()).collect(),
            };
            let mut code = 0;
            for p in &paths {
                let c = if undo { uninstall(ag, p, dry) } else { init_with(ag, p, prompt, dry) };
                code = code.max(c);
            }
            code
        }
        ["init", rest0 @ ..] => {
            let prompt = rest0.windows(2).any(|w| w == ["--mode", "prompt"]);
            let bad_mode = rest0.contains(&"--mode") && !prompt && !rest0.windows(2).any(|w| w == ["--mode", "tool"]);
            let rest_v: Vec<&str> = if rest0.contains(&"--mode") {
                let i = rest0.iter().position(|x| *x == "--mode").unwrap_or(0);
                rest0.iter().enumerate().filter(|(j, _)| *j != i && *j != i + 1).map(|(_, x)| *x).collect()
            } else {
                rest0.to_vec()
            };
            let rest = rest_v.as_slice();
            let (name, path) = match rest {
                ["--agent", n, p] => (*n, Some(*p)),
                ["--agent", n] => (*n, None),
                [f] if f.starts_with("--") => ("", None),
                [p] => ("claude", Some(*p)),
                [] => ("claude", None),
                _ => ("", None),
            };
            match (Agent::from_name(name), path.map(String::from).or_else(|| home().and_then(|h| Agent::from_name(name).map(|a| a.settings_path(&h).display().to_string())))) {
                (Some(ag), Some(p)) if !bad_mode => init(ag, &p, prompt),
                _ => {
                    eprintln!("{USAGE}");
                    2
                }
            }
        }
        _ => {
            eprintln!("{USAGE}");
            2
        }
    };
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_uses_last_usage_entry() {
        let p = std::env::temp_dir().join("alt-test-transcript.jsonl");
        std::fs::write(
            &p,
            concat!(
                r#"{"message":{"usage":{"input_tokens":1,"cache_read_input_tokens":2}}}"#, "\n",
                r#"{"message":{"usage":{"input_tokens":10,"cache_read_input_tokens":20,"cache_creation_input_tokens":5}}}"#, "\n",
                r#"{"type":"user"}"#, "\n"
            ),
        )
        .unwrap();
        assert_eq!(context_tokens(p.to_str().unwrap()).map(|c| c.tokens), Some(35));
        assert_eq!(context_tokens("/no/such/file"), None);
    }

    #[test]
    fn init_is_idempotent_and_keeps_settings() {
        let p = std::env::temp_dir().join("alt-test-settings.json");
        std::fs::write(&p, r#"{"theme":"dark","hooks":{"PostToolUse":[{"matcher":"Bash","hooks":[]}]}}"#).unwrap();
        let path = p.to_str().unwrap();
        assert_eq!(init(Agent::Claude, path, false), 0);
        assert_eq!(init(Agent::Claude, path, false), 0);
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["theme"], "dark");
        assert_eq!(v["hooks"]["PostToolUse"].as_array().unwrap().len(), 2);
        std::fs::write(&p, "{bad").unwrap();
        assert_eq!(init(Agent::Claude, path, false), 1);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{bad");
    }
}
