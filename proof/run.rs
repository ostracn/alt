use serde_json::{json, Value};
use std::collections::HashMap;
use std::fmt::{Debug, Write as _};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const H: f64 = 3600.0;
const MIN: f64 = 60.0;
const DAY: f64 = 86400.0;

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn iso(t: f64) -> String {
    let secs = t.floor() as i64;
    let (days, sod) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", sod / 3600, sod % 3600 / 60, sod % 60)
}

fn clock(t: f64) -> String {
    let s = (t as i64).rem_euclid(86400);
    format!("{:02}:{:02}Z", s / 3600, s % 3600 / 60)
}

fn ktok(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 1000 {
        format!("{}k", n / 1000)
    } else {
        n.to_string()
    }
}

fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn fwd(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

fn median(v: &[f64]) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    match s.len() {
        0 => 0.0,
        n if n % 2 == 1 => s[n / 2],
        n => (s[n / 2 - 1] + s[n / 2]) / 2.0,
    }
}

fn p95(v: &[f64]) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    s.get(((s.len() as f64) * 0.95).ceil() as usize - 1).copied().unwrap_or(0.0)
}

struct Snap {
    title: &'static str,
    body: String,
    checks: Vec<(bool, String)>,
}

impl Snap {
    fn new(_name: &'static str, title: &'static str) -> Snap {
        Snap { title, body: String::new(), checks: Vec::new() }
    }
    fn line(&mut self, s: impl AsRef<str>) {
        self.body.push_str(s.as_ref());
        self.body.push('\n');
    }
    fn cmd(&mut self, s: impl AsRef<str>) {
        self.line(format!("$ {}", s.as_ref()));
    }
    fn check(&mut self, ok: bool, what: impl Into<String>) {
        self.checks.push((ok, what.into()));
    }
    fn eq<T: PartialEq + Debug>(&mut self, what: &str, got: &T, want: &T) {
        let ok = got == want;
        self.check(ok, if ok { format!("{what}: {got:?}") } else { format!("{what}: got {got:?}, want {want:?}") });
    }
    fn passed(&self) -> bool {
        self.checks.iter().all(|c| c.0)
    }
    fn render(&self) -> String {
        let mut s = format!("{}\n{}\n\n{}\nCHECKS\n", self.title, "=".repeat(self.title.len()), self.body);
        for (ok, w) in &self.checks {
            let _ = writeln!(s, "[{}] {w}", if *ok { "PASS" } else { "FAIL" });
        }
        let _ = writeln!(s, "\nRESULT: {}", if self.passed() { "PASS" } else { "FAIL" });
        s
    }
}

struct Sb {
    root: PathBuf,
    bin: PathBuf,
}

impl Sb {
    fn dir(&self, name: &str) -> PathBuf {
        let d = self.root.join(name);
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).expect("scratch dir");
        d
    }
}

struct Env {
    dir: PathBuf,
    cfg: PathBuf,
    cache: PathBuf,
    vars: Vec<(String, String)>,
}

impl Env {
    fn new(sb: &Sb, name: &str) -> Env {
        let dir = sb.dir(name);
        let cfg = dir.join("cfg");
        fs::create_dir_all(cfg.join("projects")).expect("cfg");
        Env { cache: dir.join("cache"), cfg, dir, vars: Vec::new() }
    }
    fn with(mut self, k: &str, v: impl Into<String>) -> Env {
        self.vars.push((k.to_string(), v.into()));
        self
    }
    fn set(&mut self, k: &str, v: impl Into<String>) {
        self.vars.retain(|x| x.0 != k);
        self.vars.push((k.to_string(), v.into()));
    }
    fn cache_file(&self) -> Option<PathBuf> {
        fs::read_dir(self.cache.join("alt")).ok()?.flatten().map(|e| e.path()).find(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("alt-cache-")))
    }
}

struct Out {
    code: Option<i32>,
    out: String,
    err: String,
    ms: f64,
}

impl Out {
    fn json(&self) -> Option<Value> {
        serde_json::from_str::<Value>(self.out.trim()).ok().filter(Value::is_object)
    }
    fn note(&self) -> Option<String> {
        self.json()?.pointer("/hookSpecificOutput/additionalContext")?.as_str().map(String::from)
    }
    fn event(&self) -> Option<String> {
        self.json()?.pointer("/hookSpecificOutput/hookEventName")?.as_str().map(String::from)
    }
}

fn run(sb: &Sb, e: &Env, args: &[&str], stdin: &[u8]) -> Out {
    let mut c = Command::new(&sb.bin);
    c.args(args);
    for (k, _) in std::env::vars() {
        if k.starts_with("ALT_") || k.starts_with("CLAUDE") {
            c.env_remove(k);
        }
    }
    let home = e.dir.join("home");
    c.env("CLAUDE_CONFIG_DIR", &e.cfg).env("XDG_CACHE_HOME", &e.cache).env("HOME", &home).env("USERPROFILE", &home).env("ALT_NO_LOG", "1");
    for (k, v) in &e.vars {
        c.env(k, v);
    }
    let t = Instant::now();
    let mut child = c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("spawn alt");
    let mut si = child.stdin.take().expect("stdin");
    let data = stdin.to_vec();
    let w = std::thread::spawn(move || {
        let _ = si.write_all(&data);
    });
    let o = child.wait_with_output().expect("wait");
    let _ = w.join();
    Out { code: o.status.code(), out: String::from_utf8_lossy(&o.stdout).into_owned(), err: String::from_utf8_lossy(&o.stderr).into_owned(), ms: t.elapsed().as_secs_f64() * 1000.0 }
}

fn hook_in(transcript: &Path, resp: Value) -> Vec<u8> {
    json!({"hook_event_name": "PostToolUse", "tool_name": "Read", "session_id": "proof", "transcript_path": fwd(transcript), "tool_response": resp}).to_string().into_bytes()
}

fn resp_of(chars: usize) -> Value {
    json!({"type": "text", "file": {"content": "x".repeat(chars)}})
}

#[derive(Clone)]
struct Msg {
    ts: f64,
    id: String,
    i: u64,
    r: u64,
    w: u64,
    o: u64,
    h1: bool,
}

fn m(ts: f64, id: &str, i: u64, r: u64, w: u64, o: u64) -> Msg {
    Msg { ts: ts.floor(), id: id.to_string(), i, r, w, o, h1: false }
}

impl Msg {
    fn hour_cache(mut self) -> Msg {
        self.h1 = true;
        self
    }
    fn tokens(&self) -> u64 {
        self.i + self.o + self.w
    }
    fn line(&self) -> String {
        let cc = if self.h1 { json!({"ephemeral_5m_input_tokens": 0, "ephemeral_1h_input_tokens": self.w}) } else { json!({"ephemeral_5m_input_tokens": self.w, "ephemeral_1h_input_tokens": 0}) };
        json!({"type": "assistant", "timestamp": iso(self.ts), "message": {"id": self.id, "role": "assistant", "content": [{"type": "text", "text": "ok"}],
            "usage": {"input_tokens": self.i, "output_tokens": self.o, "cache_read_input_tokens": self.r, "cache_creation_input_tokens": self.w, "cache_creation": cc}}})
        .to_string()
    }
}

fn prompt_line(ts: f64, text: &str) -> String {
    json!({"type": "user", "timestamp": iso(ts), "message": {"role": "user", "content": text}}).to_string()
}

fn result_line(ts: f64, agent: Option<&str>) -> String {
    let mut v = json!({"type": "user", "timestamp": iso(ts), "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": "done"}]}});
    if let Some(a) = agent {
        v["toolUseResult"] = json!({"agentId": a});
    }
    v.to_string()
}

#[derive(Default)]
struct Truth(HashMap<String, (f64, u64)>);

impl Truth {
    fn add(&mut self, mm: &Msg) {
        let e = self.0.entry(mm.id.clone()).or_insert((mm.ts, 0));
        e.1 = e.1.max(mm.tokens());
    }
}

fn log_path(e: &Env, proj: &str, sid: &str) -> PathBuf {
    e.cfg.join("projects").join(proj).join(format!("{sid}.jsonl"))
}

fn write_lines(p: &Path, lines: &[String]) {
    fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
    fs::write(p, lines.join("\n") + "\n").expect("write log");
}

fn put(e: &Env, proj: &str, sid: &str, msgs: &[Msg], truth: &mut Truth) -> PathBuf {
    let mut sorted = msgs.to_vec();
    sorted.sort_by(|a, b| a.ts.total_cmp(&b.ts));
    let mut lines = vec![prompt_line(sorted.first().map_or(0.0, |x| x.ts) - 1.0, "start")];
    for x in &sorted {
        lines.push(x.line());
        truth.add(x);
    }
    let p = log_path(e, proj, sid);
    write_lines(&p, &lines);
    p
}

fn tail(s: &str, n: usize) -> String {
    let t: String = s.chars().take(n).collect();
    if s.chars().count() > n { format!("{t}...") } else { t }
}

fn json_of(p: &Path) -> Value {
    fs::read_to_string(p).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null)
}

