//! Codex's names for its chats, read from `session_index.jsonl` in the Codex
//! home: one `{id, thread_name, updated_at}` line per naming or rename, the
//! last line per id winning. Codex sends no name over the wire, so dense reads
//! it here and passes it on keyed by Codex's thread id; the server only keeps a
//! name for a thread it has seen on that user's own session.

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use crate::api::Api;
use crate::config::Config;

/// Matches the server's cap on one heartbeat's names.
const CLI_MAX: usize = 50;
const CLI_POLL: Duration = Duration::from_secs(15);
/// Matches the server's cap on one titles report.
const APP_MAX: usize = 200;
const APP_POLL: Duration = Duration::from_secs(60);
const APP_IDLE: Duration = Duration::from_secs(300);
const INDEX: &str = "session_index.jsonl";
const MAX_ID: usize = 128;

pub type Titles = Arc<Mutex<BTreeMap<String, String>>>;

/// The daemon's view: names already sent, and the index as last read.
#[derive(Default)]
pub struct Watcher {
    seen: Option<(SystemTime, u64)>,
    sent: BTreeMap<String, String>,
}

/// `dense codex`: follow names Codex writes after launch into `titles`, which
/// the session heartbeat carries. Only lines appended since launch count, so
/// another Codex window's older chats never ride along.
pub fn follow(cfg: &Config, titles: Titles) -> tokio::task::JoinHandle<()> {
    let path = index_path(cfg);
    let mut from = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(CLI_POLL).await;
            let Some((raw, end)) = read_from(&path, from) else {
                continue;
            };
            // Codex rewrote the file; start over from its new end.
            if end < from {
                from = end;
                continue;
            }
            from = end;
            let fresh = parse(&raw);
            if fresh.is_empty() {
                continue;
            }
            if let Ok(mut slot) = titles.lock() {
                slot.extend(fresh);
                while slot.len() > CLI_MAX {
                    slot.pop_first();
                }
            }
        }
    })
}

/// The daemon's pass for the Codex app, whose threads no dense process
/// heartbeats: report names that changed since the last pass.
pub async fn watch(cfg: &Config, watcher: &mut Watcher) -> Duration {
    if !crate::codex_app::routed(cfg) {
        return APP_IDLE;
    }
    let path = index_path(cfg);
    let Ok(meta) = std::fs::metadata(&path) else {
        return APP_IDLE;
    };
    let stamp = (
        meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        meta.len(),
    );
    if watcher.seen == Some(stamp) {
        return APP_POLL;
    }
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return APP_POLL;
    };
    let changed = changed(&parse(&raw), &watcher.sent);
    if changed.is_empty() {
        watcher.seen = Some(stamp);
        return APP_POLL;
    }
    let creds = crate::api::auth::load_creds(cfg);
    if !creds.is_authenticated() {
        return APP_IDLE;
    }
    let Ok(api) = Api::authed(cfg, &creds) else {
        return APP_IDLE;
    };
    let body = serde_json::json!({ "titles": changed });
    match api
        .post_json::<serde_json::Value>("/v1/sessions/titles", &body)
        .await
    {
        Ok(_) => {
            watcher.sent.extend(changed);
            watcher.seen = Some(stamp);
        }
        Err(e) => tracing::debug!("codex titles not sent: {e}"),
    }
    APP_POLL
}

/// The newest [`APP_MAX`] names that differ from what was sent.
fn changed(all: &[(String, String)], sent: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (id, name) in all.iter().rev() {
        if out.len() >= APP_MAX {
            break;
        }
        if out.contains_key(id) || sent.get(id) == Some(name) {
            continue;
        }
        out.insert(id.clone(), name.clone());
    }
    out
}

fn index_path(cfg: &Config) -> PathBuf {
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| cfg.home().join(".codex"));
    home.join(INDEX)
}

/// `(id, name)` per well-formed line, in file order, last per id winning.
/// A line without a name (a cleared one) is skipped.
fn parse(raw: &str) -> Vec<(String, String)> {
    let mut order: Vec<String> = Vec::new();
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    for line in raw.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let (Some(id), Some(name)) = (
            v.get("id").and_then(|x| x.as_str()),
            v.get("thread_name").and_then(|x| x.as_str()),
        ) else {
            continue;
        };
        if id.is_empty() || id.len() > MAX_ID || name.trim().is_empty() {
            continue;
        }
        order.retain(|o| o != id);
        order.push(id.to_string());
        names.insert(id.to_string(), name.to_string());
    }
    order
        .into_iter()
        .filter_map(|id| names.remove(&id).map(|n| (id, n)))
        .collect()
}

/// The text after byte `from` (from a line start) and the file's length.
fn read_from(path: &Path, from: u64) -> Option<(String, u64)> {
    let mut f = std::fs::File::open(path).ok()?;
    let end = f.metadata().ok()?.len();
    if end <= from {
        return Some((String::new(), end));
    }
    f.seek(SeekFrom::Start(from)).ok()?;
    let mut raw = String::new();
    f.read_to_string(&mut raw).ok()?;
    // Keep a half-written last line for the next pass.
    let whole = raw.rfind('\n').map_or(0, |i| i + 1);
    raw.truncate(whole);
    Some((raw, from + whole as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(id: &str, name: &str) -> String {
        format!("{{\"id\":\"{id}\",\"thread_name\":\"{name}\",\"updated_at\":\"x\"}}\n")
    }

    #[test]
    fn a_rename_wins_and_moves_to_the_end() {
        let raw = [line("a", "One"), line("b", "Two"), line("a", "Uno")].concat();
        assert_eq!(
            parse(&raw),
            vec![("b".into(), "Two".into()), ("a".into(), "Uno".into())]
        );
    }

    #[test]
    fn junk_blank_and_oversized_lines_are_skipped() {
        let long = "x".repeat(MAX_ID + 1);
        let raw = format!(
            "not json\n{}{}{}",
            line("a", "  "),
            line(&long, "Long"),
            line("b", "Kept")
        );
        assert_eq!(parse(&raw), vec![("b".into(), "Kept".into())]);
    }

    #[test]
    fn only_new_or_renamed_names_are_resent() {
        let all = vec![
            ("a".to_string(), "Same".to_string()),
            ("b".to_string(), "Renamed".to_string()),
            ("c".to_string(), "New".to_string()),
        ];
        let sent = BTreeMap::from([
            ("a".to_string(), "Same".to_string()),
            ("b".to_string(), "Old".to_string()),
        ]);
        let out = changed(&all, &sent);
        assert_eq!(out.keys().collect::<Vec<_>>(), ["b", "c"]);
    }

    #[test]
    fn reading_resumes_at_a_line_start_and_holds_back_a_partial_line() {
        let dir = tempfile::tempdir().ok();
        let Some(dir) = dir else { return };
        let path = dir.path().join(INDEX);
        let first = line("a", "One");
        let _ = std::fs::write(&path, format!("{first}{{\"id\":\"b\""));
        let got = read_from(&path, 0);
        assert_eq!(got, Some((first.clone(), first.len() as u64)));
        let got = read_from(&path, first.len() as u64);
        assert_eq!(got, Some((String::new(), first.len() as u64)));
    }
}
