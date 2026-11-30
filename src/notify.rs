//! The savings notice a desktop app shows when it starts: the same line
//! `dense claude` prints, as a native notification, once per app launch.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::api::Api;
use crate::api::auth::Creds;
use crate::config::Config;
use crate::error::{Context, Error};
use crate::{Result, harness, ui};

const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
/// Processes that start apps rather than belong to one.
const LAUNCHERS: &[&str] = &[
    "explorer.exe",
    "launchd",
    "sihost.exe",
    "svchost.exe",
    "userinit.exe",
];
const MARKER_DIR: &str = "launch-notices";
const MARKER_TTL: Duration = Duration::from_secs(7 * 86_400);
const MAX_DEPTH: usize = 16;
const OFF_FILE: &str = "notifications-off";

/// One launch of the desktop app an engine runs under.
#[derive(Debug, PartialEq, Eq)]
pub struct App {
    pub exe: Option<PathBuf>,
    pub pid: u32,
    pub started: u64,
}

/// A process as the ancestor walk sees it.
#[derive(Clone, Debug)]
struct Proc {
    exe: Option<PathBuf>,
    name: String,
    parent: Option<u32>,
    pid: u32,
    started: u64,
}

impl App {
    fn marker(&self, kind: &str) -> String {
        format!("{kind}-{}-{}", self.pid, self.started)
    }
}

/// Shows `label`'s savings line, at most once per launch of the desktop app
/// this process runs under. Silent on any failure: it must never get in the
/// way of a session.
///
/// `claimed` is raised once this launch's notice is ours to show, so the
/// caller can wait for it before the process exits.
pub async fn app_launched(
    cfg: &Config,
    creds: &Creds,
    kind: &str,
    label: &str,
    claimed: &AtomicBool,
) {
    if !enabled(cfg) {
        return;
    }
    let Some(app) = tokio::task::spawn_blocking(app_instance)
        .await
        .ok()
        .flatten()
    else {
        return;
    };
    let dir = cfg.data_dir().join(MARKER_DIR);
    let marker = dir.join(app.marker(kind));
    if marker.exists() {
        return;
    }
    let Ok(api) = Api::authed(cfg, creds) else {
        return;
    };
    let Some(line) = harness::savings_line(&api, kind, FETCH_TIMEOUT).await else {
        return;
    };
    // Claimed only once there is a line, so an engine that exits before its
    // fetch lands leaves the notice to the next one.
    if !claim(&dir, &marker) {
        return;
    }
    claimed.store(true, Ordering::SeqCst);
    let title = title(label);
    let bundle = app.exe.as_deref().and_then(bundle_of);
    let shown = tokio::task::spawn_blocking(move || show(bundle.as_deref(), &title, &line)).await;
    let outcome = match shown {
        Ok(Ok(())) => "shown".to_string(),
        Ok(Err(e)) => format!("failed: {e}"),
        Err(e) => format!("failed: {e}"),
    };
    crate::desktop::engine::log(
        cfg,
        &format!("launch notice {}: {outcome}", app.marker(kind)),
    );
}

pub fn enabled(cfg: &Config) -> bool {
    !cfg.data_dir().join(OFF_FILE).exists()
}

/// `dense notifications on|off|status|test`.
pub async fn run(cfg: &Config, action: &str) -> Result<()> {
    match action {
        "on" | "off" => {
            set_enabled(cfg, action == "on")?;
            report(cfg);
            Ok(())
        }
        "test" => test(cfg).await,
        _ => {
            report(cfg);
            Ok(())
        }
    }
}

pub fn set_enabled(cfg: &Config, on: bool) -> Result<()> {
    let path = cfg.data_dir().join(OFF_FILE);
    if on {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(e).ctx(format!("removing {}", path.display()))
            }
            _ => Ok(()),
        };
    }
    std::fs::create_dir_all(cfg.data_dir()).ctx("creating dense data dir")?;
    std::fs::write(&path, "").ctx(format!("writing {}", path.display()))
}

