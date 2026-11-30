//! Claude Code through condense (Anthropic dialect).

use std::ffi::OsString;
use std::io::Read;
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use crate::Result;
use crate::api::auth::Creds;
use crate::api::dialect::Dialect;
use crate::config::Config;
use crate::harness::chat_name::ChatName;
use crate::harness::commands;
use crate::harness::{self, Target, Tool};

pub struct Claude {
    /// Plugin dir carrying `/dense`; `None` when staging failed and the
    /// launch should proceed without the command.
    plugin_dir: Option<std::path::PathBuf>,
}

/// Claude Code's claude.ai login (`claudeAiOauth`). No `Debug`: it holds the token.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ClaudeOauth {
    pub access_token: String,
    /// Epoch milliseconds.
    pub expires_at: i64,
}

#[derive(Deserialize)]
struct Stored {
    #[serde(rename = "claudeAiOauth")]
    oauth: ClaudeOauth,
}

impl Tool for Claude {
    /// Claude Code's own name for the chat, from its files under the Claude
    /// home the child uses (it inherits `CLAUDE_CONFIG_DIR` from us).
    fn chat_name(&self, cfg: &Config, pid: u32) -> Option<harness::TitleReader> {
        let home = commands::claude_home(cfg.home(), |k| {
            std::env::var(k).ok().filter(|v| !v.trim().is_empty())
        });
        let mut name = ChatName::new(home, pid);
        Some(Box::new(move || name.read()))
    }

    fn dialects(&self) -> &'static [Dialect] {
        &[Dialect::Anthropic]
    }

    fn apply(&self, cmd: &mut tokio::process::Command, targets: &[Target]) {
        let target = &targets[0];
        cmd.env("ANTHROPIC_BASE_URL", &target.base_url)
            .env("ANTHROPIC_CUSTOM_HEADERS", custom_headers(&target.headers))
            // Pin the auto-compact window to the full 1M. Read via parseInt, so
            // "1m" would parse to 1 — pass the literal token count. Overrides a
            // lower settings/experiment/model-default so we don't compact early.
            .env("CLAUDE_CODE_AUTO_COMPACT_WINDOW", "1000000");
        // Anthropic-only knobs, both keyed on the same fact. The first-party
        // assert keeps the 1M window on (Claude Code silently drops to 200K off
        // api.anthropic.com) but also makes it prepend an
        // `x-anthropic-billing-header:` system block whose `cch=` is a
        // per-request nonce: Anthropic's edge lifts it back out, a gateway reads
        // it as prompt text and forfeits the whole prefix cache (0% cache read
        // on gpt-5.6-luna and grok via Requesty, ~99.5% without it). Tool Search
        // is likewise Anthropic-only, and off must be explicit since a
        // first-party Claude Code turns it on by itself.
        anthropic_only(
            cmd,
            target,
            "_CLAUDE_CODE_ASSUME_FIRST_PARTY_BASE_URL",
            "1",
            None,
        );
        anthropic_only(cmd, target, "ENABLE_TOOL_SEARCH", "true", Some("false"));
        // Session-scoped: loads in place for this process only, never
        // recorded in settings or the plugin cache.
        if let Some(dir) = &self.plugin_dir {
            cmd.arg("--plugin-dir").arg(dir);
        }
    }

    fn binary(&self) -> &str {
        "claude"
    }

    /// Session-scoped `statusLine` running `dense statusline`; a status line
    /// the user set up themselves keeps its row.
    fn footer(&self, cfg: &Config, cmd: &mut tokio::process::Command, line: &str) -> bool {
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        if has_status_line(cfg.home()) {
            return false;
        }
        let settings = serde_json::json!({"statusLine": {"type": "command", "command": statusline_command(&exe.to_string_lossy(), line)}});
        cmd.arg("--settings").arg(settings.to_string());
        true
    }

    fn kind(&self) -> &'static str {
        "claude_code"
    }

    fn label(&self) -> &str {
        "Claude Code"
    }
}

/// `dense claude` — Claude Code through the Anthropic proxy.
pub async fn run(cfg: &Config, args: &[String]) -> Result<()> {
    commands::sweep_legacy(cfg);
    let plugin_dir = commands::claude_plugin_dir(cfg)
        .map_err(|e| crate::ui::warning(format!("Could not prepare the /dense command: {e}")))
        .ok();
    harness::launch(cfg, Claude { plugin_dir }, args).await
}

