use crate::api::auth;
use crate::config::Config;
use crate::error::Error;
use crate::{Result, codex_app, daemon, persist, ui};

/// What `dense codex-desktop install` did.
#[derive(Debug, PartialEq)]
pub enum Installed {
    /// Saved, but the settings could not be changed.
    Failed(Vec<String>),
    /// Saved; routes once the user logs in.
    NeedsLogin,
    /// Saved; the organization has routing paused on this device.
    Paused,
    /// The app's settings now select condense.
    Routed,
}

/// Route the Codex app (ChatGPT desktop and the IDE extension) through condense.
pub fn install(cfg: &Config) -> Result<()> {
    let outcome = connect(cfg)?;
    ui::title("Codex app");
    match &outcome {
        Installed::Routed => ui::success("Codex app connected to Condense"),
        Installed::NeedsLogin => ui::note("Setup is saved. Log in to start routing sessions"),
        Installed::Paused => ui::note("Setup is saved. Routing is paused by your organization"),
        Installed::Failed(warnings) => {
            ui::note("Setup is saved, but the Codex app is not connected");
            for warning in warnings {
                ui::warning(warning);
            }
        }
    }
    ui::field("Settings", codex_app::config_path(cfg).display());
    if outcome == Installed::Routed {
        ui::field("Applies", "When the Codex app restarts");
    }
    daemon::managed::note_forced(cfg);
    if outcome == Installed::NeedsLogin {
        ui::hint("Log in", "dense login");
    }
    ui::hint("Check status", "dense codex-desktop status");
    ui::hint("Undo", "dense codex-desktop uninstall");
    Ok(())
}

/// The work behind [`install`], shared with `dense setup`: remember the choice,
/// then point the app's settings at condense.
pub fn connect(cfg: &Config) -> Result<Installed> {
    if !codex_app::detected(cfg) {
        return Err(Error::msg(format!(
            "the Codex app is not set up on this computer ({} is missing); open it once, \
             then run `dense codex-desktop install` again",
            codex_app::config_path(cfg)
                .parent()
                .unwrap_or(cfg.home())
                .display()
        )));
    }
    persist::set_codex_app_choice(cfg, true)?;
    if daemon::managed::switched_off(cfg) {
        return Ok(Installed::Paused);
    }
    if !auth::load_creds(cfg).is_authenticated() {
        return Ok(Installed::NeedsLogin);
    }
    let mut report = persist::ShimReport::default();
    persist::wire_codex_app(cfg, &mut report);
    Ok(if report.codex_app.is_some() {
        Installed::Routed
    } else {
        Installed::Failed(report.warnings)
    })
}

pub fn status(cfg: &Config) -> Result<()> {
    let wanted = persist::load_record(cfg).codex_app_wanted();
    let routed = codex_app::routed(cfg);
    let logged_in = auth::load_creds(cfg).is_authenticated();
    ui::title("Codex app");
    if !codex_app::detected(cfg) {
        ui::note("The Codex app is not set up on this computer");
    } else if daemon::managed::switched_off(cfg) {
        ui::note("Routing is paused by your organization");
    } else if routed && logged_in {
        ui::success("Connected to Condense");
    } else if wanted && !logged_in {
        ui::note("Setup is saved. Log in to start routing sessions");
    } else if wanted {
        ui::note("Setup needs attention");
        if let Some(problem) = codex_app::problem(cfg) {
            ui::warning(problem);
        }
    } else if routed {
        ui::note("Still connected, but not set to stay connected");
    } else {
        ui::note("Not connected");
    }
    ui::field("Settings", codex_app::config_path(cfg).display());
    ui::field(
        "Covers",
        "The Codex app and its IDE extension; the CLI is `dense persist codex`",
    );
    if !logged_in {
        ui::hint("Log in", "dense login");
    }
    if wanted {
        ui::hint("Disconnect", "dense codex-desktop uninstall");
    } else {
        ui::hint("Connect", "dense codex-desktop install");
    }
    Ok(())
}

