//! Desktop apps drive Claude Code over stream-json and render neither its
//! status line nor its stderr, so the launch banner's savings line goes into
//! the session pane instead: a `local_command_output` row, the same kind of
//! row a slash command's output shows up as.

use std::future::Future;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

/// Whether `args` run Claude Code with stream-json output, as desktop apps do.
pub fn is_stream_json(args: &[String]) -> bool {
    args.iter().enumerate().any(|(i, a)| {
        a == "--output-format=stream-json"
            || (a == "--output-format" && args.get(i + 1).is_some_and(|v| v == "stream-json"))
    })
}

/// Copies `from` to `to` line by line, adding the savings row right after
/// the first turn's `system/init`. Waits for `line` only once that init
/// arrives, so nothing is held up before the session starts.
pub async fn relay<R, W, F>(from: R, mut to: W, line: F, stamp: String)
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    F: Future<Output = Option<String>>,
{
    let mut from = BufReader::new(from);
    let mut line = Some(Box::pin(line));
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match from.read_until(b'\n', &mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if to.write_all(&buf).await.is_err() {
            break;
        }
        if let Some(session) = line.is_some().then(|| init_session(&buf)).flatten()
            && let Some(pending) = line.take()
            && let Some(text) = pending.await
        {
            let mut row = savings_row(&text, &session, &stamp);
            row.push('\n');
            if to.write_all(row.as_bytes()).await.is_err() {
                break;
            }
        }
        if to.flush().await.is_err() {
            break;
        }
    }
    let _ = to.flush().await;
}

/// The session id of a `system/init` line.
fn init_session(line: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(line).ok()?;
    (v["type"] == "system" && v["subtype"] == "init")
        .then(|| v["session_id"].as_str().map(str::to_owned))
        .flatten()
}

/// The pane row for `text`, shaped like Claude Code's own command output.
fn savings_row(text: &str, session: &str, stamp: &str) -> String {
    serde_json::json!({
        "type": "system",
        "subtype": "local_command_output",
        "uuid": uuid::Uuid::new_v4().to_string(),
        "session_id": session,
        "content": format!("<local-command-stdout>{text}</local-command-stdout>"),
        "timestamp": stamp,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const INIT: &str = r#"{"type":"system","subtype":"init","session_id":"s1"}"#;

    async fn run(input: &str, line: Option<&str>) -> Vec<Value> {
        let mut out = Vec::new();
        let line = line.map(str::to_owned);
        relay(
            input.as_bytes(),
            &mut out,
            async { line },
            "2026-11-30T00:00:00.000Z".into(),
        )
        .await;
        String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    #[test]
    fn stream_json_is_spotted_in_either_spelling() {
        let args = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(is_stream_json(&args(&[
            "--verbose",
            "--output-format",
            "stream-json"
        ])));
        assert!(is_stream_json(&args(&["--output-format=stream-json"])));
        assert!(!is_stream_json(&args(&["--output-format", "json"])));
        assert!(!is_stream_json(&args(&["stream-json"])));
    }

    #[tokio::test]
    async fn the_row_follows_the_first_init_only() {
        let hook = r#"{"type":"system","subtype":"hook_response","session_id":"s1"}"#;
        let input = format!("{hook}\n{INIT}\n{{\"type\":\"assistant\"}}\n{INIT}\n");
        let out = run(&input, Some("condense gave you 53% more usage this week")).await;
        let kinds: Vec<_> = out
            .iter()
            .map(|v| v["subtype"].as_str().unwrap_or(v["type"].as_str().unwrap()))
            .collect();
        assert_eq!(
            kinds,
            [
                "hook_response",
                "init",
                "local_command_output",
                "assistant",
                "init"
            ]
        );
        assert_eq!(out[2]["session_id"], "s1");
        assert_eq!(
            out[2]["content"],
            "<local-command-stdout>condense gave you 53% more usage this week</local-command-stdout>"
        );
    }

    #[tokio::test]
    async fn without_a_line_the_stream_passes_through_unchanged() {
        let input = format!("{INIT}\nnot json\n{{\"partial\":");
        let mut out = Vec::new();
        relay(input.as_bytes(), &mut out, async { None }, String::new()).await;
        assert_eq!(String::from_utf8(out).unwrap(), input);
    }
}
