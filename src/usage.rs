use crate::timeutil::parse_iso;
use serde_json::Value;
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

pub const H5: f64 = 5.0 * 3600.0;
pub const D7: f64 = 7.0 * 86400.0;
const MIN_FORECAST: f64 = 600.0;

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub ts: f64,
    pub tokens: u64,
}

/// (length, FNV hash) of the first n bytes of a file.
fn head_fp(f: &Path, n: u64) -> (u64, u64) {
    let mut buf = Vec::new();
    if let Ok(fh) = fs::File::open(f) {
        let _ = fh.take(n).read_to_end(&mut buf);
    }
    let h = buf.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3));
    (n, h)
}

fn walk(dir: &Path, since: f64, out: &mut Vec<PathBuf>, depth: u8) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(md) = e.metadata() else { continue };
        if md.is_dir() {
            if depth < 6 {
                walk(&p, since, out, depth + 1);
            }
        } else if p.extension().is_some_and(|x| x == "jsonl") {
            let m = md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs_f64());
            if m.is_none_or(|m| m >= since) {
                out.push(p);
            }
        }
    }
}

/// Bump when parsing rules change, so older caches are rebuilt instead of trusted.
const CACHE_VERSION: u64 = 2;

/// Parsed log state: how far each file was read, and the best usage seen per message id.
/// Repeated chunks of one message share an id; the largest count wins.
#[derive(Debug, Default, PartialEq)]
pub struct Cache {
    offsets: HashMap<String, u64>,
    entries: HashMap<String, Entry>,
    /// Fingerprint of each log's first bytes (length, hash), to spot a file replaced by new content.
    fps: HashMap<String, (u64, u64)>,
    /// When the logs were last walked; lets callers skip a rescan for a few seconds.
    pub scanned_at: f64,
    /// Log root this cache was built from; a different root starts fresh.
    pub root: String,
}

impl Cache {
    pub fn load(path: &Path, root: &str) -> Cache {
        let mut c = Cache { root: root.to_string(), ..Cache::default() };
        let Some(v) = fs::read_to_string(path).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { return c };
        // A cache from another format version may hold readings parsed by older rules: start fresh.
        if v["version"].as_u64() != Some(CACHE_VERSION) || v["root"].as_str() != Some(root) {
            return c;
        }
        c.scanned_at = v["scanned_at"].as_f64().unwrap_or(0.0);
        for (k, o) in v["offsets"].as_object().into_iter().flatten() {
            if let Some(n) = o.as_u64() {
                c.offsets.insert(k.clone(), n);
            }
        }
        for (k, e) in v["fps"].as_object().into_iter().flatten() {
            if let (Some(n), Some(h)) = (e[0].as_u64(), e[1].as_u64()) {
                c.fps.insert(k.clone(), (n, h));
            }
        }
        for (k, e) in v["entries"].as_object().into_iter().flatten() {
            if let (Some(ts), Some(t)) = (e[0].as_f64(), e[1].as_u64()) {
                c.entries.insert(k.clone(), Entry { ts, tokens: t });
            }
        }
        c
    }

    pub fn save(&self, path: &Path) {
        let entries: serde_json::Map<String, Value> =
            self.entries.iter().map(|(k, e)| (k.clone(), serde_json::json!([e.ts, e.tokens]))).collect();
        let v = serde_json::json!({"version": CACHE_VERSION, "root": self.root, "scanned_at": self.scanned_at, "offsets": self.offsets, "fps": self.fps, "entries": entries});
        let tmp = path.with_extension(format!("tmp{}", std::process::id()));
        if fs::write(&tmp, v.to_string()).is_ok() && fs::rename(&tmp, path).is_err() {
            let _ = fs::remove_file(&tmp);
        }
    }

    pub fn entries(&self) -> Vec<Entry> {
        self.entries.values().cloned().collect()
    }

    fn same_head(&self, key: &str, f: &Path) -> bool {
        match self.fps.get(key) {
            Some(&(n, h)) => head_fp(f, n) == (n, h),
            None => true,
        }
    }

    fn add(&mut self, id: String, e: Entry) {
        let cur = self.entries.entry(id).or_insert(e.clone());
        if e.tokens > cur.tokens {
            cur.tokens = e.tokens;
        }
    }