#[cfg(any(target_os = "macos", windows))]
fn app_instance() -> Option<App> {
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

    let mut sys = System::new();
    let kind = ProcessRefreshKind::nothing().with_exe(UpdateKind::OnlyIfNotSet);
    let lookup = |pid: u32| {
        let pid = Pid::from_u32(pid);
        sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, kind);
        sys.process(pid).map(|p| Proc {
            exe: p.exe().map(Path::to_path_buf),
            name: p.name().to_string_lossy().into_owned(),
            parent: p.parent().map(Pid::as_u32),
            pid: pid.as_u32(),
            started: p.start_time(),
        })
    };
    app_root(std::process::id(), lookup)
}

#[cfg(not(any(target_os = "macos", windows)))]
fn app_instance() -> Option<App> {
    None
}

/// The topmost ancestor of `pid` that an app launcher started: on macOS the
/// app's main process (launchd's child), on Windows the one Explorer started.
fn app_root(pid: u32, mut lookup: impl FnMut(u32) -> Option<Proc>) -> Option<App> {
    let mut current = lookup(pid)?;
    for _ in 0..MAX_DEPTH {
        let parent = current.parent.filter(|&p| p > 1).and_then(&mut lookup);
        match parent {
            Some(p) if !is_launcher(&p, &current) => current = p,
            _ => {
                return Some(App {
                    exe: current.exe,
                    pid: current.pid,
                    started: current.started,
                });
            }
        }
    }
    None
}

/// The enclosing `.app` bundle of a macOS executable.
fn bundle_of(exe: &Path) -> Option<PathBuf> {
    exe.ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"))
        .map(Path::to_path_buf)
}

/// Atomic, so engines that start together show one notice.
fn claim(dir: &Path, marker: &Path) -> bool {
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    prune(dir);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(marker)
        .is_ok()
}

/// A reused pid can't be told from the parent it replaced, so a launch is
/// keyed by pid and start time both.
fn is_launcher(parent: &Proc, child: &Proc) -> bool {
    parent.started > child.started || LAUNCHERS.contains(&parent.name.to_lowercase().as_str())
}

fn prune(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let stale = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age > MARKER_TTL);
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

fn report(cfg: &Config) {
    if enabled(cfg) {
        ui::success("Desktop launch notifications are on");
        ui::hint("Turn off", "dense notifications off");
    } else {
        ui::success("Desktop launch notifications are off");
        ui::hint("Turn on", "dense notifications on");
    }
}

/// Posts as the app that launched (its icon, its notification settings) when
/// its bundle id is known.
#[cfg(target_os = "macos")]
fn show(bundle: Option<&Path>, title: &str, body: &str) -> Result<()> {
    if let Some(id) = bundle.and_then(bundle_id) {
        let _ = notify_rust::set_application(&id);
    }
    notify_rust::Notification::new()
        .summary(title)
        .body(body)
        .show()
        .map(drop)
        .map_err(|e| Error::msg(e.to_string()))
}

#[cfg(windows)]
fn show(_bundle: Option<&Path>, title: &str, body: &str) -> Result<()> {
    notify_rust::Notification::new()
        .summary(title)
        .body(body)
        .show()
        .map(drop)
        .map_err(|e| Error::msg(e.to_string()))
}

#[cfg(not(any(target_os = "macos", windows)))]
fn show(_bundle: Option<&Path>, _title: &str, _body: &str) -> Result<()> {
    Err(Error::msg(
        "notifications are only shown on macOS and Windows",
    ))
}

#[cfg(target_os = "macos")]
fn bundle_id(bundle: &Path) -> Option<String> {
    let out = std::process::Command::new("/usr/bin/defaults")
        .arg("read")
        .arg(bundle.join("Contents/Info"))
        .arg("CFBundleIdentifier")
        .output()
        .ok()?;
    let id = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (out.status.success() && !id.is_empty()).then_some(id)
}

