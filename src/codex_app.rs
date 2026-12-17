//! Route the Codex app through condense. The Codex desktop app (inside the
//! ChatGPT app on macOS and Windows) and the Codex IDE extension both run a
//! bundled `codex app-server`, which never sees a dense shim but reads
//! `~/.codex/config.toml`. So `codex-desktop install` adds a dense-owned model
//! provider there and selects it; `codex-desktop uninstall` removes both
//! again. The provider keeps `requires_openai_auth`, so the app still signs in
//! its own way (ChatGPT login or API key) and condense forwards that upstream,
//! as for `dense codex`.

use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, InlineTable, Item, Table, Value};

use crate::Result;
use crate::api::auth;
use crate::api::dialect::Dialect;
use crate::config::Config;
use crate::error::{Context, Error};
use crate::harness;

/// Not the CLI's `condense_cli`: `dense codex` overlays that one with `-c`,
/// which merges into a table of the same name instead of replacing it.
pub const PROVIDER_ID: &str = "condense_app";
const KIND: &str = "codex";

/// The provider dense writes, as its `config.toml` values.
#[derive(Debug, PartialEq, Eq)]
pub struct Provider {
    pub base_url: String,
    pub headers: Vec<(String, String)>,
    pub websocket: bool,
}

#[derive(Clone, Copy)]
enum Wire<'a> {
    Clear,
    Set(&'a Provider),
}

/// `~/.codex/config.toml`: the app is started by the OS, not a shell, so a
/// `CODEX_HOME` in dense's own env says nothing about where it looks.
pub fn config_path(cfg: &Config) -> PathBuf {
    cfg.home().join(".codex").join("config.toml")
}

/// Whether a Codex app has run here: it creates `~/.codex` on first launch,
/// with or without a `codex` CLI on PATH.
pub fn detected(cfg: &Config) -> bool {
    cfg.home().join(".codex").is_dir()
}

/// The provider for the logged-in user, or `None` before `dense login`.
pub fn provider(cfg: &Config) -> Option<Provider> {
    let creds = auth::load_creds(cfg);
    if !creds.is_authenticated() {
        return None;
    }
    let device = crate::device::id(cfg).ok();
    Some(Provider {
        // Codex appends `/responses`, landing on `<api>/openai/v1/responses`.
        base_url: harness::with_v1(&Dialect::OpenAi.base_url(cfg)),
        // No session id: one app-server serves many threads, and Codex sends
        // its own per-thread `session-id`.
        headers: harness::condense_headers(cfg, &creds, device.as_deref(), None, KIND),
        websocket: cfg.codex_websocket,
    })
}

/// Point the Codex app at condense. `Ok(None)` before `dense login`, else the
/// config file, whether or not it had to change.
pub fn wire(cfg: &Config) -> Result<Option<PathBuf>> {
    let Some(provider) = provider(cfg) else {
        return Ok(None);
    };
    let path = config_path(cfg);
    update(&path, Wire::Set(&provider))?;
    Ok(Some(path))
}

/// Why routing can't be set in the config as it stands, if it can't: the user
/// picked a provider of their own, or the file is not valid TOML.
pub fn problem(cfg: &Config) -> Option<String> {
    let raw = std::fs::read_to_string(config_path(cfg)).ok()?;
    let probe = Provider {
        base_url: String::new(),
        headers: Vec::new(),
        websocket: false,
    };
    edit(&raw, Wire::Set(&probe)).err().map(|e| e.to_string())
}

/// Whether the config selects dense's provider right now: it is the chosen
/// provider, its table is there, and no active profile picks another. Reads only.
pub fn routed(cfg: &Config) -> bool {
    let Ok(raw) = std::fs::read_to_string(config_path(cfg)) else {
        return false;
    };
    let Ok(doc) = raw.parse::<DocumentMut>() else {
        return false;
    };
    doc.get("model_provider").and_then(Item::as_str) == Some(PROVIDER_ID)
        && doc
            .get("model_providers")
            .and_then(|p| p.get(PROVIDER_ID))
            .is_some()
        && profile_provider(&doc).is_none()
}

/// Take dense's provider back out. Whether the file changed.
pub fn unwire(cfg: &Config) -> Result<bool> {
    update(&config_path(cfg), Wire::Clear)
}

/// Whether the file changed. Written 0600, since it now holds the condense
/// token, at a symlink's target so a managed dotfile stays a link.
fn update(path: &Path, wire: Wire) -> Result<bool> {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if matches!(wire, Wire::Clear) {
                return Ok(false);
            }
            String::new()
        }
        Err(e) => return Err(e).ctx(format!("reading {}", path.display())),
    };
    let Some(body) = edit(&raw, wire)? else {
        return Ok(false);
    };
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Some(dir) = target.parent() {
        std::fs::create_dir_all(dir).ctx(format!("creating {}", dir.display()))?;
    }
    write_private(&target, body.as_bytes()).ctx(format!("writing {}", path.display()))?;
    Ok(true)
}