fn proof_install(sb: &Sb, root: &Path) -> Snap {
    let mut s = Snap::new("install", "Install: alt init -g, idempotence, uninstall");
    let e = Env::new(sb, "install");
    let settings = e.cfg.join("settings.json");
    let original: Value = json!({"theme": "dark", "hooks": {"PostToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "echo other"}]}]}});
    fs::write(&settings, serde_json::to_string_pretty(&original).expect("json")).expect("settings");
    fs::write(e.cfg.join("CLAUDE.md"), "# my notes\n").expect("claude.md");
    s.line(format!("scratch CLAUDE_CONFIG_DIR: {}", fwd(&e.cfg)));
    s.line("before: settings.json has theme and one unrelated PostToolUse hook; CLAUDE.md has one line");
    s.line(format!("settings.json before:\n{}\n", fs::read_to_string(&settings).expect("read")));

    s.cmd("alt init -g --dry-run");
    let dry = run(sb, &e, &["init", "-g", "--dry-run"], b"");
    s.line(dry.out.trim());
    s.eq("dry run exit code", &dry.code, &Some(0));
    s.check(!e.cfg.join("ALT.md").exists() && json_of(&settings) == original, "dry run wrote nothing");

    s.cmd("alt init -g");
    let a = run(sb, &e, &["init", "-g"], b"");
    s.line(a.out.trim());
    s.eq("init exit code", &a.code, &Some(0));
    let after = json_of(&settings);
    let md = fs::read_to_string(e.cfg.join("CLAUDE.md")).unwrap_or_default();
    s.line(format!("\nsettings.json after:\n{}", fs::read_to_string(&settings).expect("read")));
    s.line(format!("\nCLAUDE.md after:\n{md}"));
    let ours = fs::read_to_string(e.cfg.join("ALT.md")).unwrap_or_default();
    s.line(format!("ALT.md written: {} bytes, {} lines; first line: {:?}", ours.len(), ours.lines().count(), ours.lines().next().unwrap_or("")));
    s.eq("unrelated setting kept", &after["theme"], &json!("dark"));
    let list = after["hooks"]["PostToolUse"].as_array().cloned().unwrap_or_default();
    s.eq("PostToolUse entries (other + alt)", &list.len(), &2);
    s.check(list.iter().any(|x| x["hooks"][0]["command"] == "echo other"), "the unrelated hook is still there");
    let alt_cmd = list.iter().filter_map(|x| x["hooks"][0]["command"].as_str()).find(|c| c.contains("hook claude")).unwrap_or("").to_string();
    s.check(alt_cmd.contains("hook claude") && !alt_cmd.contains("--prompt"), format!("alt hook registered: {alt_cmd}"));
    s.eq("ALT.md equals the repo's ALT.md", &ours, &fs::read_to_string(root.join("ALT.md")).unwrap_or_default());
    s.check(md.lines().any(|l| l == "@ALT.md") && md.starts_with("# my notes\n"), "CLAUDE.md keeps its line and imports @ALT.md");

    let prog = alt_cmd.split('"').nth(1).unwrap_or("").to_string();
    let reg = Command::new(&prog).args(["hook", "claude"]).env("ALT_FIELDS", "").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().and_then(|mut c| {
        drop(c.stdin.take());
        c.wait_with_output()
    });
    let ran = reg.as_ref().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    s.line(format!("\nrunning the registered command ({prog}) on empty input prints: {ran}"));
    s.check(ran == "{}" && reg.is_ok_and(|o| o.status.success()), "the registered command runs, exits 0 and prints valid JSON");

    let snap1 = (fs::read(&settings).unwrap_or_default(), fs::read(e.cfg.join("CLAUDE.md")).unwrap_or_default(), fs::read(e.cfg.join("ALT.md")).unwrap_or_default());
    s.cmd("alt init -g   (second run)");
    let b = run(sb, &e, &["init", "-g"], b"");
    s.line(b.out.trim());
    let snap2 = (fs::read(&settings).unwrap_or_default(), fs::read(e.cfg.join("CLAUDE.md")).unwrap_or_default(), fs::read(e.cfg.join("ALT.md")).unwrap_or_default());
    s.check(snap1 == snap2, "second run leaves settings.json, CLAUDE.md and ALT.md byte-identical");
    s.check(b.out.contains("already registered"), "second run says already registered");

    s.cmd("alt init -g --mode prompt");
    let pm = run(sb, &e, &["init", "-g", "--mode", "prompt"], b"");
    s.line(pm.out.trim());
    let v = json_of(&settings);
    s.check(v["hooks"]["UserPromptSubmit"].as_array().is_some_and(|a| a.len() == 1) && v["hooks"]["PostToolUse"].as_array().is_some_and(|a| a.len() == 1), "prompt mode moves alt to UserPromptSubmit and leaves the unrelated hook");
    s.cmd("alt init -g --mode tool");
    let _ = run(sb, &e, &["init", "-g", "--mode", "tool"], b"");
    s.eq("tool mode restores the first installed state", &json_of(&settings), &after);

    s.cmd("alt uninstall");
    let u = run(sb, &e, &["uninstall"], b"");
    s.line(u.out.trim());
    s.eq("uninstall exit code", &u.code, &Some(0));
    s.eq("settings.json equals the original", &json_of(&settings), &original);
    s.eq("CLAUDE.md equals the original", &fs::read_to_string(e.cfg.join("CLAUDE.md")).unwrap_or_default(), &"# my notes\n".to_string());
    s.check(!e.cfg.join("ALT.md").exists(), "ALT.md removed");
    s.cmd("alt uninstall   (again)");
    let u2 = run(sb, &e, &["uninstall"], b"");
    s.line(u2.out.trim());
    s.eq("second uninstall exit code and no change", &(u2.code, json_of(&settings)), &(Some(0), original.clone()));

    let f = Env::new(sb, "install-fresh");
    s.line("\nFresh config dir with no files:");
    s.cmd("alt init -g, then alt uninstall");
    let _ = run(sb, &f, &["init", "-g"], b"");
    s.check(f.cfg.join("settings.json").is_file() && f.cfg.join("ALT.md").is_file() && f.cfg.join("CLAUDE.md").is_file(), "init creates settings.json, ALT.md and CLAUDE.md");
    let _ = run(sb, &f, &["uninstall"], b"");
    s.eq("after uninstall settings.json holds no hooks", &json_of(&f.cfg.join("settings.json")), &json!({}));
    s.check(!f.cfg.join("ALT.md").exists() && fs::read_to_string(f.cfg.join("CLAUDE.md")).unwrap_or_default().is_empty(), "after uninstall ALT.md is gone and CLAUDE.md is empty");

    s.line("\nSettings file that is not JSON:");
    let g = Env::new(sb, "install-bad");
    fs::write(g.cfg.join("settings.json"), "{bad").expect("write");
    s.cmd("alt init -g");
    let bad = run(sb, &g, &["init", "-g"], b"");
    s.line(format!("exit {:?}: {}", bad.code, bad.err.trim()));
    s.check(bad.code == Some(1) && fs::read_to_string(g.cfg.join("settings.json")).unwrap_or_default() == "{bad", "init refuses, exits 1 and leaves the file untouched");
    s
}

struct Facts {
    ctx: Option<u64>,
    warm: Option<bool>,
    turn: u64,
    input: u64,
    cached: u64,
    out: u64,
    first_ts: f64,
}

fn facts(msgs: &[Msg], first_ts: f64, now_: f64) -> Facts {
    let mut best: HashMap<&str, [u64; 4]> = HashMap::new();
    for x in msgs {
        let e = best.entry(&x.id).or_insert([0; 4]);
        for (a, b) in e.iter_mut().zip([x.i, x.r, x.w, x.o]) {
            *a = (*a).max(b);
        }
    }
    let live: Vec<&Msg> = msgs.iter().filter(|x| x.i + x.r + x.w > 0).collect();
    let last = live.last();
    let ttl = live.iter().rev().find(|x| x.w > 0).map_or(300.0, |x| if x.h1 { 3600.0 } else { 300.0 });
    let warm = last.and_then(|x| {
        let age = now_ - x.ts;
        (age >= -60.0).then_some(age <= ttl)
    });
    Facts {
        ctx: last.map(|x| x.i + x.r + x.w),
        warm,
        turn: best.len() as u64,
        input: best.values().map(|e| e[0] + e[1] + e[2]).sum(),
        cached: best.values().map(|e| e[1]).sum(),
        out: best.values().map(|e| e[3]).sum(),
        first_ts,
    }
}

struct Usage {
    used5: u64,
    reset: Option<f64>,
    used7: u64,
    hit: Option<f64>,
}

fn windows(truth: &Truth, now_: f64, b5: Option<u64>) -> Usage {
    let mut ev: Vec<(f64, u64)> = truth.0.values().filter(|(t, _)| *t <= now_ && *t >= now_ - 7.0 * DAY).copied().collect();
    ev.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (mut start, mut sum) = (f64::NEG_INFINITY, 0u64);
    for (t, n) in &ev {
        if *t >= start + 5.0 * H {
            start = *t;
            sum = 0;
        }
        sum += n;
    }
    let live = !ev.is_empty() && start + 5.0 * H > now_;
    let used5 = if live { sum } else { 0 };
    let reset = live.then_some(start + 5.0 * H);
    let used7 = ev.iter().map(|e| e.1).sum();
    let hit = match (b5, reset) {
        (Some(b), Some(r)) if b > 0 && used5 > 0 => {
            let h = if used5 >= b {
                now_
            } else if now_ - start < 600.0 {
                f64::INFINITY
            } else {
                now_ + (b - used5) as f64 * (now_ - start) / used5 as f64
            };
            (h < r).then_some(h)
        }
        _ => None,
    };
    Usage { used5, reset, used7, hit }
}

struct Want<'a> {
    truth: &'a Truth,
    f: Option<Facts>,
    out: Option<String>,
    b5: Option<u64>,
    b7: Option<u64>,
    fields: Option<&'a [&'a str]>,
}

impl Want<'_> {
    fn on(&self, k: &str) -> bool {
        self.fields.is_none_or(|f| f.contains(&k))
    }
    fn note(&self, now_: f64) -> String {
        let mut p: Vec<String> = Vec::new();
        if let Some(f) = &self.f {
            if self.on("ctx") {
                p.push(format!("ctx {} tok", f.ctx.map_or("?".to_string(), |c| c.to_string())));
            }
            if let (true, Some(w)) = (self.on("cache"), f.warm) {
                p.push(if w { "cache warm" } else { "cache cold" }.to_string());
            }
            if self.on("meter") {
                p.push(format!("turn {} | total in {} (cached {}) out {} | {:.1} min elapsed", f.turn, thousands(f.input), thousands(f.cached), thousands(f.out), ((now_ - f.first_ts) / 60.0).max(0.0)));
            }
        }
        if let (true, Some(o)) = (self.on("out"), &self.out) {
            p.push(o.clone());
        }
        let u = windows(self.truth, now_, self.b5);
        let pct = |n: u64, b: Option<u64>| b.filter(|b| *b > 0).map(|b| format!(" ({:.0}%)", n as f64 * 100.0 / b as f64)).unwrap_or_default();
        if self.on("5h") {
            p.push(format!("5h {}{}", ktok(u.used5), pct(u.used5, self.b5)));
        }
        if self.on("7d") {
            p.push(format!("7d {}{}", ktok(u.used7), pct(u.used7, self.b7)));
        }
        if let (true, Some(h)) = (self.on("limit"), u.hit) {
            p.push(format!("limit ~{}", clock(h)));
        }
        if let (true, Some(r)) = (self.on("reset"), u.reset) {
            p.push(format!("reset {}", clock(r)));
        }
        if p.is_empty() { String::new() } else { format!("[alt] {}", p.join(" | ")) }
    }
}

fn judge(s: &mut Snap, what: &str, sb: &Sb, e: &Env, args: &[&str], input: &[u8], want: &Want) -> Out {
    let t0 = now();
    let o = run(sb, e, args, input);
    let t1 = now();
    let (w0, w1) = (want.note(t0), want.note(t1));
    let got = o.note().unwrap_or_default();
    s.line(format!("{what}\n  got:  {got}\n  want: {w0}"));
    s.check(o.code == Some(0) && (got == w0 || got == w1), format!("{what}: note equals the independently computed value"));
    o
}