/// Desktop's engine through the Anthropic proxy; see [`harness::launch_engine`].
pub async fn run_engine(cfg: &Config, creds: &Creds, real: &Path, args: &[OsString]) -> Result<()> {
    let plugin_dir = commands::claude_plugin_dir(cfg)
        .map_err(|e| crate::desktop::engine::log(cfg, &format!("plugin not staged: {e}")))
        .ok();
    harness::launch_engine(cfg, Claude { plugin_dir }, creds, real, args).await
}

/// `dense statusline`: prints the launch footer until the session's first API
/// call lands, then nothing, so the row goes away.
pub fn statusline(line: &str) {
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    let status = serde_json::from_str(&input).unwrap_or(Value::Null);
    if let Some(line) = footer_line(&status, line) {
        println!("{line}");
    }
}

/// An Anthropic-only knob: `on` when we forward to Anthropic itself, `off`
/// behind an upstream override where that provider's own behaviour governs
/// (`None` leaves it unset). A caller's own value always wins.
fn anthropic_only(
    cmd: &mut tokio::process::Command,
    target: &Target,
    key: &str,
    on: &str,
    off: Option<&str>,
) {
    if std::env::var_os(key).is_some() {
        return;
    }
    let value = if target.upstream.is_some() {
        off
    } else {
        Some(on)
    };
    if let Some(value) = value {
        cmd.env(key, value);
    }
}

fn custom_headers(headers: &[(String, String)]) -> String {
    let existing = std::env::var("ANTHROPIC_CUSTOM_HEADERS").ok();
    merge_headers(existing.as_deref(), headers)
}

fn footer_line<'a>(status: &Value, line: &'a str) -> Option<&'a str> {
    let api_ms = status["cost"]["total_api_duration_ms"]
        .as_f64()
        .unwrap_or(0.0);
    (api_ms <= 0.0 && !line.is_empty()).then_some(line)
}

fn has_status_line(home: &Path) -> bool {
    let user = commands::claude_home(home, |k| std::env::var(k).ok());
    let project = Path::new(".claude");
    [
        user.join("settings.json"),
        project.join("settings.json"),
        project.join("settings.local.json"),
    ]
    .iter()
    .filter_map(|p| std::fs::read_to_string(p).ok())
    .filter_map(|s| serde_json::from_str::<Value>(&s).ok())
    .any(|v| !v["statusLine"].is_null())
}

/// Newline-joined `Name: Value` for ANTHROPIC_CUSTOM_HEADERS. Preserves a
/// user's own entries from an inherited value; drops stale `x-condense-*` so
/// our fresh creds win.
fn merge_headers(existing: Option<&str>, headers: &[(String, String)]) -> String {
    let mut lines: Vec<String> = Vec::new();
    if let Some(existing) = existing {
        for line in existing.split('\n') {
            let name = line
                .split(':')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if !line.trim().is_empty() && !name.starts_with("x-condense-") {
                lines.push(line.to_string());
            }
        }
    }
    for (name, value) in headers {
        lines.push(format!("{name}: {value}"));
    }
    lines.join("\n")
}

/// `'<exe>' statusline '<line>'`, single-quoted for the shell Claude Code runs it in.
fn statusline_command(exe: &str, line: &str) -> String {
    let quote = |s: &str| format!("'{}'", s.replace('\'', r"'\''"));
    format!("{} statusline {}", quote(exe), quote(line))
}

/// Claude Code's stored login: `.credentials.json`, else (macOS) its keychain item.
pub(crate) fn read_oauth(home: &Path) -> Option<ClaudeOauth> {
    let custom = std::env::var("CLAUDE_CONFIG_DIR")
        .ok()
        .filter(|v| !v.trim().is_empty());
    let dir = commands::claude_home(home, |_| custom.clone());
    let parse = |raw: Vec<u8>| serde_json::from_slice::<Stored>(&raw).ok().map(|s| s.oauth);
    std::fs::read(dir.join(".credentials.json"))
        .ok()
        .and_then(parse)
        .or_else(|| keychain(custom.as_deref()).and_then(parse))
}