/// `config` with `wire` applied, or `None` when nothing changes. Comments and
/// layout survive; a provider the user picked is never overridden.
fn edit(config: &str, wire: Wire) -> Result<Option<String>> {
    if matches!(wire, Wire::Clear) && !config.contains(PROVIDER_ID) {
        return Ok(None);
    }
    let mut doc: DocumentMut = config
        .parse()
        .map_err(|_| Error::msg("not valid TOML; left as is"))?;
    let current = doc
        .get("model_provider")
        .and_then(Item::as_str)
        .map(str::to_owned);
    match wire {
        Wire::Set(provider) => {
            if let Some(other) = current.as_deref().filter(|c| *c != PROVIDER_ID) {
                return Err(Error::msg(format!(
                    "model_provider is already `{other}`; left as is"
                )));
            }
            if let Some((profile, other)) = profile_provider(&doc) {
                return Err(Error::msg(format!(
                    "the active profile `{profile}` uses model_provider `{other}`; left as is"
                )));
            }
            doc.insert("model_provider", toml_edit::value(PROVIDER_ID));
            let providers = doc
                .entry("model_providers")
                .or_insert_with(|| {
                    let mut t = Table::new();
                    t.set_implicit(true);
                    Item::Table(t)
                })
                .as_table_mut()
                .ok_or_else(|| Error::msg("model_providers is not a table; left as is"))?;
            providers.insert(PROVIDER_ID, Item::Table(table(provider)));
        }
        Wire::Clear => {
            if current.as_deref() == Some(PROVIDER_ID) {
                doc.remove("model_provider");
            }
            if let Some(providers) = doc
                .get_mut("model_providers")
                .and_then(Item::as_table_like_mut)
            {
                providers.remove(PROVIDER_ID);
                if providers.is_empty() {
                    doc.remove("model_providers");
                }
            }
        }
    }
    let out = doc.to_string();
    Ok((out != config).then_some(out))
}

/// The active `profile`'s own `model_provider`, when it isn't dense's: a
/// profile wins over the top-level key, so dense's would do nothing.
fn profile_provider(doc: &DocumentMut) -> Option<(String, String)> {
    let profile = doc.get("profile")?.as_str()?;
    let theirs = doc
        .get("profiles")?
        .get(profile)?
        .get("model_provider")?
        .as_str()?;
    (theirs != PROVIDER_ID).then(|| (profile.to_string(), theirs.to_string()))
}

fn table(provider: &Provider) -> Table {
    let mut headers = InlineTable::new();
    for (name, value) in &provider.headers {
        headers.insert(name, Value::from(value.as_str()));
    }
    let mut t = Table::new();
    t.insert("name", toml_edit::value("condense"));
    t.insert("base_url", toml_edit::value(provider.base_url.as_str()));
    t.insert("wire_api", toml_edit::value("responses"));
    // The app's own login (ChatGPT or API key) rides as the bearer, as for
    // `dense codex`; condense identity rides in the headers.
    t.insert("requires_openai_auth", toml_edit::value(true));
    t.insert("supports_websockets", toml_edit::value(provider.websocket));
    // Codex only offers its built-in web search tool to providers that declare
    // this. Undocumented; the key name comes from the Codex binary.
    t.insert("supports_standalone_web_search", toml_edit::value(true));
    t.insert("http_headers", toml_edit::value(headers));
    t
}

