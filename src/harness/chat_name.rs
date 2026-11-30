//! The chat name Claude Code shows for a running session, read from its own
//! files so the session heartbeat can carry it as the title.
//!
//! Claude Code keeps a live record per process at `<claude home>/sessions/<pid>.json`
//! with the session id and, once there is one, the chat `name` and its
//! `nameSource`. A `derived` name is a placeholder made from the directory,
//! not a chat name, so then the session transcript is used instead: its
//! `custom-title` (a rename) and `ai-title` (the generated title) lines, the
//! last one written wins. Everything is re-read per beat so renames come
//! through; the transcript is read incrementally.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// The name source Claude Code gives a placeholder derived from the cwd.
const PLACEHOLDER: &str = "derived";

/// One Claude Code process's chat name, read again on every [`ChatName::read`].
pub struct ChatName {
    claude_home: PathBuf,
    pid: u32,
    transcript: Option<Transcript>,
}

/// The fields of `sessions/<pid>.json` this needs.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    name: Option<String>,
    name_source: Option<String>,
    session_id: Option<String>,
}

/// A transcript read up to `offset`, with the last title seen so far.
struct Transcript {
    offset: u64,
    path: PathBuf,
    session_id: String,
    title: Option<String>,
}

/// A title line in a transcript.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TitleLine {
    ai_title: Option<String>,
    custom_title: Option<String>,
    #[serde(rename = "type")]
    kind: String,
}

impl ChatName {
    pub fn new(claude_home: PathBuf, pid: u32) -> Self {
        Self {
            claude_home,
            pid,
            transcript: None,
        }
    }

    /// The session's chat name now, or None while it has none.
    pub fn read(&mut self) -> Option<String> {
        let path = self
            .claude_home
            .join("sessions")
            .join(format!("{}.json", self.pid));
        let record: Record = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
        let named = record
            .name
            .as_deref()
            .filter(|_| record.name_source.as_deref() != Some(PLACEHOLDER))
            .and_then(clean);
        if named.is_some() {
            return named;
        }
        let session_id = record.session_id?;
        if self
            .transcript
            .as_ref()
            .is_none_or(|t| t.session_id != session_id)
        {
            self.transcript =
                find_transcript(&self.claude_home, &session_id).map(|path| Transcript {
                    offset: 0,
                    path,
                    session_id,
                    title: None,
                });
        }
        let transcript = self.transcript.as_mut()?;
        transcript.catch_up();
        transcript.title.clone()
    }
}

impl Transcript {
    /// Read the lines appended since the last call; start over if the file
    /// shrank (rewritten). A trailing partial line waits for the next call.
    fn catch_up(&mut self) {
        let Ok(mut file) = File::open(&self.path) else {
            return;
        };
        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
        if len < self.offset {
            self.offset = 0;
            self.title = None;
        }
        if len == self.offset || file.seek(SeekFrom::Start(self.offset)).is_err() {
            return;
        }
        let mut new = Vec::new();
        if file.read_to_end(&mut new).is_err() {
            return;
        }
        let complete = new.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        for line in new[..complete].split(|&b| b == b'\n') {
            if let Some(title) = title_of(line) {
                self.title = Some(title);
            }
        }
        self.offset += complete as u64;
    }
}

/// The name, unless blank. The session makes it one line and caps it.
fn clean(name: &str) -> Option<String> {
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_string())
}

/// `<claude home>/projects/*/<session id>.jsonl`, the first one found.
fn find_transcript(claude_home: &Path, session_id: &str) -> Option<PathBuf> {
    let file = format!("{session_id}.jsonl");
    std::fs::read_dir(claude_home.join("projects"))
        .ok()?
        .flatten()
        .map(|dir| dir.path().join(&file))
        .find(|path| path.is_file())
}