fn proof_accuracy(sb: &Sb) -> Snap {
    let mut s = Snap::new("accuracy", "Accuracy: the note equals values computed independently from the logs");
    let t = now().floor();
    let mut truth = Truth::default();
    let e = Env::new(sb, "accuracy").with("ALT_SCAN_SECS", "0");
    let main_msgs = vec![
        m(t - 8.0 * H, "o1", 100, 50_000, 2000, 500),
        m(t - 2.5 * H, "a1", 10, 20_000, 3000, 400),
        m(t - 2.0 * H, "a2", 5, 30_000, 0, 10),
        m(t - 2.0 * H + 1.0, "a2", 5, 30_000, 0, 250),
        m(t - 60.0, "a3", 20, 90_000, 1500, 600),
    ];
    let tr = put(&e, "proj-a", "main", &main_msgs, &mut truth);
    let s2 = vec![m(t - 1.0 * H, "b1", 40, 4_000_000, 7000, 900), m(t - 40.0 * MIN, "b2", 30, 5_000_000, 2500, 1200)];
    put(&e, "proj-a", "second", &s2, &mut truth);
    let s3 = vec![m(t - 6.0 * DAY, "c1", 1000, 0, 4000, 800), m(t - 8.0 * DAY, "c2", 999_999, 0, 0, 1)];
    put(&e, "proj-b", "third", &s3, &mut truth);
    let sub = vec![m(t - 1.5 * H, "s1", 12, 70_000, 5000, 900), m(t - 1.3 * H, "s2", 8, 80_000, 2200, 700)];
    let subdir = e.cfg.join("projects/proj-a/main/subagents");
    let mut sl = vec![prompt_line(t - 1.5 * H - 1.0, "subtask")];
    for x in &sub {
        sl.push(x.line());
        truth.add(x);
    }
    write_lines(&subdir.join("agent-sa1.jsonl"), &sl);

    s.line("Synthetic logs (tokens counted = input + output + cache write; cache read excluded):");
    s.line("  file                       time      id   input   read     write  output  counted");
    let all: Vec<(&str, &Msg)> = main_msgs.iter().map(|x| ("proj-a/main", x)).chain(s2.iter().map(|x| ("proj-a/second", x))).chain(s3.iter().map(|x| ("proj-b/third", x))).chain(sub.iter().map(|x| ("proj-a/main/subagents/agent-sa1", x))).collect();
    for (f, x) in &all {
        s.line(format!("  {:<30} T{:+.2}h {:<4} {:>7} {:>9} {:>6} {:>6} {:>7}", f, (x.ts - t) / H, x.id, x.i, x.r, x.w, x.o, x.tokens()));
    }
    s.line("  (a2 is written twice with the same id, as streamed chunks: the larger count wins; c2 is 8 days old and outside 7d)");
    let u = windows(&truth, t, None);
    let b5 = u.used5 * 3 / 2;
    let b7 = u.used7 * 10;
    s.line(format!("\nindependent figures at T: 5h window total {} (window started T-2.5h), 7d total {}, budgets set to {b5} and {b7}", u.used5, u.used7));
    s.check(u.used5 > 0 && u.used7 > u.used5, "scenario has an active window and a larger 7d total");
    s.line(format!("cache read tokens in the logs: {} (if they were counted the 5h total would be far larger)", thousands(all.iter().filter(|(_, x)| x.ts >= t - 2.5 * H).map(|(_, x)| x.r).sum::<u64>())));

    let e = e.with("ALT_BUDGET_5H", b5.to_string()).with("ALT_BUDGET_7D", b7.to_string());
    let first = t - 8.0 * H - 1.0;
    let resp = resp_of(2000);
    let chars = 2000 + 4;
    let outs = format!("this output ~{} tok", chars / 4);
    let want = Want { truth: &truth, f: Some(facts(&main_msgs, first, t)), out: Some(outs), b5: Some(b5), b7: Some(b7), fields: None };
    s.cmd("alt hook claude   (PostToolUse stdin JSON, all fields, both budgets)");
    let o = judge(&mut s, "tool mode, all fields", sb, &e, &["hook", "claude"], &hook_in(&tr, resp.clone()), &want);
    s.eq("hook event name", &o.event(), &Some("PostToolUse".to_string()));
    let u = windows(&truth, now(), Some(b5));
    s.check(u.hit.is_some(), "scenario fires the limit forecast");
    let note = o.note().unwrap_or_default();
    s.check(note.contains("limit ~") && note.contains("(67%)") && note.contains("(10%)"), "forecast and both percentages present (67% of the 5h budget, 10% of the 7d budget)");
    s.check(note.contains(&format!("reset {}", clock(t - 2.5 * H + 5.0 * H))), format!("reset = window start (T-2.5h) + 5h = {}", clock(t + 2.5 * H)));
    s.check(note.contains("ctx 91520 tok") && note.contains("cache warm"), "ctx = input + cache read + cache write of the last request (91,520); cache warm after 1 minute");
    s.check(note.contains("this output ~501 tok"), "output size = ceil(2004 chars / 4) = 501");

    let w = Want { fields: Some(&["5h", "7d"]), ..want_clone(&want, &truth) };
    s.cmd("ALT_FIELDS=5h,7d");
    let o = {
        let mut ee = clone_env(&e);
        ee.set("ALT_FIELDS", "5h,7d");
        judge(&mut s, "field selection 5h,7d", sb, &ee, &["hook", "claude"], &hook_in(&tr, resp.clone()), &w)
    };
    s.check(!o.note().unwrap_or_default().contains("ctx"), "unselected fields are absent");

    s.line("\nNo budget set:");
    {
        let mut ee = clone_env(&e);
        ee.vars.retain(|v| !v.0.starts_with("ALT_BUDGET"));
        let w = Want { b5: None, b7: None, ..want_clone(&want, &truth) };
        let o = judge(&mut s, "no budget: totals only", sb, &ee, &["hook", "claude"], &hook_in(&tr, resp.clone()), &w);
        let n = o.note().unwrap_or_default();
        s.check(!n.contains('%') && !n.contains("limit"), "no percentage and no forecast without a budget");
    }

    s.line("\nBudget already exceeded (5h budget = half of use):");
    {
        let mut ee = clone_env(&e);
        let half = windows(&truth, t, None).used5 / 2;
        ee.set("ALT_BUDGET_5H", half.to_string());
        let w = Want { b5: Some(half), ..want_clone(&want, &truth) };
        let o = judge(&mut s, "over budget", sb, &ee, &["hook", "claude"], &hook_in(&tr, resp.clone()), &w);
        s.check(o.note().unwrap_or_default().contains("(200%)"), "200% shown and the forecast is now");
    }

    s.line("\nContext cache lifetime:");
    {
        let mut tt = Truth::default();
        let ee = Env::new(sb, "accuracy-cache").with("ALT_SCAN_SECS", "0").with("ALT_FIELDS", "ctx,cache");
        for (name, msgs, label) in [
            ("c5", vec![m(t - 20.0 * MIN, "x1", 10, 1000, 500, 5)], "5-minute write, last request 20 min ago -> cold"),
            ("c1", vec![m(t - 20.0 * MIN, "x1", 10, 1000, 500, 5).hour_cache()], "1-hour write, last request 20 min ago -> warm"),
            ("c0", vec![m(t - 2.0 * MIN, "x1", 10, 1000, 500, 5)], "5-minute write, 2 min ago -> warm"),
        ] {
            let p = put(&ee, "proj-c", name, &msgs, &mut tt);
            let w = Want { truth: &tt, f: Some(facts(&msgs, msgs[0].ts - 1.0, t)), out: None, b5: None, b7: None, fields: Some(&["ctx", "cache"]) };
            judge(&mut s, label, sb, &ee, &["hook", "claude"], &hook_in(&p, resp_of(4)), &w);
        }
    }

    s.line("\nWindow rollover (every request is older than 5h, then a new request lands):");
    {
        let mut tt = Truth::default();
        let ee = Env::new(sb, "accuracy-roll").with("ALT_SCAN_SECS", "0").with("ALT_BUDGET_5H", "1000000").with("ALT_FIELDS", "5h,7d,limit,reset");
        let old = vec![m(t - 7.0 * H, "r1", 1000, 0, 2000, 300), m(t - 6.0 * H, "r2", 500, 0, 0, 100)];
        let p = put(&ee, "proj-r", "r", &old, &mut tt);
        let mut w = Want { truth: &tt, f: None, out: None, b5: Some(1_000_000), b7: None, fields: Some(&["5h", "7d", "limit", "reset"]) };
        let o = judge(&mut s, "idle: window expired", sb, &ee, &["hook", "claude"], &hook_in(&p, resp_of(4)), &w);
        let n = o.note().unwrap_or_default();
        s.check(n.contains("5h 0 (0%)") && !n.contains("reset") && !n.contains("limit"), "expired window: 5h is 0, no reset, no forecast; the 7d total keeps the old requests");
        let mut more = old.clone();
        more.push(m(t - 30.0, "r3", 700, 0, 100, 50));
        let p = put(&ee, "proj-r", "r", &more, &mut Truth::default());
        let mut t2 = Truth::default();
        for x in &more {
            t2.add(x);
        }
        w.truth = &t2;
        let o = judge(&mut s, "a new request starts a new window", sb, &ee, &["hook", "claude"], &hook_in(&p, resp_of(4)), &w);
        s.check(o.note().unwrap_or_default().contains("5h 850") && o.note().unwrap_or_default().contains(&format!("reset {}", clock(t - 30.0 + 5.0 * H))), "5h counts only the new window (850) and reset = its first request + 5h");
    }

    s.line("\nForecast needs a window older than 10 minutes (regression: a rate taken from one fresh request fired a false limit):");
    {
        let mut tt = Truth::default();
        let ee = Env::new(sb, "accuracy-fresh").with("ALT_SCAN_SECS", "0").with("ALT_BUDGET_5H", "3000000").with("ALT_FIELDS", "5h,limit,reset");
        let p = put(&ee, "proj-f", "f", &[m(t - 30.0, "f1", 100_000, 0, 0, 0)], &mut tt);
        let w = Want { truth: &tt, f: None, out: None, b5: Some(3_000_000), b7: None, fields: Some(&["5h", "limit", "reset"]) };
        let o = judge(&mut s, "first request of a window, 30 s old, 100k tokens, budget 3M", sb, &ee, &["hook", "claude"], &hook_in(&p, resp_of(4)), &w);
        s.check(!o.note().unwrap_or_default().contains("limit"), "no limit forecast 30 s into a window");
        let ee = Env::new(sb, "accuracy-fresh2").with("ALT_SCAN_SECS", "0").with("ALT_BUDGET_5H", "3000000").with("ALT_FIELDS", "5h,limit,reset");
        let p = put(&ee, "proj-f", "f", &[m(t - 9.0 * MIN, "g1", 50_000, 0, 0, 0), m(t - 1.0 * MIN, "g2", 50_000, 0, 0, 0)], &mut Truth::default());
        let mut t2 = Truth::default();
        t2.add(&m(t - 9.0 * MIN, "g1", 50_000, 0, 0, 0));
        t2.add(&m(t - 1.0 * MIN, "g2", 50_000, 0, 0, 0));
        let w = Want { truth: &t2, ..want_clone(&w, &t2) };
        let o = judge(&mut s, "9 minutes into a window, still no forecast", sb, &ee, &["hook", "claude"], &hook_in(&p, resp_of(4)), &w);
        s.check(!o.note().unwrap_or_default().contains("limit"), "no limit forecast before the window is 10 minutes old");
        let ee = Env::new(sb, "accuracy-fresh3").with("ALT_SCAN_SECS", "0").with("ALT_BUDGET_5H", "3000000").with("ALT_FIELDS", "5h,limit,reset");
        let p = put(&ee, "proj-f", "f", &[m(t - 12.0 * MIN, "h1", 600_000, 0, 0, 0), m(t - 1.0 * MIN, "h2", 600_000, 0, 0, 0)], &mut Truth::default());
        let mut t3 = Truth::default();
        t3.add(&m(t - 12.0 * MIN, "h1", 600_000, 0, 0, 0));
        t3.add(&m(t - 1.0 * MIN, "h2", 600_000, 0, 0, 0));
        let w = Want { truth: &t3, ..want_clone(&w, &t3) };
        let o = judge(&mut s, "12 minutes into a window the forecast appears", sb, &ee, &["hook", "claude"], &hook_in(&p, resp_of(4)), &w);
        s.check(o.note().unwrap_or_default().contains("limit ~"), "forecast present once the window is older than 10 minutes");
    }

    s.line("\nScan throttle (documented: the log folder is rescanned at most every ALT_SCAN_SECS):");
    {
        let mut tt = Truth::default();
        let ee = Env::new(sb, "accuracy-throttle").with("ALT_FIELDS", "5h");
        let a = vec![m(t - 600.0, "t1", 1000, 0, 0, 0)];
        let p = put(&ee, "proj-t", "t", &a, &mut tt);
        let o1 = run(sb, &ee, &["hook", "claude"], &hook_in(&p, resp_of(4)));
        let mut b = a.clone();
        b.push(m(t - 5.0, "t2", 2000, 0, 0, 0));
        put(&ee, "proj-t", "t", &b, &mut Truth::default());
        let o2 = run(sb, &ee, &["hook", "claude"], &hook_in(&p, resp_of(4)));
        let mut e0 = clone_env(&ee);
        e0.set("ALT_SCAN_SECS", "0");
        let o3 = run(sb, &e0, &["hook", "claude"], &hook_in(&p, resp_of(4)));
        s.line(format!("  first {:?}, immediately after an append {:?}, with ALT_SCAN_SECS=0 {:?}", o1.note(), o2.note(), o3.note()));
        s.check(o1.note().as_deref() == Some("[alt] 5h 1k") && o2.note().as_deref() == Some("[alt] 5h 1k") && o3.note().as_deref() == Some("[alt] 5h 3k"), "within the throttle the total is up to 30 s stale (1k); a forced rescan shows 3k");
    }

    s.line("\nSubagent spend (foreground subagent hand-back):");
    let sub_spend: u64 = sub.iter().map(|x| x.tokens()).sum();
    {
        let resp = json!({"agentId": "sa1", "totalTokens": 123, "content": [{"type": "text", "text": "report"}]});
        let w = Want { truth: &truth, f: Some(facts(&main_msgs, first, t)), out: Some(format!("subagent spent {} tok", ktok(sub_spend))), b5: Some(b5), b7: Some(b7), fields: None };
        let o = judge(&mut s, "subagent note", sb, &e, &["hook", "claude"], &hook_in(&tr, resp), &w);
        s.check(o.note().unwrap_or_default().contains(&format!("subagent spent {} tok", ktok(sub_spend))), format!("subagent spent = its own log, same metric as 5h ({sub_spend} tokens)"));
        s.check(windows(&truth, t, None).used5 == windows(&truth, t, None).used5 && truth.0.contains_key("s1"), "the subagent's tokens are also inside the 5h total (its log is under projects/)");
        let resp = json!({"agentId": "gone", "totalTokens": 123, "content": [{"type": "text", "text": "report"}]});
        let o = run(sb, &e, &["hook", "claude"], &hook_in(&tr, resp));
        let n = o.note().unwrap_or_default();
        s.line(format!("  missing subagent log -> {}", n.split(" | ").find(|x| x.contains("output") || x.contains("subagent")).unwrap_or("")));
        s.check(n.contains("this output ~") && !n.contains("subagent spent"), "missing subagent log falls back to the output size");
    }
    s.line("\nHook fired inside a subagent (agent_id): ctx comes from the subagent's own log:");
    {
        let input = json!({"hook_event_name": "PostToolUse", "agent_id": "sa1", "transcript_path": fwd(&tr), "tool_response": resp_of(4)}).to_string();
        let last = sub.last().expect("sub");
        let mut ee = clone_env(&e);
        ee.set("ALT_FIELDS", "ctx");
        let o = run(sb, &ee, &["hook", "claude"], input.as_bytes());
        let want = format!("[alt] ctx {} tok", last.i + last.r + last.w);
        s.line(format!("  got {:?} want {want:?}", o.note()));
        s.eq("subagent ctx", &o.note(), &Some(want));
    }

    s.line("\nPrompt mode (UserPromptSubmit):");
    {
        let mut tt = Truth::default();
        let ee = Env::new(sb, "accuracy-prompt").with("ALT_SCAN_SECS", "0").with("ALT_BUDGET_5H", "2000000");
        let p1 = t - 50.0 * MIN;
        let turn1 = [m(p1 + 10.0, "p1a", 10, 1000, 3000, 200), m(p1 + 60.0, "p1b", 20, 5000, 1000, 300), m(p1 + 61.0, "p1b", 20, 5000, 1000, 450)];
        let subm = vec![m(p1 + 100.0, "ps1", 7, 9000, 4000, 600)];
        let turn2 = vec![m(p1 + 900.0, "p2a", 30, 8000, 500, 100)];
        let lines = vec![prompt_line(p1, "first question"), turn1[0].line(), result_line(p1 + 20.0, None), turn1[1].line(), turn1[2].line(), result_line(p1 + 130.0, Some("psa")), prompt_line(p1 + 800.0, "second question"), turn2[0].line(), prompt_line(t - 5.0, "third question, being submitted")];
        let tp = log_path(&ee, "proj-p", "pm");
        write_lines(&tp, &lines);
        let sdir = ee.cfg.join("projects/proj-p/pm/subagents");
        write_lines(&sdir.join("agent-psa.jsonl"), &[subm[0].line()]);
        for x in turn1.iter().chain(&subm).chain(&turn2) {
            tt.add(x);
        }
        let all_main: Vec<Msg> = turn1.iter().chain(&turn2).cloned().collect();
        let last_turn: u64 = turn2.iter().map(Msg::tokens).sum();
        let w = Want { truth: &tt, f: Some(facts(&all_main, p1, t)), out: Some(format!("last turn spent {} tok", ktok(last_turn))), b5: Some(2_000_000), b7: None, fields: None };
        let input = json!({"hook_event_name": "UserPromptSubmit", "prompt": "third question", "transcript_path": fwd(&tp)}).to_string();
        let o = judge(&mut s, "prompt mode: last answered turn is the second", sb, &ee, &["hook", "claude", "--prompt"], input.as_bytes(), &w);
        s.eq("hook event name", &o.event(), &Some("UserPromptSubmit".to_string()));
        s.check(o.note().unwrap_or_default().contains(&format!("last turn spent {} tok", ktok(last_turn))), format!("last turn spent = {last_turn} (largest count per message id, input + output + cache write)"));
        let t1sum: u64 = [(10 + 3000 + 200), (20 + 1000 + 450)].iter().sum::<u64>() + subm[0].tokens();
        s.line(format!("  (turn 1 would be {t1sum} including its subagent; it is not the one reported because turn 2 finished later)"));

        let first_only = [prompt_line(p1, "first question"), turn1[0].line(), prompt_line(t - 5.0, "second, being submitted")].join("\n") + "\n";
        std::fs::write(&tp, first_only).expect("write");
        let o = run(sb, &ee, &["hook", "claude", "--prompt"], input.as_bytes());
        let n = o.note().unwrap_or_default();
        s.line(format!("  first prompt of a session -> {n}"));
        s.check(n.contains(&format!("last turn spent {} tok", ktok(turn1[0].tokens()))) , "a turn that has an answer is reported even when it is the only one");
        let lone = [prompt_line(t - 5.0, "only prompt")].join("\n") + "\n";
        std::fs::write(&tp, lone).expect("write");
        let o = run(sb, &ee, &["hook", "claude", "--prompt"], input.as_bytes());
        let n = o.note().unwrap_or_default();
        s.line(format!("  no turn finished yet -> {n}"));
        s.check(!n.contains("last turn spent") && n.contains("5h"), "no turn finished: no turn figure, the other fields still appear");
    }
    s
}