/// Replace `path` through a temp file that is 0600 from creation, so the
/// token is never readable by others, even briefly.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = crate::atomic::temp_beside(path);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let written = opts
        .open(&tmp)
        .and_then(|mut f| f.write_all(bytes).and_then(|()| f.sync_all()))
        .and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider() -> Provider {
        Provider {
            base_url: "https://api.condense.chat/openai/v1".to_string(),
            headers: vec![
                ("x-condense-kind".to_string(), "codex".to_string()),
                ("x-condense-auth-token".to_string(), "tok".to_string()),
            ],
            websocket: true,
        }
    }

    fn set(config: &str) -> Result<Option<String>> {
        edit(config, Wire::Set(&provider()))
    }

    fn logged_in(root: &Path) -> Config {
        let cfg = Config::for_test(root, "https://api.condense.chat");
        std::fs::create_dir_all(cfg.token_file().parent().unwrap()).unwrap();
        std::fs::write(cfg.token_file(), "tok\n").unwrap();
        cfg
    }

    #[test]
    fn set_selects_dense_and_keeps_the_rest_of_the_file() {
        let before = "# mine\nmodel = \"gpt-5\"\n\n[plugins.\"x@y\"]\nenabled = true\n";
        let after = set(before).unwrap().unwrap();
        assert!(
            after.starts_with("# mine\nmodel = \"gpt-5\"\nmodel_provider = \"condense_app\"\n")
        );
        assert!(after.contains("[plugins.\"x@y\"]\nenabled = true\n"));
        let doc: toml::Table = after.parse().unwrap();
        let p = &doc["model_providers"][PROVIDER_ID];
        assert_eq!(
            p["base_url"].as_str(),
            Some("https://api.condense.chat/openai/v1")
        );
        assert_eq!(p["wire_api"].as_str(), Some("responses"));
        assert_eq!(p["requires_openai_auth"].as_bool(), Some(true));
        assert_eq!(p["supports_standalone_web_search"].as_bool(), Some(true));
        assert_eq!(p["http_headers"]["x-condense-kind"].as_str(), Some("codex"));
        assert_eq!(set(&after).unwrap(), None);
    }

    #[test]
    fn clear_restores_the_file_exactly() {
        for before in [
            "",
            "model = \"gpt-5\"\n",
            "model = \"gpt-5\"\n\n[model_providers.mine]\nname = \"m\"\n",
        ] {
            let wired = set(before).unwrap().unwrap();
            assert_eq!(edit(&wired, Wire::Clear).unwrap().as_deref(), Some(before));
        }
        assert_eq!(edit("model = \"gpt-5\"\n", Wire::Clear).unwrap(), None);
    }

    #[test]
    fn a_rotated_token_is_rewritten_in_place() {
        let wired = set("").unwrap().unwrap();
        let mut moved = provider();
        moved.headers[1].1 = "new".to_string();
        let again = edit(&wired, Wire::Set(&moved)).unwrap().unwrap();
        assert!(again.contains("\"new\"") && !again.contains("\"tok\""));
    }

    #[test]
    fn an_older_block_gains_web_search_on_the_next_wire() {
        let old = "model_provider = \"condense_app\"\n\n\
                   [model_providers.condense_app]\n\
                   name = \"condense\"\n\
                   base_url = \"https://api.condense.chat/openai/v1\"\n\
                   wire_api = \"responses\"\n\
                   requires_openai_auth = true\n\
                   supports_websockets = true\n\
                   http_headers = { x-condense-kind = \"codex\", x-condense-auth-token = \"tok\" }\n";
        let upgraded = set(old).unwrap().unwrap();
        let doc: toml::Table = upgraded.parse().unwrap();
        let p = &doc["model_providers"][PROVIDER_ID];
        assert_eq!(p["supports_standalone_web_search"].as_bool(), Some(true));
        assert_eq!(p["supports_websockets"].as_bool(), Some(true));
        assert_eq!(set(&upgraded).unwrap(), None);
    }

    #[test]
    fn a_provider_the_user_picked_is_left_alone() {
        let theirs = "model_provider = \"azure\"\n";
        assert!(set(theirs).is_err());
        assert_eq!(edit(theirs, Wire::Clear).unwrap(), None);

        let profiled = "profile = \"work\"\n[profiles.work]\nmodel_provider = \"ollama\"\n";
        assert!(set(profiled).is_err());
        let plain_profile = "profile = \"work\"\n[profiles.work]\nmodel = \"o3\"\n";
        assert!(set(plain_profile).unwrap().is_some());

        assert!(set("model = [").is_err());
        assert!(set("model_providers = 3\n").is_err());
    }

    #[test]
    fn wire_needs_a_login_and_unwire_restores_the_file() {
        let root = tempfile::tempdir().unwrap();
        let cfg = Config::for_test(root.path(), "https://api.condense.chat");
        assert_eq!(wire(&cfg).unwrap(), None);
        assert!(!config_path(&cfg).exists());
        assert!(!unwire(&cfg).unwrap());

        let cfg = logged_in(root.path());
        let path = config_path(&cfg);
        assert!(path.starts_with(root.path()));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "model = \"gpt-5\"\n").unwrap();
        assert_eq!(wire(&cfg).unwrap(), Some(path.clone()));
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.contains("model_provider = \"condense_app\""));
        assert!(raw.contains("x-condense-auth-token = \"tok\""), "{raw}");
        assert!(raw.contains("x-condense-device-id"));
        assert!(!raw.contains("x-condense-session-id"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        assert!(routed(&cfg));
        assert!(unwire(&cfg).unwrap());
        assert!(!routed(&cfg));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "model = \"gpt-5\"\n"
        );
    }

    #[test]
    fn problem_names_a_provider_the_user_picked() {
        let root = tempfile::tempdir().unwrap();
        let cfg = logged_in(root.path());
        assert_eq!(problem(&cfg), None);
        let path = config_path(&cfg);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "model_provider = \"azure\"\n").unwrap();
        assert!(problem(&cfg).unwrap().contains("azure"));
        assert!(!routed(&cfg));
        std::fs::write(&path, "").unwrap();
        wire(&cfg).unwrap();
        assert_eq!(problem(&cfg), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_config_is_rewritten_at_its_target() {
        let root = tempfile::tempdir().unwrap();
        let cfg = logged_in(root.path());
        let link = config_path(&cfg);
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        let target = root.path().join("dotfiles.toml");
        std::fs::write(&target, "").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        wire(&cfg).unwrap();
        assert!(link.symlink_metadata().unwrap().file_type().is_symlink());
        assert!(
            std::fs::read_to_string(&target)
                .unwrap()
                .contains(PROVIDER_ID)
        );
    }
}