async fn test(cfg: &Config) -> Result<()> {
    let creds = crate::api::auth::load_creds(cfg);
    let line = match Api::authed(cfg, &creds) {
        Ok(api) => harness::savings_line(&api, "claude_code", FETCH_TIMEOUT).await,
        Err(_) => None,
    };
    let body = line.unwrap_or_else(|| "No savings this week yet".to_string());
    let bundle = Path::new("/Applications/Claude.app");
    let bundle = bundle.exists().then_some(bundle);
    show(bundle, &title("Claude Code"), &body)?;
    ui::success(format!("Sent: {body}"));
    if !enabled(cfg) {
        ui::note("Launch notifications are off; turn them on with `dense notifications on`");
    }
    Ok(())
}

fn title(label: &str) -> String {
    format!("{label} is using Condense")
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn proc(pid: u32, parent: u32, name: &str, started: u64) -> Proc {
        Proc {
            exe: Some(PathBuf::from(format!("/bin/{name}"))),
            name: name.to_string(),
            parent: Some(parent),
            pid,
            started,
        }
    }

    fn walk(tree: &[Proc], from: u32) -> Option<(u32, u64)> {
        let map: HashMap<u32, Proc> = tree.iter().map(|p| (p.pid, p.clone())).collect();
        app_root(from, |pid| map.get(&pid).cloned()).map(|a| (a.pid, a.started))
    }

    #[test]
    fn macos_engine_resolves_to_the_apps_main_process() {
        let tree = [
            proc(2059, 1, "Claude", 100),
            proc(2309, 2059, "disclaimer", 114),
            proc(2310, 2309, "claude", 114),
        ];
        assert_eq!(walk(&tree, 2310), Some((2059, 100)));
    }

    #[test]
    fn windows_engine_stops_below_explorer() {
        let tree = [
            proc(10, 4, "explorer.exe", 5),
            proc(500, 10, "Claude.exe", 100),
            proc(640, 500, "claude.exe", 120),
        ];
        assert_eq!(walk(&tree, 640), Some((500, 100)));
    }

    #[test]
    fn a_reused_parent_pid_ends_the_walk() {
        let tree = [
            proc(700, 1, "unrelated", 900),
            proc(640, 700, "claude.exe", 120),
        ];
        assert_eq!(walk(&tree, 640), Some((640, 120)));
    }

    #[test]
    fn an_orphan_is_its_own_app_and_a_missing_self_is_none() {
        let tree = [proc(640, 9999, "claude", 120)];
        assert_eq!(walk(&tree, 640), Some((640, 120)));
        assert_eq!(walk(&tree, 1), None);
    }

    #[test]
    fn a_cycle_gives_up() {
        let tree = [proc(5, 6, "a", 1), proc(6, 5, "b", 1)];
        assert_eq!(walk(&tree, 5), None);
    }

    #[test]
    fn bundle_is_the_enclosing_app() {
        assert_eq!(
            bundle_of(Path::new("/Applications/Claude.app/Contents/MacOS/Claude")),
            Some(PathBuf::from("/Applications/Claude.app"))
        );
        assert_eq!(bundle_of(Path::new("C:/Claude/Claude.exe")), None);
    }

    #[test]
    fn one_claim_per_launch() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(MARKER_DIR);
        let app = App {
            exe: None,
            pid: 2059,
            started: 100,
        };
        let marker = dir.join(app.marker("claude_code"));
        assert!(claim(&dir, &marker));
        assert!(!claim(&dir, &marker));
        let relaunch = App {
            started: 200,
            ..app
        };
        assert!(claim(&dir, &dir.join(relaunch.marker("claude_code"))));
        assert!(claim(&dir, &dir.join(relaunch.marker("codex"))));
    }

    #[test]
    fn notifications_toggle_off_and_on() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = Config::for_test(tmp.path(), "https://api.condense.chat");
        assert!(enabled(&cfg));
        set_enabled(&cfg, false).unwrap();
        assert!(!enabled(&cfg));
        set_enabled(&cfg, false).unwrap();
        set_enabled(&cfg, true).unwrap();
        assert!(enabled(&cfg));
        set_enabled(&cfg, true).unwrap();
    }
}