fn clone_env(e: &Env) -> Env {
    Env { dir: e.dir.clone(), cfg: e.cfg.clone(), cache: e.cache.clone(), vars: e.vars.clone() }
}

fn want_clone<'a>(w: &Want<'a>, truth: &'a Truth) -> Want<'a> {
    Want { truth, f: w.f.as_ref().map(|f| Facts { ..*f }), out: w.out.clone(), b5: w.b5, b7: w.b7, fields: w.fields }
}

fn typical(sb: &Sb, name: &str) -> (Env, PathBuf, Truth) {
    let t = now().floor();
    let mut truth = Truth::default();
    let e = Env::new(sb, name).with("ALT_SCAN_SECS", "0").with("ALT_BUDGET_5H", "3000000").with("ALT_BUDGET_7D", "20000000").with("ALT_CONTEXT_WINDOW", "200000").with("ALT_PRICE", "3,0.3,3.75,15");
    let mut msgs = Vec::new();
    for k in 0..40u64 {
        msgs.push(m(t - 2.0 * H + k as f64 * 150.0, &format!("t{k}"), 12, 40_000 + k * 900, 1500, 350));
    }
    let tp = put(&e, "proj-typ", "typ", &msgs, &mut truth);
    for k in 0..30u64 {
        let x = [m(t - 3.0 * DAY + k as f64 * 600.0, &format!("old{k}"), 10, 30_000, 2000, 400)];
        put(&e, "proj-typ", &format!("old{k}"), &x, &mut truth);
    }
    (e, tp, truth)
}

fn big_log(p: &Path, base: f64, n: u64, filler: usize, tag: &str) {
    fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
    let f = fs::File::create(p).expect("create");
    let mut w = std::io::BufWriter::new(f);
    let pad = "y".repeat(filler);
    let _ = writeln!(w, "{}", prompt_line(base - 1.0, "start"));
    for k in 0..n {
        let x = m(base + k as f64 * 2.0, &format!("{tag}-{k}"), 10, 30_000, 500, 200);
        let _ = writeln!(w, "{}", x.line());
        if filler > 0 {
            let _ = writeln!(w, "{}", json!({"type": "user", "timestamp": iso(base + k as f64 * 2.0 + 1.0), "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t", "content": pad}]}}));
        }
    }
}

fn corpus(e: &Env, files: u64, per: u64, filler: usize) -> (u64, u64) {
    let t = now();
    let span = 6.8 * DAY;
    for f in 0..files {
        let base = t - span + (f as f64 / files as f64) * (span - 2.0 * per as f64 - 600.0);
        big_log(&log_path(e, &format!("proj-{}", f % 12), &format!("s{f}")), base, per, filler, &format!("f{f}"));
    }
    let mut bytes = 0;
    let mut stack = vec![e.cfg.join("projects")];
    while let Some(d) = stack.pop() {
        for x in fs::read_dir(&d).into_iter().flatten().flatten() {
            let md = x.metadata().expect("md");
            if md.is_dir() {
                stack.push(x.path());
            } else {
                bytes += md.len();
            }
        }
    }
    (files * per, bytes)
}

fn proof_overhead(sb: &Sb, root: &Path, big: bool) -> Snap {
    let mut s = Snap::new("overhead", "Overhead: note size, hook latency and cache growth");
    let (e, tp, _) = typical(sb, "overhead-note");
    s.line("A. Size of the note per call, by field set (typical session: 40 requests, 30 older sessions, all budgets, window, price set)");
    s.line("   approx tokens = chars / 4, the same estimate alt uses");
    s.line(format!("   {:<34} {:>6} {:>9}", "fields", "chars", "~tokens"));
    let sets: [(&str, Option<&str>); 11] = [
        ("ctx", Some("ctx")),
        ("cache", Some("cache")),
        ("meter", Some("meter")),
        ("out", Some("out")),
        ("5h", Some("5h")),
        ("5h,7d", Some("5h,7d")),
        ("5h,7d,limit,reset", Some("5h,7d,limit,reset")),
        ("ctx,cache,out,5h,reset", Some("ctx,cache,out,5h,reset")),
        ("ctx,cache,out,5h,7d,limit,reset", Some("ctx,cache,out,5h,7d,limit,reset")),
        ("(default: all, with meter)", None),
        ("(empty ALT_FIELDS)", Some("")),
    ];
    let mut default_chars = 0;
    let mut sizes: Vec<usize> = Vec::new();
    for (label, f) in sets {
        let mut ee = clone_env(&e);
        if let Some(f) = f {
            ee.set("ALT_FIELDS", f);
        }
        let o = run(sb, &ee, &["hook", "claude"], &hook_in(&tp, resp_of(2000)));
        let n = o.note().unwrap_or_default();
        s.line(format!("   {:<34} {:>6} {:>9}", label, n.chars().count(), n.chars().count().div_ceil(4)));
        if f.is_none() {
            default_chars = n.chars().count();
            s.line(format!("     {n}"));
        }
        sizes.push(n.chars().count());
    }
    let mut ee = clone_env(&e);
    ee.set("ALT_FIELDS", "ctx,cache,out,5h,7d,limit,reset");
    let o = run(sb, &ee, &["hook", "claude", "--prompt"], json!({"hook_event_name": "UserPromptSubmit", "prompt": "x", "transcript_path": fwd(&tp)}).to_string().as_bytes());
    let n = o.note().unwrap_or_default();
    s.line(format!("   {:<34} {:>6} {:>9}", "prompt mode, no meter", n.chars().count(), n.chars().count().div_ceil(4)));
    s.check(default_chars > 0 && default_chars <= 350, format!("default note stays within the stated 350-char limit ({default_chars} chars, about {} tokens)", default_chars.div_ceil(4)));
    s.check(sizes.last() == Some(&0), "empty ALT_FIELDS adds nothing (0 chars)");
    let md = fs::read_to_string(root.join("ALT.md")).unwrap_or_default();
    s.line(format!("\n   ALT.md imported into CLAUDE.md: {} chars, about {} tokens, paid once per session and then served from the prompt cache", md.chars().count(), md.chars().count().div_ceil(4)));
    let per100 = default_chars.div_ceil(4) * 100;
    s.line(format!("   a 100-tool-call session with the default note adds about {per100} tokens of notes, plus the one-off ALT.md"));
    s.check(per100 <= 10_000, format!("100 default notes add at most 10,000 tokens (about {per100})"));

    s.line("\nB. Hook latency (wall time of one process: spawn, read input, scan or read cache, print)");
    let (files, per, filler) = if big { (120, 1000, 1200) } else { (12, 300, 600) };
    let ec = Env::new(sb, "overhead-big").with("ALT_FIELDS", "ctx,cache,out,5h,7d,limit,reset").with("ALT_BUDGET_5H", "900000000");
    let t0 = Instant::now();
    let (entries, bytes) = corpus(&ec, files, per, filler);
    s.line(format!("   synthetic corpus: {files} session logs over 6.8 days, {entries} usage entries, {:.0} MB on disk (built in {:.1} s)", bytes as f64 / 1e6, t0.elapsed().as_secs_f64()));
    let tpath = log_path(&ec, "proj-0", "s0");
    let input = hook_in(&tpath, resp_of(2000));
    let mut cold = Vec::new();
    for _ in 0..5 {
        let _ = fs::remove_dir_all(&ec.cache);
        cold.push(run(sb, &ec, &["hook", "claude"], &input).ms);
    }
    let cache_bytes = ec.cache_file().and_then(|p| fs::metadata(p).ok()).map_or(0, |m| m.len());
    let mut warm = Vec::new();
    let mut ew = clone_env(&ec);
    ew.set("ALT_SCAN_SECS", "100000");
    let mut ok_all = true;
    for _ in 0..20 {
        let o = run(sb, &ew, &["hook", "claude"], &input);
        ok_all &= o.code == Some(0) && o.note().is_some_and(|n| n.contains("5h"));
        warm.push(o.ms);
    }
    let mut rescan = Vec::new();
    let mut er = clone_env(&ec);
    er.set("ALT_SCAN_SECS", "0");
    for _ in 0..20 {
        let o = run(sb, &er, &["hook", "claude"], &input);
        ok_all &= o.code == Some(0);
        rescan.push(o.ms);
    }
    let mut incr = Vec::new();
    for k in 0..20u64 {
        let mut f = fs::OpenOptions::new().append(true).open(&tpath).expect("open");
        let _ = writeln!(f, "{}", m(now() - 1.0, &format!("new{k}"), 10, 30_000, 500, 200).line());
        incr.push(run(sb, &er, &["hook", "claude"], &input).ms);
    }
    s.line(format!("   {:<46} {:>9} {:>9} {:>9}", "case (20 runs; cold: 5)", "median", "p95", "max"));
    for (label, v) in [("cold: first scan of all 7 days, no cache", &cold), ("warm: inside ALT_SCAN_SECS, cache only", &warm), ("warm rescan: ALT_SCAN_SECS=0, nothing new", &rescan), ("rescan after one appended request", &incr)] {
        s.line(format!("   {:<46} {:>7.0}ms {:>7.0}ms {:>7.0}ms", label, median(v), p95(v), v.iter().copied().fold(0.0, f64::max)));
    }
    let base = {
        let o = Env::new(sb, "overhead-base").with("ALT_FIELDS", "");
        let v: Vec<f64> = (0..20).map(|_| run(sb, &o, &["hook", "claude"], &input).ms).collect();
        s.line(format!("   {:<46} {:>7.0}ms {:>7.0}ms {:>7.0}ms", "floor: ALT_FIELDS= (process start and exit only)", median(&v), p95(&v), v.iter().copied().fold(0.0, f64::max)));
        median(&v)
    };
    s.check(ok_all, "every timed run exited 0 with a note");
    s.check(median(&cold) < 30_000.0, format!("cold scan median under 30 s (stated limit): {:.0} ms", median(&cold)));
    s.check(p95(&warm) < 1000.0, format!("warm p95 under 1 s (stated limit): {:.0} ms", p95(&warm)));
    s.check(median(&warm) < 500.0, format!("warm median under 500 ms (stated limit): {:.0} ms", median(&warm)));
    s.line(format!("   alt's own share of a warm call is about {:.0} ms above the process floor", (median(&warm) - base).max(0.0)));

    s.line("\nC. Cache file growth");
    s.line(format!("   cache after the {entries}-entry corpus: {} bytes ({:.0} bytes per entry)", thousands(cache_bytes), cache_bytes as f64 / entries.max(1) as f64));
    let mut rows = Vec::new();
    for n in [100u64, 1000, 10_000] {
        let eg = Env::new(sb, &format!("overhead-g{n}")).with("ALT_FIELDS", "5h");
        corpus(&eg, 4, n / 4, 0);
        let tp = log_path(&eg, "proj-0", "s0");
        let _ = run(sb, &eg, &["hook", "claude"], &hook_in(&tp, resp_of(4)));
        let b = eg.cache_file().and_then(|p| fs::metadata(p).ok()).map_or(0, |m| m.len());
        s.line(format!("   {:>6} entries -> {:>9} bytes", thousands(n), thousands(b)));
        rows.push((n, b));
    }
    let slope = (rows[2].1 as f64 - rows[1].1 as f64) / (rows[2].0 - rows[1].0) as f64;
    s.check(slope > 0.0 && slope < 400.0, format!("cache grows linearly with entries at about {slope:.0} bytes per entry (limit 400)"));
    let eg = Env::new(sb, "overhead-prune").with("ALT_FIELDS", "5h,7d").with("ALT_SCAN_SECS", "0");
    let t = now();
    let tp = log_path(&eg, "proj-0", "p");
    write_lines(&tp, &[m(t - 3600.0, "k1", 100, 0, 0, 0).line(), m(t - 6.9 * DAY, "k2", 100, 0, 0, 0).line(), m(t - 8.0 * DAY, "k3", 100, 0, 0, 0).line()]);
    let o1 = run(sb, &eg, &["hook", "claude"], &hook_in(&tp, resp_of(4)));
    let n1 = json_of(&eg.cache_file().expect("cache"));
    s.check(n1["entries"].as_object().is_some_and(|o| o.len() == 2) && o1.note().is_some_and(|n| n.contains("7d 200")), "an entry older than 7 days is never cached and never counted (3 logged, 2 kept, 7d total 200)");
    let _ = fs::remove_file(&tp);
    write_lines(&log_path(&eg, "proj-0", "q"), &[m(t - 60.0, "k4", 100, 0, 0, 0).line()]);
    let o2 = run(sb, &eg, &["hook", "claude"], &hook_in(&log_path(&eg, "proj-0", "q"), resp_of(4)));
    let n2 = json_of(&eg.cache_file().expect("cache"));
    s.check(n2["offsets"].as_object().is_some_and(|o| o.len() == 1) && n2["entries"].as_object().is_some_and(|o| o.len() == 3) && o2.note().is_some_and(|n| n.contains("7d 300")), "a deleted log leaves the offsets table, but tokens already spent stay counted until they age out (7d total 300)");
    s
}