/// The title a transcript line sets, if it is a title line.
fn title_of(line: &[u8]) -> Option<String> {
    // Cheap check first: transcripts are large and title lines rare.
    if !line.windows(7).any(|w| w == b"-title\"") {
        return None;
    }
    let parsed: TitleLine = serde_json::from_slice(line).ok()?;
    match parsed.kind.as_str() {
        "custom-title" => parsed.custom_title,
        "ai-title" => parsed.ai_title,
        _ => None,
    }
    .as_deref()
    .and_then(clean)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::io::Write;

    const SID: &str = "0ed033f2-566f-49e6-93c9-d43ce1f0fd01";

    fn home() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("sessions")).unwrap();
        std::fs::create_dir_all(tmp.path().join("projects/-work-app")).unwrap();
        tmp
    }

    fn record(home: &Path, pid: u32, body: &serde_json::Value) {
        std::fs::write(home.join(format!("sessions/{pid}.json")), body.to_string()).unwrap();
    }

    fn append(home: &Path, text: &str) {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(home.join(format!("projects/-work-app/{SID}.jsonl")))
            .unwrap();
        f.write_all(text.as_bytes()).unwrap();
    }

    fn ai(title: &str) -> String {
        format!(
            "{}\n",
            serde_json::json!({"type": "ai-title", "aiTitle": title, "sessionId": SID})
        )
    }

    fn custom(title: &str) -> String {
        format!(
            "{}\n",
            serde_json::json!({"type": "custom-title", "customTitle": title, "sessionId": SID})
        )
    }

    #[test]
    fn a_real_name_in_the_session_record_wins() {
        let tmp = home();
        // The desktop app names its sessions without a nameSource.
        record(
            tmp.path(),
            7,
            &serde_json::json!({"pid": 7, "sessionId": SID, "name": "Fix the login flow"}),
        );
        append(tmp.path(), &ai("Something else"));
        assert_eq!(
            ChatName::new(tmp.path().into(), 7).read().as_deref(),
            Some("Fix the login flow")
        );

        record(
            tmp.path(),
            8,
            &serde_json::json!({"sessionId": SID, "name": "billing-cleanup", "nameSource": "user"}),
        );
        assert_eq!(
            ChatName::new(tmp.path().into(), 8).read().as_deref(),
            Some("billing-cleanup")
        );
    }

    #[test]
    fn a_derived_placeholder_falls_back_to_the_transcript() {
        let tmp = home();
        record(
            tmp.path(),
            7,
            &serde_json::json!({"sessionId": SID, "name": "work-app-fb", "nameSource": "derived"}),
        );
        let mut name = ChatName::new(tmp.path().into(), 7);
        assert_eq!(
            name.read(),
            None,
            "no title yet, and the placeholder is not one"
        );
        append(tmp.path(), &ai("Refactor the parser"));
        assert_eq!(name.read().as_deref(), Some("Refactor the parser"));
    }

    #[test]
    fn the_last_title_line_wins_and_renames_come_through() {
        let tmp = home();
        record(
            tmp.path(),
            7,
            &serde_json::json!({"sessionId": SID, "nameSource": "derived", "name": "x"}),
        );
        append(
            tmp.path(),
            &format!(
                "{{\"type\":\"user\"}}\n{}{}",
                ai("First guess"),
                custom("My rename")
            ),
        );
        let mut name = ChatName::new(tmp.path().into(), 7);
        assert_eq!(name.read().as_deref(), Some("My rename"));
        append(tmp.path(), &ai("A later generated title"));
        assert_eq!(name.read().as_deref(), Some("A later generated title"));
        // A rename in the session record beats the transcript on the next beat.
        record(
            tmp.path(),
            7,
            &serde_json::json!({"sessionId": SID, "name": "Renamed", "nameSource": "user"}),
        );
        assert_eq!(name.read().as_deref(), Some("Renamed"));
    }

    #[test]
    fn a_partial_line_waits_and_a_rewrite_starts_over() {
        let tmp = home();
        record(tmp.path(), 7, &serde_json::json!({"sessionId": SID}));
        let line = ai("Half written");
        let (head, tail) = line.split_at(20);
        append(tmp.path(), head);
        let mut name = ChatName::new(tmp.path().into(), 7);
        assert_eq!(name.read(), None);
        append(tmp.path(), tail);
        assert_eq!(name.read().as_deref(), Some("Half written"));

        std::fs::write(
            tmp.path().join(format!("projects/-work-app/{SID}.jsonl")),
            ai("New"),
        )
        .unwrap();
        assert_eq!(name.read().as_deref(), Some("New"));
    }

    #[test]
    fn a_new_session_in_the_same_process_reads_its_own_transcript() {
        let tmp = home();
        record(tmp.path(), 7, &serde_json::json!({"sessionId": SID}));
        append(tmp.path(), &ai("Old chat"));
        let mut name = ChatName::new(tmp.path().into(), 7);
        assert_eq!(name.read().as_deref(), Some("Old chat"));
        // `/clear` starts a new session id in the same process.
        record(
            tmp.path(),
            7,
            &serde_json::json!({"sessionId": "11111111-2222-3333-4444-555555555555"}),
        );
        assert_eq!(name.read(), None);
    }

    #[test]
    fn missing_or_broken_files_mean_no_name() {
        let tmp = home();
        assert_eq!(ChatName::new(tmp.path().into(), 9).read(), None);
        std::fs::write(tmp.path().join("sessions/9.json"), "{not json").unwrap();
        assert_eq!(ChatName::new(tmp.path().into(), 9).read(), None);
        assert_eq!(ChatName::new(PathBuf::from("/nonexistent"), 9).read(), None);
    }

    #[test]
    fn names_are_one_trimmed_line_and_capped() {
        assert_eq!(clean("  Fix the bug \n").as_deref(), Some("Fix the bug"));
        assert_eq!(clean(" \n "), None);
        assert_eq!(
            title_of(b"{\"type\":\"summary\",\"summary\":\"x-title\\\"\"}"),
            None
        );
        assert_eq!(title_of(b"not json -title\""), None);
    }
}