fn keychain(custom_dir: Option<&str>) -> Option<Vec<u8>> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let mut service = "Claude Code-credentials".to_string();
    if let Some(dir) = custom_dir {
        service.push('-');
        service.push_str(&commands::sha256_hex(dir.as_bytes())[..8]);
    }
    let user = std::env::var("USER").ok()?;
    let out = std::process::Command::new("security")
        .args(["find-generic-password", "-a", &user, "-w", "-s", &service])
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_login_parses_claude_code_credentials() {
        let raw = br#"{"claudeAiOauth":{"accessToken":"t","expiresAt":7,"scopes":["user:profile"]},"mcpOAuth":{}}"#;
        let s: Stored = serde_json::from_slice(raw).unwrap();
        assert_eq!(
            (s.oauth.access_token.as_str(), s.oauth.expires_at),
            ("t", 7)
        );
    }

    #[test]
    fn condense_headers_carry_claude_code_kind() {
        let cfg = Config::resolve(Some("https://api.example.com".into()), None).unwrap();
        let creds = crate::api::auth::Creds {
            token: Some("t".into()),
            user_id: Some("u".into()),
        };
        let h = harness::condense_headers(
            &cfg,
            &creds,
            Some("d"),
            Some("s"),
            Claude { plugin_dir: None }.kind(),
        );
        assert!(h.contains(&("x-condense-kind".to_string(), "claude_code".to_string())));
        assert!(h.contains(&("x-condense-device-id".to_string(), "d".to_string())));
    }

    #[test]
    fn merge_drops_stale_condense_headers_keeps_users() {
        let ours = vec![("x-condense-session-id".to_string(), "new".to_string())];
        let merged = merge_headers(
            Some("X-Condense-Auth-Token: stale\nx-my-header: keep\n"),
            &ours,
        );
        assert_eq!(merged, "x-my-header: keep\nx-condense-session-id: new");
    }

    #[test]
    fn merge_without_existing_is_just_ours() {
        let ours = vec![("x-condense-user-id".to_string(), "u".to_string())];
        assert_eq!(merge_headers(None, &ours), "x-condense-user-id: u");
    }

    #[test]
    fn first_party_assert_is_dropped_behind_an_upstream_override() {
        const KEY: &str = "_CLAUDE_CODE_ASSUME_FIRST_PARTY_BASE_URL";
        assert_eq!(env_of(&target(None), KEY), Some("1".to_string()));
        assert_eq!(env_of(&target(Some("https://router.example")), KEY), None);
    }

    #[test]
    fn auto_compact_window_is_pinned_either_way() {
        const KEY: &str = "CLAUDE_CODE_AUTO_COMPACT_WINDOW";
        for t in [target(None), target(Some("https://router.example"))] {
            assert_eq!(env_of(&t, KEY), Some("1000000".to_string()));
        }
    }

    #[test]
    fn tool_search_follows_upstream_override() {
        assert_eq!(tool_search_env(&target(None)), Some("true".to_string()));
        assert_eq!(
            tool_search_env(&target(Some("https://router.example"))),
            Some("false".to_string())
        );
    }

    fn target(upstream: Option<&str>) -> Target {
        Target {
            route: "anthropic",
            base_url: "https://api.condense.chat/anthropic".to_string(),
            headers: vec![],
            upstream: upstream.map(str::to_string),
        }
    }

    fn env_of(target: &Target, name: &str) -> Option<String> {
        let mut cmd = tokio::process::Command::new("claude");
        Claude { plugin_dir: None }.apply(&mut cmd, std::slice::from_ref(target));
        cmd.as_std()
            .get_envs()
            .find(|(key, _)| *key == name)
            .and_then(|(_, value)| value.map(|v| v.to_string_lossy().into_owned()))
    }

    fn tool_search_env(target: &Target) -> Option<String> {
        env_of(target, "ENABLE_TOOL_SEARCH")
    }
}

#[cfg(test)]
mod plugin_tests {
    use super::*;

    #[test]
    fn footer_shows_until_the_first_api_call() {
        let line = "condense gave you 58% more usage this week";
        let fresh = serde_json::json!({"cost": {"total_api_duration_ms": 0}});
        let used = serde_json::json!({"cost": {"total_api_duration_ms": 1840}});
        assert_eq!(footer_line(&fresh, line), Some(line));
        assert_eq!(footer_line(&Value::Null, line), Some(line));
        assert_eq!(footer_line(&used, line), None);
        assert_eq!(footer_line(&fresh, ""), None);
    }

    #[test]
    fn statusline_command_quotes_the_exe_and_the_line() {
        assert_eq!(
            statusline_command("/Users/o'neil/dense", "condense saved you $412 this week"),
            r"'/Users/o'\''neil/dense' statusline 'condense saved you $412 this week'"
        );
    }

    #[test]
    fn plugin_dir_rides_the_argv_ahead_of_user_args() {
        let mut cmd = tokio::process::Command::new("claude");
        let claude = Claude {
            plugin_dir: Some(std::path::PathBuf::from("/d/harness/claude")),
        };
        claude.apply(
            &mut cmd,
            &[Target {
                route: "anthropic",
                base_url: "https://api.condense.chat/anthropic".to_string(),
                headers: vec![],
                upstream: None,
            }],
        );
        let argv: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(argv, ["--plugin-dir", "/d/harness/claude"]);
    }
}