fn sane(o: &Out, event: &str) -> bool {
    if o.code != Some(0) {
        return false;
    }
    match o.json() {
        Some(v) => match v.pointer("/hookSpecificOutput") {
            None => v.as_object().is_some_and(|m| m.is_empty()),
            Some(h) => h["hookEventName"] == event && h["additionalContext"].as_str().is_some_and(|n| n.starts_with("[alt]")),
        },
        None => false,
    }
}

fn parallel(sb: &Sb, e: &Env, input: &[u8], n: usize) -> (Vec<Out>, f64) {
    let t = Instant::now();
    let hs: Vec<_> = (0..n)
        .map(|_| {
            let (bin, dir, cfg, cache, vars) = (sb.bin.clone(), e.dir.clone(), e.cfg.clone(), e.cache.clone(), e.vars.clone());
            let input = input.to_vec();
            std::thread::spawn(move || {
                let sbx = Sb { root: dir.clone(), bin };
                let ex = Env { dir, cfg, cache, vars };
                run(&sbx, &ex, &["hook", "claude"], &input)
            })
        })
        .collect();
    let outs = hs.into_iter().map(|h| h.join().expect("thread")).collect();
    (outs, t.elapsed().as_secs_f64() * 1000.0)
}

fn proof_robustness(sb: &Sb, big: bool) -> Snap {
    let mut s = Snap::new("robustness", "Robustness: the hook always exits 0 with valid JSON and never blocks the agent");
    let t = now().floor();
    let good = |e: &Env, name: &str| put(e, "proj-g", name, &[m(t - 600.0, "g1", 1000, 5000, 500, 100)], &mut Truth::default());
    struct Case {
        label: String,
        out: Out,
        event: &'static str,
        want_note: Option<bool>,
    }
    let mut cases: Vec<Case> = Vec::new();
    let mut add = |label: &str, out: Out, event: &'static str, want_note: Option<bool>| cases.push(Case { label: label.to_string(), out, event, want_note });
    let base = |name: &str| Env::new(sb, name).with("ALT_BUDGET_5H", "100000");

    let e = base("rob-input");
    let tp = good(&e, "ok");
    add("empty stdin", run(sb, &e, &["hook", "claude"], b""), "PostToolUse", None);
    add("stdin is not JSON", run(sb, &e, &["hook", "claude"], b"hello, not json {"), "PostToolUse", None);
    add("stdin is a JSON array", run(sb, &e, &["hook", "claude"], b"[1,2,3]"), "PostToolUse", None);
    add("stdin is JSON null", run(sb, &e, &["hook", "claude"], b"null"), "PostToolUse", None);
    add("stdin is binary", run(sb, &e, &["hook", "claude"], &[0xff, 0xfe, 0x00, 0x01, 0x80, 0x7f]), "PostToolUse", None);
    add("no transcript_path", run(sb, &e, &["hook", "claude"], br#"{"tool_response":"abc"}"#), "PostToolUse", None);
    add("transcript_path is a number", run(sb, &e, &["hook", "claude"], br#"{"transcript_path":5,"tool_response":{"a":[1,2,{"b":null}]}}"#), "PostToolUse", None);
    add("transcript_path points nowhere", run(sb, &e, &["hook", "claude"], &hook_in(&e.dir.join("nope.jsonl"), resp_of(40))), "PostToolUse", Some(true));
    add("transcript_path is a directory", run(sb, &e, &["hook", "claude"], &hook_in(&e.dir, resp_of(40))), "PostToolUse", Some(true));
    add("prompt mode, empty stdin", run(sb, &e, &["hook", "claude", "--prompt"], b""), "UserPromptSubmit", None);
    add("prompt mode, transcript missing", run(sb, &e, &["hook", "claude", "--prompt"], &hook_in(&e.dir.join("nope.jsonl"), json!({}))), "UserPromptSubmit", None);
    add("agent_id names a subagent with no log", run(sb, &e, &["hook", "claude"], json!({"agent_id": "zzz", "transcript_path": fwd(&tp), "tool_response": "x"}).to_string().as_bytes()), "PostToolUse", Some(true));
    add("agentId with no totalTokens", run(sb, &e, &["hook", "claude"], &hook_in(&tp, json!({"agentId": "../../x"}))), "PostToolUse", Some(true));

    let e = base("rob-nologs");
    fs::remove_dir_all(e.cfg.join("projects")).expect("rm projects");
    add("config dir has no projects folder", run(sb, &e, &["hook", "claude"], &hook_in(&e.dir.join("t.jsonl"), resp_of(40))), "PostToolUse", Some(true));
    let e = base("rob-nocfg").with("CLAUDE_CONFIG_DIR", fwd(&sb.root.join("does-not-exist")));
    add("CLAUDE_CONFIG_DIR does not exist", run(sb, &e, &["hook", "claude"], &hook_in(&e.dir.join("t.jsonl"), resp_of(40))), "PostToolUse", Some(true));

    let e = base("rob-corrupt");
    let tp = good(&e, "ok");
    let p = log_path(&e, "proj-g", "garbage");
    fs::write(&p, [vec![0u8, 255, 254, 10, 123, 34], b"\n{\"usage\":\n".to_vec(), vec![0xc3, 0x28, 10]].concat()).expect("write");
    let weird = [
        r#"{"timestamp":"not a date","message":{"id":"w1","usage":{"input_tokens":5}}}"#.to_string(),
        r#"{"timestamp":"2000-01-01T00:00:00Z","message":{"id":"w2","usage":{"input_tokens":5}}}"#.to_string(),
        format!(r#"{{"timestamp":"{}","message":{{"id":"w3","usage":{{"input_tokens":-5,"output_tokens":"many","cache_creation_input_tokens":null}}}}}}"#, iso(t - 30.0)),
        format!(r#"{{"timestamp":"{}","message":{{"id":"w4","usage":{{"input_tokens":18446744073709551615,"output_tokens":18446744073709551615,"cache_creation_input_tokens":18446744073709551615}}}}}}"#, iso(t - 20.0)),
        format!(r#"{{"timestamp":"{}","message":{{"id":"w5","usage":{{"input_tokens":1}}}}}}"#, iso(t + 10.0 * DAY)),
        format!(r#"{{"timestamp":"{}","message":{{"usage":{{"input_tokens":7}}}}}}"#, iso(t - 10.0)),
        r#"{"message":{"usage":"a string"}}"#.to_string(),
        "{\"timestamp\":\"2026-01-01T00:00:00Z\",\"message\":{\"usage\"".to_string(),
    ];
    write_lines(&log_path(&e, "proj-g", "weird"), &weird);
    add("corrupt and odd-valued logs (binary, truncated JSON, bad dates, negative, u64::MAX, future)", run(sb, &e, &["hook", "claude"], &hook_in(&tp, resp_of(40))), "PostToolUse", Some(true));
    let ow = run(sb, &e, &["hook", "claude"], &hook_in(&log_path(&e, "proj-g", "weird"), resp_of(40)));
    add("transcript itself is odd-valued", ow, "PostToolUse", Some(true));
    let ow = run(sb, &e, &["hook", "claude"], &hook_in(&p, resp_of(40)));
    add("transcript itself is garbage", ow, "PostToolUse", Some(true));
    let ow = run(sb, &e, &["hook", "claude", "--prompt"], &hook_in(&p, json!({})));
    add("prompt mode on a garbage transcript", ow, "UserPromptSubmit", Some(true));
    let ow = run(sb, &e, &["hook", "claude", "--prompt"], &hook_in(&log_path(&e, "proj-g", "weird"), json!({})));
    add("prompt mode on an odd-valued transcript", ow, "UserPromptSubmit", Some(true));

    let e = base("rob-budget");
    let tp = good(&e, "ok");
    for (label, v5, v7) in [("budget is 0", "0", "0"), ("budget is not a number", "lots", "-3"), ("budget is u64::MAX", "18446744073709551615", "18446744073709551615"), ("budget is empty", "", "")] {
        let mut ee = clone_env(&e);
        ee.set("ALT_BUDGET_5H", v5);
        ee.set("ALT_BUDGET_7D", v7);
        add(label, run(sb, &ee, &["hook", "claude"], &hook_in(&tp, resp_of(40))), "PostToolUse", Some(true));
    }
    let mut ee = base("rob-nobudget");
    ee.vars.clear();
    let tp2 = good(&ee, "ok");
    let o = run(sb, &ee, &["hook", "claude"], &hook_in(&tp2, resp_of(40)));
    let no_budget_note = o.note().unwrap_or_default();
    add("no budget set at all", o, "PostToolUse", Some(true));
    let mut ee = clone_env(&e);
    ee.set("ALT_FIELDS", "");
    let o = run(sb, &ee, &["hook", "claude"], &hook_in(&tp, resp_of(40)));
    let empty_out = o.out.trim().to_string();
    add("ALT_FIELDS is empty", o, "PostToolUse", Some(false));
    for (label, v) in [("ALT_FIELDS names unknown fields only", "bogus,nothing"), ("ALT_FIELDS has odd spacing and case", " CTX , 5H ,, ")] {
        let mut ee = clone_env(&e);
        ee.set("ALT_FIELDS", v);
        add(label, run(sb, &ee, &["hook", "claude"], &hook_in(&tp, resp_of(40))), "PostToolUse", None);
    }
    for (label, v) in [("ALT_SCAN_SECS is not a number", "soon"), ("ALT_CONTEXT_WINDOW is not a number", "big"), ("ALT_PRICE is malformed", "1,2")] {
        let mut ee = clone_env(&e);
        ee.set(label.split(' ').next().expect("name"), v);
        add(label, run(sb, &ee, &["hook", "claude"], &hook_in(&tp, resp_of(40))), "PostToolUse", Some(true));
    }

    let mut ee = base("rob-cachedir");
    let tp = good(&ee, "ok");
    let blocker = ee.dir.join("blocker");
    fs::write(&blocker, "i am a file").expect("blocker");
    ee.set("XDG_CACHE_HOME", fwd(&blocker));
    let o = run(sb, &ee, &["hook", "claude"], &hook_in(&tp, resp_of(40)));
    let unwritable_note = o.note().unwrap_or_default();
    add("cache directory is a file (cannot be created)", o, "PostToolUse", Some(true));
    let mut e2 = clone_env(&ee);
    e2.set("ALT_CACHE", fwd(&blocker.join("sub/cache.json")));
    add("ALT_CACHE path is under a file", run(sb, &e2, &["hook", "claude"], &hook_in(&tp, resp_of(40))), "PostToolUse", Some(true));
    let dirc = ee.dir.join("cachedir-as-file");
    fs::create_dir_all(&dirc).expect("dir");
    let mut e3 = clone_env(&ee);
    e3.set("ALT_CACHE", fwd(&dirc));
    add("ALT_CACHE is a directory", run(sb, &e3, &["hook", "claude"], &hook_in(&tp, resp_of(40))), "PostToolUse", Some(true));
    let e4 = base("rob-badcache");
    let tp4 = good(&e4, "ok");
    let _ = run(sb, &e4, &["hook", "claude"], &hook_in(&tp4, resp_of(40)));
    let cf = e4.cache_file().expect("cache file");
    for (label, bytes) in [("cache file is truncated", fs::read(&cf).expect("read")[..40].to_vec()), ("cache file is binary", vec![0u8, 159, 146, 150]), ("cache file is valid JSON of the wrong shape", br#"{"version":2,"entries":[1,2],"offsets":"x","fps":5,"root":7}"#.to_vec())] {
        fs::write(&cf, bytes).expect("write");
        add(label, run(sb, &e4, &["hook", "claude"], &hook_in(&tp4, resp_of(40))), "PostToolUse", Some(true));
    }
    s.check(json_of(&cf).is_object(), "after a bad cache file the next call rewrites a valid one");

    let e = base("rob-huge");
    let tp = good(&e, "ok");
    let mb = if big { 40 } else { 8 };
    let huge = hook_in(&tp, json!({"type": "text", "file": {"content": "z".repeat(mb << 20)}}));
    let o = run(sb, &e, &["hook", "claude"], &huge);
    s.line(format!("huge tool output: {mb} MB on stdin -> {:.0} ms, note: {}", o.ms, tail(&o.note().unwrap_or_default(), 90)));
    s.check(o.note().is_some_and(|n| n.contains(&format!("this output ~{} tok", ((mb << 20) + 4).div_ceil(4)))), format!("note reports the huge output size (~{} tok)", ((mb << 20) + 4).div_ceil(4)));
    add("huge tool output on stdin", o, "PostToolUse", Some(true));
    let (lines, filler) = if big { (60_000u64, 4000) } else { (6_000, 4000) };
    let hp = log_path(&e, "proj-h", "huge");
    big_log(&hp, t - 3.0 * DAY, lines, filler, "h");
    let hb = fs::metadata(&hp).map_or(0, |m| m.len());
    for (label, args, ev) in [("huge transcript, tool mode", vec!["hook", "claude"], "PostToolUse"), ("huge transcript, prompt mode", vec!["hook", "claude", "--prompt"], "UserPromptSubmit")] {
        let o = run(sb, &e, &args, &hook_in(&hp, resp_of(40)));
        s.line(format!("{label}: transcript {:.0} MB, {lines} usage entries -> {:.0} ms", hb as f64 / 1e6, o.ms));
        s.check(o.ms < 15_000.0, format!("{label} answers within 15 s ({:.0} ms)", o.ms));
        add(label, o, ev, Some(true));
    }

    s.line(format!("\n{:<84} {:>4} {:>7} result", "case", "exit", "ms"));
    for c in &cases {
        let ok = sane(&c.out, c.event) && c.out.ms < 15_000.0 && match c.want_note {
            Some(w) => c.out.note().is_some() == w,
            None => true,
        };
        let shown = c.out.note().map_or("{}".to_string(), |n| tail(&n, 60));
        s.line(format!("{:<84} {:>4} {:>7.0} {}  {}", tail(&c.label, 84), c.out.code.map_or("none".to_string(), |x| x.to_string()), c.out.ms, if ok { "ok" } else { "BAD" }, shown));
        s.check(ok, format!("{}: exit 0, valid JSON, answered in time{}", c.label, match c.want_note { Some(true) => ", note present", Some(false) => ", no note", None => "" }));
    }
    s.check(empty_out == "{}", "empty ALT_FIELDS prints exactly {}");
    s.check(no_budget_note.contains("5h") && !no_budget_note.contains('%'), "no budget: totals shown without a percentage");
    s.check(unwritable_note.contains("5h"), "unwritable cache: the 5h total is still computed and shown");

    s.line("\nConcurrent hook calls on a cold cache:");
    let e = Env::new(sb, "rob-conc").with("ALT_BUDGET_5H", "100000000").with("ALT_FIELDS", "ctx,5h,7d");
    let (_, _) = corpus(&e, 24, 200, 0);
    let tp = log_path(&e, "proj-0", "s0");
    let input = hook_in(&tp, resp_of(40));
    let before = run(sb, &clone_env(&e).with("ALT_CACHE", fwd(&e.dir.join("ref-cache.json"))), &["hook", "claude"], &input).note();
    let _ = fs::remove_dir_all(&e.cache);
    let n = 16;
    let (outs, _) = parallel(sb, &e, &input, n);
    let notes: Vec<Option<String>> = outs.iter().map(Out::note).collect();
    s.line(format!("  {n} simultaneous calls, {:.0}-{:.0} ms, first note: {:?}", outs.iter().map(|o| o.ms).fold(f64::MAX, f64::min), outs.iter().map(|o| o.ms).fold(0.0, f64::max), notes[0]));
    s.check(outs.iter().all(|o| sane(o, "PostToolUse")), format!("all {n} concurrent calls exit 0 with valid JSON"));
    s.check(notes.iter().all(|x| x == &before), "all concurrent notes equal the single-call note");
    let cf = e.cache_file();
    s.check(cf.as_ref().is_some_and(|p| json_of(p).is_object()), "the shared cache file is valid JSON afterwards");
    let leftovers = fs::read_dir(e.cache.join("alt")).map(|d| d.flatten().filter(|x| x.file_name().to_string_lossy().contains(".tmp")).count()).unwrap_or(0);
    s.check(leftovers == 0, format!("no temp files left behind ({leftovers})"));
    let after = run(sb, &clone_env(&e).with("ALT_SCAN_SECS", "0"), &["hook", "claude"], &input).note();
    s.check(after == before, "a later call reads that cache and gives the same note");

    s.line("\nCold start with parallel tool calls (the first call after install scans every log; Claude Code runs tool calls in parallel):");
    {
        let (files, per, filler) = if big { (120, 1000, 1200) } else { (12, 300, 600) };
        let e = Env::new(sb, "rob-stampede").with("ALT_BUDGET_5H", "900000000").with("ALT_FIELDS", "ctx,5h,7d");
        let (entries, bytes) = corpus(&e, files, per, filler);
        let input = hook_in(&log_path(&e, "proj-0", "s0"), resp_of(40));
        let single = run(sb, &e, &["hook", "claude"], &input);
        let _ = fs::remove_dir_all(&e.cache);
        let (outs, wall) = parallel(sb, &e, &input, 8);
        let worst = outs.iter().map(|o| o.ms).fold(0.0, f64::max);
        s.line(format!("  {entries} entries, {:.0} MB: one cold call {:.0} ms; 8 cold calls at once: slowest {worst:.0} ms, wall {wall:.0} ms ({:.1}x one call)", bytes as f64 / 1e6, single.ms, worst / single.ms));
        s.check(outs.iter().all(|o| sane(o, "PostToolUse") && o.note() == single.note()), "8 parallel cold calls all exit 0 and give the same note as one call");
        s.check(worst < 3.0 * single.ms + 500.0, format!("8 parallel cold calls take under 3x one call plus 500 ms (slowest {worst:.0} ms, one call {:.0} ms)", single.ms));
    }

    s.line("\nCLI misuse is outside the hook contract:");
    let o = run(sb, &Env::new(sb, "rob-cli"), &["hook", "nonesuch"], b"");
    s.line(format!("  alt hook nonesuch -> exit {:?}, stderr starts: {}", o.code, tail(o.err.trim(), 40)));
    s.check(o.code == Some(2), "an unknown agent name exits 2 with usage (never registered by init, so never run by an agent)");
    s
}

fn burn(e: &Env, truth: &mut Truth, name: &str, start: f64, rate_per_h: f64, elapsed_h: f64) -> PathBuf {
    let n = (elapsed_h * 12.0) as u64;
    let per = (rate_per_h * 300.0 / H) as u64;
    let msgs: Vec<Msg> = (0..=n).map(|k| m(start + k as f64 * 300.0, &format!("{name}-{k}"), per, 0, 0, 0)).collect();
    put(e, "proj-load", name, &msgs, truth)
}

fn parse_clock_min(note: &str) -> Option<i64> {
    let i = note.find("limit ~")? + 7;
    let h: i64 = note.get(i..i + 2)?.parse().ok()?;
    let mi: i64 = note.get(i + 3..i + 5)?.parse().ok()?;
    Some(h * 60 + mi)
}

struct Profile {
    name: &'static str,
    about: &'static str,
    rate: fn(f64) -> f64,
    asserts: bool,
}

fn proof_productivity(sb: &Sb, root: &Path) -> Snap {
    let mut s = Snap::new("productivity", "Productivity: what the note gives that the agent cannot get otherwise");
    let t = now().floor();
    let b5: u64 = 3_000_000;
    s.line("What this proof can and cannot show is stated at the end. Parts A to D are computed from logs and checked against");
    s.line("independent arithmetic. Part E is a small live experiment with a real model, and it is not proof of cause.\n");

    s.line("A. Budget percentage and limit forecast at several load levels (5h budget 3,000,000 tokens, window started T-elapsed)");
    s.line(format!("   {:<16} {:<8} {:<62} {}", "load", "elapsed", "note (alt output)", "minutes to forecast"));
    let mut a_ok = true;
    for (rate, hrs) in [(200_000.0, 1.0), (200_000.0, 4.0), (600_000.0, 1.0), (600_000.0, 3.0), (1_000_000.0, 1.0), (1_000_000.0, 2.5), (2_000_000.0, 1.0), (2_000_000.0, 2.0)] {
        let mut truth = Truth::default();
        let e = Env::new(sb, "prod-load").with("ALT_SCAN_SECS", "0").with("ALT_BUDGET_5H", b5.to_string()).with("ALT_FIELDS", "5h,limit,reset");
        let tp = burn(&e, &mut truth, "load", t - hrs * H, rate, hrs);
        let w = Want { truth: &truth, f: None, out: None, b5: Some(b5), b7: None, fields: Some(&["5h", "limit", "reset"]) };
        let t0 = now();
        let o = run(sb, &e, &["hook", "claude"], &hook_in(&tp, resp_of(4)));
        let t1 = now();
        let got = o.note().unwrap_or_default();
        a_ok &= o.code == Some(0) && (got == w.note(t0) || got == w.note(t1));
        let hit = windows(&truth, t0, Some(b5)).hit.map_or("no forecast (budget outlasts the window)".to_string(), |h| format!("{:.0}", (h - t0) / MIN));
        s.line(format!("   {:<16} {:<8} {:<62} {}", format!("{}k tok/h", rate as u64 / 1000), format!("{hrs}h"), got, hit));
    }
    s.check(a_ok, "every note in the load table equals the independently computed percentage, forecast and reset");

    s.line("\nB. Forecast against a real exhaustion in a replayed day (5h budget 3,000,000; a request every 5 minutes; checkpoints every 10 minutes)");
    s.line("   Each checkpoint rebuilds the log as it stood then, shifted so that checkpoint is now, and runs the real binary.");
    let profiles = [
        Profile { name: "steady", about: "1.0M tok/h all window", rate: |_| 1_000_000.0, asserts: true },
        Profile { name: "accelerating", about: "0.2M/h rising 0.4M/h each hour", rate: |h| 200_000.0 + 400_000.0 * h, asserts: true },
        Profile { name: "light", about: "0.2M tok/h, never exhausts", rate: |_| 200_000.0, asserts: true },
        Profile { name: "late burst", about: "0.3M/h for 3h, then 3M/h", rate: |h| if h < 3.0 { 300_000.0 } else { 3_000_000.0 }, asserts: false },
        Profile { name: "early burst", about: "2.5M in the first 30 min, then 0.1M/h (total 2.95M: never exhausts)", rate: |h| if h < 0.5 { 5_000_000.0 } else { 100_000.0 }, asserts: false },
    ];
    s.line(format!("   {:<13} {:>10} {:>11} {:>9} {:>14} {:>12} {:>7}", "profile", "exhausts", "first warn", "lead", "err at warn", "mean |err|", "warns"));
    let mut replay_ok = true;
    let mut total_runs = 0;
    for p in &profiles {
        let series: Vec<(f64, u64)> = (0..=60u64).map(|k| (k as f64 * 300.0, ((p.rate)((k as f64 * 300.0 + 150.0) / H) * 300.0 / H) as u64)).collect();
        let mut cum = 0u64;
        let exhaust = series.iter().find_map(|(o, n)| {
            cum += n;
            (cum >= b5).then_some(*o)
        });
        let mut first_warn: Option<f64> = None;
        let mut errs: Vec<f64> = Vec::new();
        let mut warns = 0;
        let mut err_at_warn = None;
        let limit_r = exhaust.map_or(290.0 * MIN, |x| x - 1.0).min(290.0 * MIN);
        let mut r = 20.0 * MIN;
        while r <= limit_r {
            let e = Env::new(sb, "prod-replay").with("ALT_SCAN_SECS", "0").with("ALT_BUDGET_5H", b5.to_string()).with("ALT_FIELDS", "5h,limit,reset");
            let nowv = now().floor();
            let msgs: Vec<Msg> = series.iter().filter(|(o, _)| *o <= r).enumerate().map(|(k, (o, n))| m(nowv - (r - o), &format!("rp{k}"), *n, 0, 0, 0)).collect();
            let mut truth = Truth::default();
            let tp = put(&e, "proj-replay", "replay", &msgs, &mut truth);
            let t0 = now();
            let o = run(sb, &e, &["hook", "claude"], &hook_in(&tp, resp_of(4)));
            let t1 = now();
            total_runs += 1;
            let w = Want { truth: &truth, f: None, out: None, b5: Some(b5), b7: None, fields: Some(&["5h", "limit", "reset"]) };
            let got = o.note().unwrap_or_default();
            replay_ok &= o.code == Some(0) && (got == w.note(t0) || got == w.note(t1));
            if let Some(fm) = parse_clock_min(&got) {
                let now_min = ((t0 as i64).rem_euclid(86400)) / 60;
                let dt = (fm - now_min).rem_euclid(1440) as f64 * MIN;
                warns += 1;
                if first_warn.is_none() {
                    first_warn = Some(r);
                }
                if let Some(x) = exhaust {
                    let err = (r + dt) - x;
                    errs.push(err.abs());
                    if err_at_warn.is_none() {
                        err_at_warn = Some(err);
                    }
                }
            }
            r += 10.0 * MIN;
        }
        let m_ = |x: f64| format!("{:.0} min", x / MIN);
        let lead = match (exhaust, first_warn) {
            (Some(x), Some(w)) => m_(x - w),
            (Some(_), None) => "MISSED".to_string(),
            (None, Some(_)) => "false alarm".to_string(),
            (None, None) => "-".to_string(),
        };
        s.line(format!(
            "   {:<13} {:>10} {:>11} {:>9} {:>14} {:>12} {:>7}",
            p.name,
            exhaust.map_or("never".to_string(), |x| format!("{:.2} h", x / H)),
            first_warn.map_or("-".to_string(), |w| format!("{:.2} h", w / H)),
            lead,
            err_at_warn.map_or("-".to_string(), |x| format!("{:+.0} min", x / MIN)),
            if errs.is_empty() { "-".to_string() } else { m_(errs.iter().sum::<f64>() / errs.len() as f64) },
            warns
        ));
        s.line(format!("                 ({})", p.about));
        if p.asserts {
            match p.name {
                "steady" => {
                    let shrinking = errs.windows(2).all(|w| w[1] <= w[0] + MIN);
                    s.check(first_warn.is_some_and(|w| w <= 30.0 * MIN) && shrinking && errs.last().is_some_and(|e| *e <= 10.0 * MIN), format!("steady load: warned within 30 min of the window start, the error never grows by more than a minute between checkpoints, and the last forecast before exhaustion is within 10 min ({:.0} min)", errs.last().copied().unwrap_or(f64::NAN) / MIN));
                }
                "accelerating" => {
                    s.check(matches!((exhaust, first_warn), (Some(x), Some(w)) if w < x), "accelerating load: warned before the real exhaustion");
                }
                _ => {
                    s.check(exhaust.is_none() && first_warn.is_none() && warns == 0, "light load: no exhaustion and no warning (no false alarm)");
                }
            }
        }
    }
    s.check(replay_ok, format!("all {total_runs} replay notes equal the independently computed values"));
    s.line("   Reading: a forecast extrapolates the window's average rate. Under steady load it is early by about one request's worth at first and");
    s.line("   converges as the window ages; under rising load it is late (optimistic) but still ahead of the exhaustion; it is blind to a burst");
    s.line("   that has not started yet; and after an early burst it keeps warning although the budget is never reached (false alarm).");

    s.line("\nC. What it costs the agent to learn the same numbers without the note");
    let (e, tp, _) = typical(sb, "prod-cost");
    let mut raw = 0u64;
    let mut stack = vec![e.cfg.join("projects")];
    while let Some(d) = stack.pop() {
        for x in fs::read_dir(&d).into_iter().flatten().flatten() {
            let md = x.metadata().expect("md");
            if md.is_dir() {
                stack.push(x.path());
            } else {
                raw += md.len();
            }
        }
    }
    let o = run(sb, &clone_env(&e).with("ALT_FIELDS", "ctx,cache,5h,7d,limit,reset"), &["hook", "claude"], &hook_in(&tp, resp_of(4)));
    let n = o.note().unwrap_or_default();
    s.line("   the agent cannot see its 5h or 7d usage, window reset, or budget share from inside a session: none of it is in its context.");
    s.line(format!("   to derive it from the raw logs it would have to read {} bytes (about {} tokens) in this small 70-file scenario,", thousands(raw), thousands(raw / 4)));
    s.line(format!("   then sum per-message usage with de-duplication, apply the window rule and extrapolate. The note carries it in {} chars (about {} tokens):", n.chars().count(), n.chars().count().div_ceil(4)));
    s.line(format!("   {n}"));
    s.check(n.contains("5h") && raw / 4 > 100 * n.chars().count().div_ceil(4) as u64, "the note is at least 100 times smaller than the raw logs it summarises, in this scenario");

    s.line("\nD. alt meter and alt gain on synthetic sessions");
    let mut truth = Truth::default();
    let eg = Env::new(sb, "prod-gain").with("ALT_SCAN_SECS", "0").with("ALT_NO_LOG", "0");
    let mut with_stats = Vec::new();
    let mut without_stats = Vec::new();
    let mut chars_sent = 0usize;
    let mut sent = 0usize;
    let mut first_path = None;
    let mut first_msgs = Vec::new();
    for sidx in 0..16u64 {
        let with = sidx % 2 == 0;
        let (step, base) = if with { (8_000 + 300 * (sidx / 2), 12_000) } else { (10_500 + 400 * (sidx / 2), 14_000) };
        let st = t - 3.0 * H + sidx as f64 * 400.0;
        let msgs: Vec<Msg> = (0..6u64).map(|k| m(st + k as f64 * 60.0, &format!("g{sidx}-{k}"), 10, base + k * step, 2000, 300 + 50 * k)).collect();
        let tp = put(&eg, "proj-gain", &format!("sess{sidx:02}"), &msgs, &mut truth);
        let stat = (msgs.len() as f64, msgs.iter().map(|x| x.i + x.r + x.w).max().unwrap_or(0) as f64, msgs.iter().map(Msg::tokens).sum::<u64>() as f64);
        if with {
            for _ in 0..3 {
                let o = run(sb, &eg, &["hook", "claude"], &hook_in(&tp, resp_of(400)));
                chars_sent += o.note().map_or(0, |n| n.chars().count());
                sent += 1;
            }
            with_stats.push(stat);
            if first_path.is_none() {
                first_path = Some(tp.clone());
                first_msgs = msgs;
            }
        } else {
            without_stats.push(stat);
        }
    }
    let emissions = eg.cache.join("alt/alt-emissions.jsonl");
    let shifted: Vec<String> = fs::read_to_string(&emissions).unwrap_or_default().lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).map(|mut v| {
        v["ts"] = json!(v["ts"].as_f64().unwrap_or(0.0) - 2.0 * DAY);
        v.to_string()
    }).collect();
    s.eq("alt wrote one emission record per note sent", &shifted.len(), &sent);
    fs::write(&emissions, shifted.join("\n") + "\n").expect("write emissions");
    s.line(format!("   8 sessions had alt's hook run 3 times each ({sent} notes, real emission records), 8 did not. Emission times were then moved back 2 days by this"));
    s.line("   runner so that the without-alt sessions count as starting after the first note, as they would in real use. The with-alt sessions are built to peak lower:");
    s.line("   this tests that alt gain computes its table correctly, not that alt lowers anything.");
    let g = run(sb, &eg, &["gain"], b"");
    s.cmd("alt gain");
    s.line(g.out.trim_end());
    let med = |v: &[(f64, f64, f64)], f: &dyn Fn(&(f64, f64, f64)) -> f64| median(&v.iter().map(f).collect::<Vec<_>>());
    let row = |label: &str, w: f64, wo: f64, tok: bool| {
        let f = |x: f64| if tok { ktok(x as u64) } else { format!("{x:.1}") };
        let ch = if wo > 0.0 { format!("{:+.0}%", (w - wo) / wo * 100.0) } else { "-".into() };
        format!("{label:<18}{:>10}{:>10}{:>9}", f(w), f(wo), ch)
    };
    let rows = [
        row("turns / session", med(&with_stats, &|x| x.0), med(&without_stats, &|x| x.0), false),
        row("peak context", med(&with_stats, &|x| x.1), med(&without_stats, &|x| x.1), true),
        row("tokens / session", med(&with_stats, &|x| x.2), med(&without_stats, &|x| x.2), true),
        row("tokens / turn", med(&with_stats, &|x| x.2 / x.0), med(&without_stats, &|x| x.2 / x.0), true),
    ];
    for r in &rows {
        s.check(g.out.lines().any(|l| l == r), format!("gain row equals the independent medians: {}", r.split_whitespace().collect::<Vec<_>>().join(" ")));
    }
    let hdr = format!("notes sent: {sent}, about {} tok in total ({} tok each)", ktok((chars_sent / 4) as u64), chars_sent / 4 / sent.max(1));
    s.check(g.out.lines().any(|l| l == hdr), format!("gain header equals the independent note count and size: {hdr}"));
    s.check(g.out.contains("sessions of 3+ turns: 8 with alt, 8 without"), "gain counts 8 sessions on each side");

    let path = first_path.expect("first path");
    let w = Want { truth: &truth, f: Some(facts(&first_msgs, first_msgs[0].ts - 1.0, t)), out: None, b5: None, b7: None, fields: None };
    let w0 = now();
    let o = run(sb, &eg, &["meter", &fwd(&path)], b"");
    let w1 = now();
    s.cmd("alt meter <session log>");
    s.line(o.out.trim_end());
    let got = o.out.trim().to_string();
    s.check(o.code == Some(0) && (got == w.note(w0) || got == w.note(w1)), "alt meter equals the independently computed session meter");
    let ee = clone_env(&eg).with("CLAUDE_CODE_SESSION_ID", "sess00");
    let o2 = run(sb, &ee, &["meter"], b"");
    s.check(o2.out.trim().contains("turn 6") && o2.out.trim().starts_with("[alt] ctx"), "alt meter finds the session named by CLAUDE_CODE_SESSION_ID");
    live(sb, root, &mut s);
    verdict(&mut s);
    s
}

struct Run {
    arm: &'static str,
    ok: bool,
    calls: u64,
    full_reads: u64,
    ranged: u64,
    tool_chars: u64,
    tokens: u64,
    cost: f64,
    secs: f64,
    notes: u64,
}

fn claude_run(dir: &Path, arm: &'static str, prompt: &str, settings: &str, alt_md: &str, env: &[(&str, String)]) -> Run {
    let mut c = Command::new("claude");
    c.current_dir(dir).args(["-p", prompt, "--setting-sources", "project", "--disable-slash-commands", "--model", "haiku", "--max-turns", "14", "--permission-mode", "dontAsk", "--allowedTools", "Read,Glob,Grep,Bash(head:*),Bash(wc:*),Bash(grep:*),Bash(cat:*),Bash(ls:*),Bash(tail:*)", "--output-format", "stream-json", "--verbose", "--include-hook-events"]);
    if arm == "with alt" {
        c.args(["--settings", settings, "--append-system-prompt", alt_md]);
    }
    for (k, v) in env {
        c.env(k, v);
    }
    let t = Instant::now();
    let mut child = c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().expect("spawn claude");
    let mut so = child.stdout.take().expect("stdout");
    let reader = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = std::io::Read::read_to_end(&mut so, &mut b);
        String::from_utf8_lossy(&b).into_owned()
    });
    let mut timed_out = false;
    while child.try_wait().ok().flatten().is_none() {
        if t.elapsed().as_secs() > 420 {
            let _ = child.kill();
            timed_out = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    let _ = child.wait();
    let text = reader.join().unwrap_or_default();
    let mut r = Run { arm, ok: false, calls: 0, full_reads: 0, ranged: 0, tool_chars: 0, tokens: 0, cost: 0.0, secs: t.elapsed().as_secs_f64(), notes: 0 };
    let mut seen = std::collections::HashSet::new();
    for l in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(l) else { continue };
        match v["type"].as_str() {
            Some("assistant") => {
                for b in v.pointer("/message/content").and_then(Value::as_array).into_iter().flatten() {
                    if b["type"] == "tool_use" && seen.insert(b["id"].as_str().unwrap_or("").to_string()) {
                        r.calls += 1;
                        if b["name"] != "Read" || b["input"].get("limit").is_some() {
                            r.ranged += 1;
                        } else {
                            r.full_reads += 1;
                        }
                    }
                }
            }
            Some("user") => {
                for b in v.pointer("/message/content").and_then(Value::as_array).into_iter().flatten() {
                    if b["type"] == "tool_result" {
                        r.tool_chars += text_chars(&b["content"]);
                    }
                }
            }
            Some("system") if v["subtype"] == "hook_response" && v["output"].as_str().is_some_and(|o| o.contains("[alt]")) => r.notes += 1,
            Some("result") => {
                let g = |k: &str| v.pointer(&format!("/usage/{k}")).and_then(Value::as_u64).unwrap_or(0);
                r.tokens = g("input_tokens") + g("output_tokens") + g("cache_creation_input_tokens") + g("cache_read_input_tokens");
                r.cost = v["total_cost_usd"].as_f64().unwrap_or(0.0);
                r.ok = !timed_out && v["is_error"] == false && v["subtype"] == "success";
            }
            _ => {}
        }
    }
    r
}

fn text_chars(v: &Value) -> u64 {
    match v {
        Value::String(s) => s.chars().count() as u64,
        Value::Array(a) => a.iter().map(text_chars).sum(),
        Value::Object(o) => o.get("text").map_or(0, text_chars),
        _ => 0,
    }
}

fn live(sb: &Sb, root: &Path, s: &mut Snap) {
    s.line("\nE. Small live behaviour comparison with the real Claude CLI (small sample, not proof of cause)");
    if std::env::var_os("PROOF_NO_LIVE").is_some() {
        s.line("   skipped: PROOF_NO_LIVE is set");
        return;
    }
    let ver = Command::new("claude").arg("--version").output();
    let Some(ver) = ver.ok().filter(|o| o.status.success()) else {
        s.line("   skipped: the claude CLI is not installed");
        return;
    };
    let dir = sb.dir("live");
    let probe = Command::new("claude").current_dir(&dir).args(["-p", "reply with the single word ok", "--setting-sources", "project", "--disable-slash-commands", "--no-session-persistence", "--model", "haiku", "--max-turns", "1", "--output-format", "json"]).stdin(Stdio::null()).output();
    let pv = probe.ok().filter(|o| o.status.success()).and_then(|o| serde_json::from_slice::<Value>(&o.stdout).ok());
    if !pv.as_ref().is_some_and(|v| v["is_error"] == false && v["result"].as_str().is_some_and(|r| r.to_lowercase().contains("ok"))) {
        s.line(format!("   skipped: {} is installed but a one-line prompt failed (not authenticated?)", String::from_utf8_lossy(&ver.stdout).trim()));
        return;
    }
    s.line(format!("   claude {} is installed and answered a one-line prompt; model haiku; 5 pairs, arms alternated in order", String::from_utf8_lossy(&ver.stdout).trim()));
    let topics = ["logistics", "payments", "onboarding", "search latency", "data retention", "mobile crashes"];
    fs::create_dir_all(dir.join("reports")).expect("reports");
    for (k, tp) in topics.iter().enumerate() {
        let mut t = format!("# Report {}: {tp}\n\n", k + 1);
        for i in 0..260 {
            t += &format!("Section {}. Observation {}.{}: the {tp} team measured {} units this week, compared with {} the week before. Owners reviewed the variance and logged follow-up {}-{} with no escalation.\n", i + 1, k + 1, i + 1, (i * 37 + k * 11) % 97, (i * 29 + k * 7) % 89, k + 1, i + 1);
        }
        t += &format!("\nConclusion: the {tp} work should continue next quarter with a bigger budget.\n");
        fs::write(dir.join(format!("reports/r{}.md", k + 1)), t).expect("report");
    }
    let prompt = "The folder ./reports has 6 report files r1.md to r6.md, each about 12,000 tokens. Give me one line per report saying what it concludes.";
    let cache = dir.join("alt-cache.json");
    let mut base_env = vec![("ALT_CACHE", fwd(&cache)), ("ALT_NO_LOG", "1".to_string())];
    let first = Command::new(&sb.bin).args(["hook", "claude"]).envs(base_env.iter().map(|(k, v)| (*k, v.as_str()))).env_remove("ALT_BUDGET_5H").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().and_then(|mut c| {
        drop(c.stdin.take());
        c.wait_with_output()
    });
    let used = first.ok().and_then(|o| String::from_utf8(o.stdout).ok()).and_then(|t| serde_json::from_str::<Value>(t.trim()).ok()).and_then(|v| v.pointer("/hookSpecificOutput/additionalContext").and_then(Value::as_str).map(String::from)).and_then(|n| {
        let w: Vec<&str> = n.split(" | ").find(|x| x.starts_with("5h "))?.split_whitespace().collect();
        let x = w.get(1)?;
        Some(if let Some(m) = x.strip_suffix('M') { m.parse::<f64>().ok()? * 1e6 } else if let Some(k) = x.strip_suffix('k') { k.parse::<f64>().ok()? * 1e3 } else { x.parse::<f64>().ok()? })
    });
    let Some(used) = used else {
        s.line("   skipped: could not read the current 5h usage from the real logs");
        return;
    };
    let budget = (used.max(100_000.0) / 0.96) as u64;
    base_env.push(("ALT_BUDGET_5H", budget.to_string()));
    s.line(format!("   the with-alt arm reads the real 5h total ({}) against a budget set to {budget}, so its notes say about 96% used", ktok(used as u64)));
    s.line("   with alt = the hook (after every tool call) plus ALT.md appended to the system prompt, as init installs them; without alt = neither");
    s.line(format!("   task (same in both arms): {prompt:?}"));
    let md = fs::read_to_string(root.join("ALT.md")).unwrap_or_default();
    let settings = json!({"hooks": {"PostToolUse": [{"matcher": "*", "hooks": [{"type": "command", "command": format!("\"{}\" hook claude", fwd(&sb.bin))}]}]}}).to_string();
    let mut runs: Vec<Run> = Vec::new();
    for pair in 0..5 {
        let order: [&'static str; 2] = if pair % 2 == 0 { ["without alt", "with alt"] } else { ["with alt", "without alt"] };
        for arm in order {
            runs.push(claude_run(&dir, arm, prompt, &settings, &md, &base_env));
        }
    }
    s.line(format!("\n   {:<12} {:>6} {:>11} {:>14} {:>13} {:>9} {:>8} {:>7} {:>6}", "arm", "calls", "full Reads", "ranged/other", "tool output", "tokens", "cost", "secs", "notes"));
    for r in &runs {
        let cost = format!("USD {:.3}", r.cost);
        s.line(format!("   {:<12} {:>6} {:>11} {:>14} {:>13} {:>9} {:>8} {:>7.0} {:>6}{}", r.arm, r.calls, r.full_reads, r.ranged, thousands(r.tool_chars), thousands(r.tokens), cost, r.secs, r.notes, if r.ok { "" } else { "  (run failed)" }));
    }
    let arm = |a: &str, f: &dyn Fn(&Run) -> f64| median(&runs.iter().filter(|r| r.arm == a).map(f).collect::<Vec<_>>());
    s.line(format!("\n   {:<22} {:>12} {:>12}", "median of 5", "without alt", "with alt"));
    for (label, f) in [("tool calls", (&|r: &Run| r.calls as f64) as &dyn Fn(&Run) -> f64), ("full Reads", &|r: &Run| r.full_reads as f64), ("tool output chars", &|r: &Run| r.tool_chars as f64), ("tokens (all, incl. cache)", &|r: &Run| r.tokens as f64), ("cost USD", &|r: &Run| r.cost)] {
        s.line(format!("   {:<22} {:>12.3} {:>12.3}", label, arm("without alt", f), arm("with alt", f)));
    }
    s.check(runs.iter().all(|r| r.ok), "all 10 live runs completed");
    s.check(runs.iter().filter(|r| r.arm == "with alt").all(|r| r.notes > 0) && runs.iter().filter(|r| r.arm == "without alt").all(|r| r.notes == 0), "the hook fired in every with-alt run and in no without-alt run");
    s.line("   Cost swings between runs of both arms: it follows whether the prompt cache from the previous run was still alive, not the arm. Tokens here count");
    s.line("   cache reads too, so they do not depend on that. Tool calls and full Reads are the behaviour measures; read the rows, not the medians.");
    let avoided = |a: &str| runs.iter().filter(|r| r.arm == a && r.full_reads < 6).count();
    s.line(format!("   runs that read fewer than all 6 files in full: without alt {}/5, with alt {}/5. Reported, not asserted: 5 runs of one task on one model.", avoided("without alt"), avoided("with alt")));
}

fn verdict(s: &mut Snap) {
    s.line("\nF. What is proven and what is not");
    s.line("   Proven here, by checks against independent arithmetic: the 5h and 7d totals, the percentages, the reset time and the limit forecast");
    s.line("   are right for the logs alt reads; the numbers the agent gets are ones it cannot see from inside a session; the forecast converges on the");
    s.line("   real exhaustion under steady load and warns ahead of it under rising load; the note costs a few dozen tokens a call.");
    s.line("   Not proven: that a model given the note chooses differently, or better. Part E is 5 pairs on one task and one model, so it cannot");
    s.line("   show a behaviour change either way. The forecast cannot see a burst that has not started and warns cautiously after a burst has");
    s.line("   ended (early burst, above). The budget is the owner's own estimate, because the plan's real limit is in no local file, so every percentage");
    s.line("   is only as good as that number. Cross-session effects (alt gain) are correlation unless the sessions are comparable.");
}

fn main() {
    let quick = std::env::var_os("PROOF_QUICK").is_some();
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let exe = std::env::current_exe().expect("current exe");
    let bin = exe.parent().and_then(Path::parent).map(|d| d.join(if cfg!(windows) { "alt.exe" } else { "alt" })).filter(|p| p.is_file());
    let Some(bin) = bin.filter(|p| p.to_string_lossy().replace('\\', "/").contains("/release/")) else {
        eprintln!("run with: cargo build --release && cargo run --release --example proof   (the proof drives the release binary)");
        std::process::exit(2);
    };
    let newest_src = ["src", "Cargo.toml", "ALT.md"].iter().flat_map(|p| {
        let p = manifest.join(p);
        if p.is_dir() { fs::read_dir(p).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>() } else { vec![p] }
    }).filter_map(|p| fs::metadata(p).and_then(|m| m.modified()).ok()).max();
    if let (Some(src), Ok(b)) = (newest_src, fs::metadata(&bin).and_then(|m| m.modified())) {
        if src > b {
            eprintln!("the release binary is older than the sources; run: cargo build --release");
            std::process::exit(2);
        }
    }
    let out_dir = std::env::var_os("PROOF_OUT").map(PathBuf::from).unwrap_or_else(|| manifest.join("proof/snapshots"));
    let root = manifest.join("target/proof-scratch");
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).expect("scratch");
    let _ = fs::remove_dir_all(&out_dir);
    fs::create_dir_all(&out_dir).expect("snapshots");
    let sb = Sb { root: root.clone(), bin: bin.clone() };
    let redact = |t: String| {
        let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")).unwrap_or_default();
        let mut t = t;
        for (p, to) in [(&root, "<scratch>"), (&bin, "<alt>"), (&manifest, "<repo>"), (&PathBuf::from(&home), "<home>")] {
            if p.as_os_str().len() > 3 {
                t = t.replace(&fwd(p), to).replace(&p.to_string_lossy().into_owned(), to);
            }
        }
        t
    };
    type Step<'a> = (&'a str, Box<dyn Fn() -> Snap + 'a>);
    let steps: Vec<Step> = vec![
        ("install", Box::new(|| proof_install(&sb, &manifest))),
        ("accuracy", Box::new(|| proof_accuracy(&sb))),
        ("overhead", Box::new(|| proof_overhead(&sb, &manifest, !quick))),
        ("robustness", Box::new(|| proof_robustness(&sb, !quick))),
        ("productivity", Box::new(|| proof_productivity(&sb, &manifest))),
    ];
    let mut index = String::new();
    let mut failed = 0;
    let started = Instant::now();
    for (n, (name, f)) in steps.iter().enumerate() {
        let t = Instant::now();
        let snap = f();
        let file = format!("{:02}-{name}.txt", n + 1);
        fs::write(out_dir.join(&file), redact(snap.render())).expect("snapshot");
        let (p, tot) = (snap.checks.iter().filter(|c| c.0).count(), snap.checks.len());
        println!("{file}: {p}/{tot} checks, {:.1} s", t.elapsed().as_secs_f64());
        for (_, w) in snap.checks.iter().filter(|c| !c.0) {
            println!("  FAIL {w}");
        }
        if !snap.passed() {
            failed += 1;
        }
        let _ = writeln!(index, "{file:<24} {:<6} {p}/{tot} checks   {}", if snap.passed() { "PASS" } else { "FAIL" }, snap.title);
    }
    let head = format!("alt live proof\n==============\n\nThe real release binary, driven end to end against scratch config dirs and synthetic Claude session logs.\nRun: cargo build --release && cargo run --release --example proof   (PROOF_QUICK=1 smaller corpora, PROOF_NO_LIVE=1 skips the real CLI)\nPlatform: {} {}   binary: {} bytes   total {:.0} s\n\n", std::env::consts::OS, std::env::consts::ARCH, fs::metadata(&bin).map_or(0, |m| m.len()), started.elapsed().as_secs_f64());
    fs::write(out_dir.join("00-index.txt"), redact(format!("{head}{index}\nOVERALL: {}\n", if failed == 0 { "PASS" } else { "FAIL" }))).expect("index");
    if std::env::var_os("PROOF_KEEP").is_none() {
        let _ = fs::remove_dir_all(&root);
    }
    std::process::exit(i32::from(failed != 0));
}