    /// Read only the bytes appended to each log since the last scan. Returns true if anything changed.
    pub fn scan(&mut self, root: &Path, since: f64) -> bool {
        let mut files = Vec::new();
        walk(root, since, &mut files, 0);
        let before = self.entries.len();
        let keys: std::collections::HashSet<String> = files.iter().map(|f| f.display().to_string()).collect();
        let off_before = self.offsets.len();
        self.offsets.retain(|k, _| keys.contains(k));
        self.fps.retain(|k, _| keys.contains(k));
        let mut changed = self.offsets.len() != off_before;
        for f in files {
            let key = f.display().to_string();
            let Ok(len) = fs::metadata(&f).map(|m| m.len()) else { continue };
            let mut off = self.offsets.get(&key).copied().unwrap_or(0);
            if len < off || !self.same_head(&key, &f) {
                off = 0;
            }
            if len == off {
                continue;
            }
            let Ok(mut fh) = fs::File::open(&f) else { continue };
            if fh.seek(SeekFrom::Start(off)).is_err() {
                continue;
            }
            let mut buf = Vec::new();
            if fh.read_to_end(&mut buf).is_err() {
                continue;
            }
            let used = buf.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
            let text = String::from_utf8_lossy(&buf[..used]);
            let mut pos = off;
            for line in text.split_inclusive('\n') {
                let at = pos;
                pos += line.len() as u64;
                if !line.contains("\"usage\"") {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
                let Some(u) = v.pointer("/message/usage") else { continue };
                let Some(ts) = v.get("timestamp").and_then(Value::as_str).and_then(parse_iso) else { continue };
                let g = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
                let tokens = g("input_tokens").saturating_add(g("output_tokens")).saturating_add(g("cache_creation_input_tokens"));
                let id = v
                    .pointer("/message/id")
                    .and_then(Value::as_str)
                    .map_or_else(|| format!("{key}:{at}"), String::from);
                self.add(id, Entry { ts, tokens });
            }
            if used > 0 {
                self.offsets.insert(key.clone(), off + used as u64);
                self.fps.insert(key, head_fp(&f, (off + used as u64).min(64)));
                changed = true;
            }
        }
        let n = self.entries.len();
        self.entries.retain(|_, e| e.ts >= since);
        changed || n != before || self.entries.len() != n
    }
}

/// Tokens one subagent log adds to the usage windows: the same metric as the 5h total
/// (input + output + cache creation, largest count per message id).
pub fn log_spend(path: &Path) -> Option<u64> {
    let text = String::from_utf8_lossy(&fs::read(path).ok()?).into_owned();
    let mut best: HashMap<String, u64> = HashMap::new();
    for (i, line) in text.lines().enumerate() {
        if !line.contains("\"usage\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let Some(u) = v.pointer("/message/usage") else { continue };
        let g = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
        let t = g("input_tokens").saturating_add(g("output_tokens")).saturating_add(g("cache_creation_input_tokens"));
        let id = v.pointer("/message/id").and_then(Value::as_str).map_or_else(|| format!("line{i}"), String::from);
        let e = best.entry(id).or_insert(0);
        *e = (*e).max(t);
    }
    if best.is_empty() { None } else { Some(best.values().fold(0u64, |a, b| a.saturating_add(*b))) }
}

/// Tokens the last finished turn of a transcript cost: from the last real user prompt that was
/// answered to the end, in the same metric as the 5h total. A prompt with no reply yet is the one
/// being submitted, so it is skipped. None when no turn has finished.
pub fn last_turn_spend(path: &Path) -> Option<u64> {
    let text = String::from_utf8_lossy(&fs::read(path).ok()?).into_owned();
    let mut prompts: Vec<usize> = Vec::new();
    let mut spend: Vec<(usize, String, u64)> = Vec::new();
    let mut agents: Vec<(usize, String)> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if v.get("isSidechain").and_then(Value::as_bool).unwrap_or(false) {
            continue;
        }
        match v.get("type").and_then(Value::as_str) {
            Some("user") if !v.get("isCompactSummary").and_then(Value::as_bool).unwrap_or(false)
                && v.pointer("/origin/kind").and_then(Value::as_str) != Some("task-notification")
                && v.get("promptSource").and_then(Value::as_str) != Some("system")
                && !v.get("isMeta").and_then(Value::as_bool).unwrap_or(false) => {
                let tool_result = v.pointer("/message/content").and_then(Value::as_array).is_some_and(|a| a.iter().any(|b| b.get("type").and_then(Value::as_str) == Some("tool_result")));
                if !tool_result {
                    prompts.push(i);
                } else if let Some(a) = v.pointer("/toolUseResult/agentId").and_then(Value::as_str) {
                    agents.push((i, a.to_string()));
                }
            }
            Some("assistant") => {
                let Some(u) = v.pointer("/message/usage") else { continue };
                let g = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
                let t = g("input_tokens").saturating_add(g("output_tokens")).saturating_add(g("cache_creation_input_tokens"));
                let id = v.pointer("/message/id").and_then(Value::as_str).map_or_else(|| format!("line{i}"), String::from);
                spend.push((i, id, t));
            }
            _ => {}
        }
    }
    let last_answered = prompts.iter().rposition(|p| spend.iter().any(|(i, _, _)| i > p))?;
    let start = prompts[last_answered];
    let end = prompts.get(last_answered + 1).copied().unwrap_or(usize::MAX);
    let mut best: HashMap<&str, u64> = HashMap::new();
    for (i, id, t) in &spend {
        if *i > start && *i < end {
            let e = best.entry(id).or_insert(0);
            *e = (*e).max(*t);
        }
    }
    // Subagents run in this turn keep their own logs beside the session log.
    let dir = path.with_extension("").join("subagents");
    let mut sub: HashMap<String, u64> = HashMap::new();
    for (i, a) in &agents {
        if *i > start && *i < end {
            let Ok(t) = fs::read(dir.join(format!("agent-{a}.jsonl"))) else { continue };
            for line in String::from_utf8_lossy(&t).lines() {
                let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
                let Some(u) = v.pointer("/message/usage") else { continue };
                if v.get("type").and_then(Value::as_str) != Some("assistant") {
                    continue;
                }
                let g = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
                let n = g("input_tokens").saturating_add(g("output_tokens")).saturating_add(g("cache_creation_input_tokens"));
                let id = v.pointer("/message/id").and_then(Value::as_str).map_or_else(|| format!("{a}:{line}"), |s| format!("{a}:{s}"));
                let e = sub.entry(id).or_insert(0);
                *e = (*e).max(n);
            }
        }
    }
    let total = best.values().chain(sub.values()).fold(0u64, |a, b| a.saturating_add(*b));
    Some(total)
}

/// A session's running totals, as the session meter shows them.
#[derive(Debug, Default, PartialEq)]
pub struct Meter {
    pub turn: u64,
    /// All input tokens, cached reads and cache writes included.
    pub input: u64,
    pub cached: u64,
    pub written: u64,
    pub output: u64,
    pub first_ts: Option<f64>,
    pub last_ts: Option<f64>,
    /// Largest context any request had.
    pub peak: u64,
}

/// Totals over one transcript: a turn is one model response (largest usage per message id).
pub fn session_meter(path: &Path) -> Option<Meter> {
    let text = String::from_utf8_lossy(&fs::read(path).ok()?).into_owned();
    let in_subagent_log = path.components().any(|c| c.as_os_str() == "subagents");
    let mut per: HashMap<String, [u64; 4]> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut m = Meter::default();
    for (i, line) in text.lines().enumerate() {
        if m.first_ts.is_none() {
            if let Some(ts) = line.find("\"timestamp\"").and_then(|_| serde_json::from_str::<Value>(line).ok()).and_then(|v| v.get("timestamp").and_then(Value::as_str).and_then(crate::timeutil::parse_iso)) {
                m.first_ts = Some(ts);
            }
        }
        if !line.contains("\"usage\"") {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if !in_subagent_log && v.get("isSidechain").and_then(Value::as_bool).unwrap_or(false) {
            continue;
        }
        let Some(u) = v.pointer("/message/usage") else { continue };
        let g = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
        let (fresh, read, write, out) = (g("input_tokens"), g("cache_read_input_tokens"), g("cache_creation_input_tokens"), g("output_tokens"));
        if fresh.saturating_add(read).saturating_add(write).saturating_add(out) == 0 {
            continue;
        }
        let id = v.pointer("/message/id").and_then(Value::as_str).map_or_else(|| format!("line{i}"), String::from);
        if !per.contains_key(&id) {
            order.push(id.clone());
        }
        let e = per.entry(id).or_insert([0; 4]);
        for (slot, val) in e.iter_mut().zip([fresh, read, write, out]) {
            *slot = (*slot).max(val);
        }
        let ctx = fresh.saturating_add(read).saturating_add(write);
        if ctx > 0 {
            m.peak = m.peak.max(ctx);
        }
        if let Some(ts) = v.get("timestamp").and_then(Value::as_str).and_then(crate::timeutil::parse_iso) {
            m.last_ts = Some(ts);
        }
    }
    if order.is_empty() {
        return None;
    }
    m.turn = order.len() as u64;
    for e in per.values() {
        m.input = m.input.saturating_add(e[0].saturating_add(e[1]).saturating_add(e[2]));
        m.cached = m.cached.saturating_add(e[1]);
        m.written = m.written.saturating_add(e[2]);
        m.output = m.output.saturating_add(e[3]);
    }
    Some(m)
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

/// Session totals as one segment: turn, tokens in (cached share) and out, cost, minutes elapsed.
/// `price` is USD per million tokens as (input, cached read, cache write, output).
pub fn meter_segment(m: &Meter, now: f64, price: Option<[f64; 4]>) -> String {
    let cost = price.map_or(String::new(), |p| {
        let plain = m.input.saturating_sub(m.cached).saturating_sub(m.written) as f64;
        let usd = (plain * p[0] + m.cached as f64 * p[1] + m.written as f64 * p[2] + m.output as f64 * p[3]) / 1e6;
        format!(" | ${usd:.2}")
    });
    let min = m.first_ts.map_or(0.0, |t| ((now - t) / 60.0).max(0.0));
    format!("turn {} | total in {} (cached {}) out {}{} | {:.1} min elapsed", m.turn, thousands(m.input), thousands(m.cached), thousands(m.output), cost, min)
}

#[derive(Debug, Default, PartialEq)]
pub struct Summary {
    pub used5: u64,
    pub reset5: Option<f64>,
    pub pct5: Option<f64>,
    pub hit: Option<f64>,
    pub used7: u64,
    pub pct7: Option<f64>,
}

/// Window totals, reset time and a limit forecast. A window starts at its first request and
/// lasts 5 hours; the next request after it ends starts a new one. Percentages and the forecast
/// need a token budget, because the plan's real limit is not in any local file.
pub fn summarize(entries: &[Entry], now: f64, b5: Option<u64>, b7: Option<u64>) -> Summary {
    let mut live: Vec<&Entry> = entries.iter().filter(|e| e.ts <= now).collect();
    live.sort_by(|a, b| a.ts.total_cmp(&b.ts));
    let mut start: Option<f64> = None;
    let mut used5: u64 = 0;
    for e in &live {
        match start {
            Some(s) if e.ts < s + H5 => {}
            _ => {
                start = Some(e.ts);
                used5 = 0;
            }
        }
        used5 = used5.saturating_add(e.tokens);
    }
    let start = start.filter(|s| s + H5 > now);
    if start.is_none() {
        used5 = 0;
    }
    let reset5 = start.map(|s| s + H5);
    let used7 = live.iter().filter(|e| e.ts >= now - D7).fold(0u64, |a, e| a.saturating_add(e.tokens));
    let pct = |u: u64, b: Option<u64>| b.filter(|b| *b > 0).map(|b| u as f64 * 100.0 / b as f64);
    let hit = match (b5.filter(|b| *b > 0), start, reset5) {
        (Some(b), Some(start), Some(reset)) if used5 > 0 => {
            let elapsed = now - start;
            let h = if used5 >= b {
                now
            } else if elapsed < MIN_FORECAST {
                f64::INFINITY
            } else {
                now + (b - used5) as f64 * elapsed / used5 as f64
            };
            (h < reset).then_some(h)
        }
        _ => None,
    };
    Summary { used5, reset5, pct5: pct(used5, b5), hit, used7, pct7: pct(used7, b7) }
}

pub fn fmt_tok(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1e6)
    } else if n >= 1000 {
        format!("{}k", n / 1000)
    } else {
        n.to_string()
    }
}

#[cfg(test)]
pub fn render(s: &Summary) -> String {
    render_with(s, |_| true)
}

/// Render only the fields the caller allows: "5h", "7d", "limit", "reset".
pub fn render_with(s: &Summary, allow: impl Fn(&str) -> bool) -> String {
    use crate::timeutil::clock;
    let mut p = Vec::new();
    let mut tot = |key: &str, used: u64, pct: Option<f64>| {
        if allow(key) {
            p.push(match pct {
                Some(x) => format!("{key} {} ({x:.0}%)", fmt_tok(used)),
                None => format!("{key} {}", fmt_tok(used)),
            });
        }
    };
    tot("5h", s.used5, s.pct5);
    tot("7d", s.used7, s.pct7);
    if let Some(h) = s.hit.filter(|_| allow("limit")) {
        p.push(format!("limit ~{}", clock(h)));
    }
    if let Some(r) = s.reset5.filter(|_| allow("reset")) {
        p.push(format!("reset {}", clock(r)));
    }
    p.join(" | ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(ts: f64, tokens: u64) -> Entry {
        Entry { ts, tokens }
    }

    #[test]
    fn sums_windows_and_sets_reset() {
        let now = 100_000.0;
        let es = [e(now - 3600.0, 100), e(now - 600.0, 50), e(now - 6.0 * 3600.0, 1000)];
        let s = summarize(&es, now, None, None);
        assert_eq!(s.used5, 150);
        assert_eq!(s.reset5, Some(now - 3600.0 + H5));
        assert_eq!(s.used7, 1150);
        assert_eq!(s.pct5, None);
        assert_eq!(s.hit, None);
    }

    #[test]
    fn forecast_needs_budget_and_precedes_reset() {
        let now = 100_000.0;
        let es = [e(now - 3600.0, 500)];
        let s = summarize(&es, now, Some(1000), None);
        assert_eq!(s.pct5, Some(50.0));
        // 500 tokens per hour, 500 left: hit one hour from now, before the reset
        assert_eq!(s.hit, Some(now + 3600.0));
        let slow = summarize(&es, now, Some(1_000_000), None);
        assert_eq!(slow.hit, None);
        let over = summarize(&es, now, Some(400), None);
        assert_eq!(over.hit, Some(now));
    }

    #[test]
    fn no_forecast_from_a_window_younger_than_ten_minutes() {
        let now = 100_000.0;
        let fresh = summarize(&[e(now - 30.0, 100_000)], now, Some(3_000_000), None);
        assert_eq!(fresh.pct5.map(|p| p.round()), Some(3.0));
        assert_eq!(fresh.hit, None);
        let over = summarize(&[e(now - 30.0, 4_000_000)], now, Some(3_000_000), None);
        assert_eq!(over.hit, Some(now));
        let aged = summarize(&[e(now - 600.0, 100_000)], now, Some(1_000_000), None);
        assert_eq!(aged.hit, Some(now + 600.0 * 9.0));
    }

    #[test]
    fn empty_log_is_quiet() {
        let s = summarize(&[], 1.0, Some(10), Some(10));
        assert_eq!(s.used5, 0);
        assert_eq!(s.reset5, None);
        assert_eq!(render(&s), "5h 0 (0%) | 7d 0 (0%)");
    }

    #[test]
    fn renders_fields() {
        let s = Summary { used5: 1_200_000, reset5: Some(21660.0), pct5: Some(62.0), hit: Some(9000.0), used7: 4000, pct7: None };
        assert_eq!(render(&s), "5h 1.2M (62%) | 7d 4k | limit ~02:30Z | reset 06:01Z");
    }

    #[test]
    fn collects_and_dedups_from_logs() {
        let dir = std::env::temp_dir().join("alt-usage-test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("proj")).unwrap();
        fs::write(
            dir.join("proj/a.jsonl"),
            concat!(
                r#"{"timestamp":"2000-03-01T00:00:00Z","message":{"id":"m1","usage":{"input_tokens":5,"output_tokens":1}}}"#, "\n",
                r#"{"timestamp":"2000-03-01T00:00:01Z","message":{"id":"m1","usage":{"input_tokens":5,"output_tokens":9}}}"#, "\n",
                r#"{"timestamp":"2000-03-01T00:00:02Z","message":{"id":"m2","usage":{"input_tokens":1,"cache_creation_input_tokens":2}}}"#, "\n",
                "not json \"usage\"\n"
            ),
        )
        .unwrap();
        let mut c = Cache::default();
        c.scan(&dir, 0.0);
        let mut got = c.entries();
        got.sort_by(|a, b| a.ts.total_cmp(&b.ts));
        assert_eq!(got, vec![e(951868800.0, 14), e(951868802.0, 3)]);

        // an append is picked up without re-reading old bytes; a partial last line waits
        let p = dir.join("proj/a.jsonl");
        let mut all = fs::read_to_string(&p).unwrap();
        all.push_str("{\"timestamp\":\"2000-03-01T00:00:03Z\",\"message\":{\"id\":\"m3\",\"usage\":{\"input_tokens\":7}}}\n{\"timest");
        fs::write(&p, all).unwrap();
        assert!(c.scan(&dir, 0.0));
        assert_eq!(c.entries().len(), 3);
        assert!(!c.scan(&dir, 0.0));

        // save and load round trip
        let cp = dir.join("cache.json");
        c.save(&cp);
        let mut c2 = Cache::load(&cp, "");
        assert_eq!(c2, c);
        assert!(!c2.scan(&dir, 0.0));
    }
}