pub fn uninstall(cfg: &Config) -> Result<()> {
    daemon::managed::refuse_if_managed(cfg, "dense codex-desktop uninstall")?;
    let changed = disconnect(cfg)?;
    ui::title("Codex app");
    if changed {
        ui::success("Condense disconnected from the Codex app");
        ui::field("Restored", codex_app::config_path(cfg).display());
        ui::field("Applies", "When the Codex app restarts");
    } else {
        ui::note("Already disconnected. Nothing to remove");
    }
    ui::hint("Reconnect", "dense codex-desktop install");
    Ok(())
}

/// The work behind [`uninstall`], shared with setup's No: remember it, then
/// take dense's provider back out. A file without it is never rewritten.
/// Whether the settings changed.
pub fn disconnect(cfg: &Config) -> Result<bool> {
    persist::set_codex_app_choice(cfg, false)?;
    codex_app::unwire(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn logged_in_with_codex_config(root: &std::path::Path) -> Config {
        let cfg = Config::for_test(root, "http://127.0.0.1:9");
        std::fs::create_dir_all(cfg.token_file().parent().unwrap()).unwrap();
        std::fs::write(cfg.token_file(), "tok\n").unwrap();
        let config = codex_app::config_path(&cfg);
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        std::fs::write(&config, "model = \"gpt-5\"\n").unwrap();
        cfg
    }

    #[test]
    fn install_routes_the_app_alone_and_uninstall_restores_it() {
        let root = tempfile::tempdir().unwrap();
        let cfg = logged_in_with_codex_config(root.path());
        let config = codex_app::config_path(&cfg);
        let before = std::fs::read(&config).unwrap();

        assert_eq!(connect(&cfg).unwrap(), Installed::Routed);
        assert!(codex_app::routed(&cfg));
        let rec = persist::load_record(&cfg);
        assert!(rec.codex_app_wanted());
        assert!(!rec.tools.contains_key("codex"), "the CLI is not persisted");
        assert!(!persist::shim_path(&cfg, "codex").exists());

        assert!(disconnect(&cfg).unwrap());
        assert_eq!(std::fs::read(&config).unwrap(), before);
        assert!(!persist::load_record(&cfg).codex_app_wanted());
        assert!(
            !disconnect(&cfg).unwrap(),
            "a second uninstall changes nothing"
        );
    }

    #[test]
    fn install_without_a_login_is_saved_and_routes_after_it() {
        let root = tempfile::tempdir().unwrap();
        let cfg = logged_in_with_codex_config(root.path());
        std::fs::remove_file(cfg.token_file()).unwrap();
        assert_eq!(connect(&cfg).unwrap(), Installed::NeedsLogin);
        assert!(!codex_app::routed(&cfg));
        std::fs::write(cfg.token_file(), "tok\n").unwrap();
        persist::rewire_codex_app(&cfg);
        assert!(codex_app::routed(&cfg));
    }

    #[test]
    fn install_leaves_a_provider_the_user_picked() {
        let root = tempfile::tempdir().unwrap();
        let cfg = logged_in_with_codex_config(root.path());
        let config = codex_app::config_path(&cfg);
        std::fs::write(&config, "model_provider = \"azure\"\n").unwrap();
        let Installed::Failed(warnings) = connect(&cfg).unwrap() else {
            panic!("expected a failure");
        };
        assert!(warnings.iter().any(|w| w.contains("azure")));
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            "model_provider = \"azure\"\n"
        );
    }

    #[test]
    fn install_needs_the_app() {
        let root = tempfile::tempdir().unwrap();
        let cfg = Config::for_test(root.path(), "http://127.0.0.1:9");
        assert!(connect(&cfg).is_err());
        assert_eq!(persist::load_record(&cfg).codex_app, None);
    }
}
