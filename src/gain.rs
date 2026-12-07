//! `alt gain`: does a session that carries alt's notes run differently from one that does not?
//!
//! alt records one line per note (session id, mode, size). Every Claude session log in the window is then
//! measured the same way, and sessions with notes are compared against sessions without. The comparison is
//! correlation: tasks differ between sessions, so the report says how many sessions each side has.

use crate::{timeutil, usage};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};

pub fn log_path(dir: &Path) -> PathBuf {
    dir.join("alt-emissions.jsonl")
}

/// Append one note to the log. Best effort: a failure never reaches the hook.
pub fn record(dir: &Path, session: &str, mode: &str, chars: usize) {
    if std::env::var("ALT_NO_LOG").is_ok_and(|v| !v.is_empty() && v != "0") {
        return;
    }
    let _ = std::fs::create_dir_all(dir);
    // Keep the log bounded: past 1 MiB, drop the older half.
    if let Ok(text) = std::fs::read_to_string(log_path(dir)) {
        if text.len() > 1 << 20 {
            let keep: Vec<&str> = text.lines().skip(text.lines().count() / 2).collect();
            let _ = std::fs::write(log_path(dir), format!("{}\n", keep.join("\n")));
        }
    }
    let line = serde_json::json!({"ts": timeutil::now(), "session": session, "mode": mode, "chars": chars});
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log_path(dir)) {
        let _ = writeln!(f, "{line}");
    }
}

struct Stat {
    turns: u64,
    peak: u64,
    spend: u64,
    first_ts: f64,
}

fn sessions(root: &Path, since: f64) -> HashMap<String, Stat> {
    let mut out = HashMap::new();
    let Ok(projects) = std::fs::read_dir(root) else { return out };
    for p in projects.flatten() {
        let Ok(files) = std::fs::read_dir(p.path()) else { continue };
        for f in files.flatten() {
            let path = f.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            // A log untouched since the window began cannot hold a session inside it.
            if f.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).is_some_and(|d| d.as_secs_f64() < since) {
                continue;
            }
            let Some(m) = usage::session_meter(&path) else { continue };
            let (Some(first), Some(last)) = (m.first_ts, m.last_ts) else { continue };
            if last < since {
                continue;
            }
            let id = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            out.insert(id, Stat { turns: m.turn, peak: m.peak, spend: m.input.saturating_sub(m.cached).saturating_add(m.output), first_ts: first });
        }
    }
    out
}

fn median(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n % 2 == 1 { v[n / 2] } else { (v[n / 2 - 1] + v[n / 2]) / 2.0 }
}

fn row(label: &str, with: f64, without: f64, tok: bool) -> String {
    let f = |x: f64| if tok { usage::fmt_tok(x as u64) } else { format!("{x:.1}") };
    let change = if without > 0.0 { format!("{:+.0}%", (with - without) / without * 100.0) } else { "-".into() };
    format!("{label:<18}{:>10}{:>10}{:>9}\n", f(with), f(without), change)
}

pub fn report(dir: &Path, root: &Path, now: f64, days: u64) -> String {
    let since = now - days as f64 * 86400.0;
    let all = sessions(root, since);
    let mut notes: HashMap<String, (u64, u64)> = HashMap::new();
    let mut start = f64::MAX;
    let mut seen = 0u64;
    if let Ok(text) = std::fs::read_to_string(log_path(dir)) {
        for l in text.lines() {
            let Ok(v) = serde_json::from_str::<serde_json::Value>(l) else { continue };
            let (Some(id), Some(ts)) = (v.get("session").and_then(|x| x.as_str()), v.get("ts").and_then(|x| x.as_f64())) else { continue };
            if ts >= since {
                seen += 1;
            }
            // Notes whose session log is gone (or never existed, as in tests) are not evidence of anything.
            if ts < since || !all.contains_key(id) {
                continue;
            }
            start = start.min(ts);
            let e = notes.entry(id.to_string()).or_insert((0, 0));
            e.0 += 1;
            e.1 += v.get("chars").and_then(|x| x.as_u64()).unwrap_or(0);
        }
    }
    if notes.is_empty() && seen > 0 {
        return format!("alt gain: {seen} notes in the last {days} days, but none match a session log under this config directory (set CLAUDE_CONFIG_DIR to the one you used).\n");
    }
    if notes.is_empty() {
        return format!("alt gain: no notes recorded in the last {days} days. Run a session with the hook installed first.\n");
    }
    // Short sessions say little about work patterns.
    let min_turns = 3;
    let with: Vec<&Stat> = all.iter().filter(|(id, s)| notes.contains_key(*id) && s.turns >= min_turns).map(|(_, s)| s).collect();
    // Sessions without notes only count from the day alt first ran, so the same era is compared.
    let without: Vec<&Stat> = all.iter().filter(|(id, s)| !notes.contains_key(*id) && s.turns >= min_turns && s.first_ts >= start).map(|(_, s)| s).collect();
    let (n_notes, chars) = notes.values().fold((0u64, 0u64), |a, b| (a.0 + b.0, a.1 + b.1));
    let mut out = format!("alt gain, last {days} days (medians)\n");
    out += &format!("notes sent: {n_notes}, about {} tok in total ({} tok each)\n", usage::fmt_tok(chars / 4), chars / 4 / n_notes.max(1));
    out += &format!("sessions of {min_turns}+ turns: {} with alt, {} without (since the first note)\n\n", with.len(), without.len());
    if with.is_empty() || without.is_empty() {
        out += "Nothing to compare yet: both sides need at least one session.\n";
        return out;
    }
    let med = |s: &[&Stat], f: &dyn Fn(&Stat) -> f64| median(&mut s.iter().map(|x| f(x)).collect::<Vec<_>>());
    out += &format!("{:<18}{:>10}{:>10}{:>9}\n", "", "with alt", "without", "change");
    out += &row("turns / session", med(&with, &|s| s.turns as f64), med(&without, &|s| s.turns as f64), false);
    out += &row("peak context", med(&with, &|s| s.peak as f64), med(&without, &|s| s.peak as f64), true);
    out += &row("tokens / session", med(&with, &|s| s.spend as f64), med(&without, &|s| s.spend as f64), true);
    out += &row("tokens / turn", med(&with, &|s| s.spend as f64 / s.turns as f64), med(&without, &|s| s.spend as f64 / s.turns as f64), true);
    out += "\ntokens count input, output and cache writes (cache reads excluded) and already include the notes themselves.\n";
    out += "Different sessions do different tasks, so this is a comparison, not proof; more sessions make it firmer.\n";
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn median_of_even_and_odd() {
        assert_eq!(median(&mut [3.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(&mut [4.0, 1.0, 2.0, 3.0]), 2.5);
        assert_eq!(median(&mut []), 0.0);
    }
}
