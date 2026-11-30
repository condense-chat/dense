//! The savings notice a desktop app shows when it starts: the same line
//! `dense claude` prints, as a native notification, once per app launch.

use std::path::{Path, PathBuf};
use std::sync::Arc;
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
/// How long an exiting engine waits to finish the notice it claimed.
const NOTICE_GRACE: Duration = Duration::from_secs(5);
const OFF_FILE: &str = "notifications-off";
/// The notifier app macOS notifications are posted as.
const SENDER_BUNDLE: &str = "Condense.app";
const SENDER_EXE: &str = "condense-notifier";
const SENDER_ID: &str = "chat.condense.notifier";
#[cfg(target_os = "macos")]
const LSREGISTER: &str = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";

/// One launch of the desktop app an engine runs under.
#[derive(Debug, PartialEq, Eq)]
pub struct App {
    pub exe: Option<PathBuf>,
    pub pid: u32,
    pub started: u64,
}

/// A launch notice running beside an engine; see [`Notice::start`].
pub struct Notice {
    claimed: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<()>,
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

impl Notice {
    /// Starts the launch notice for `kind` in the background.
    pub fn start(cfg: &Config, creds: &Creds, kind: &'static str, label: &str) -> Self {
        let claimed = Arc::new(AtomicBool::new(false));
        let (cfg, creds, label) = (cfg.clone(), creds.clone(), label.to_string());
        let flag = Arc::clone(&claimed);
        let task = tokio::spawn(async move {
            app_launched(&cfg, &creds, kind, &label, &flag).await;
        });
        Self { claimed, task }
    }

    /// Call before the engine exits. The desktop app also starts short-lived
    /// engines; one that claimed this launch's notice must show it first, or
    /// no engine will.
    pub async fn finish(self) {
        if self.claimed.load(Ordering::SeqCst) {
            let _ = tokio::time::timeout(NOTICE_GRACE, self.task).await;
        } else {
            self.task.abort();
        }
    }
}

/// Shows `label`'s savings line, at most once per launch of the desktop app
/// this process runs under. Silent on any failure: it must never get in the
/// way of a session.
///
/// `claimed` is raised once this launch's notice is ours to show, so the
/// caller can wait for it before the process exits.
async fn app_launched(cfg: &Config, creds: &Creds, kind: &str, label: &str, claimed: &AtomicBool) {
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
    let data_dir = cfg.data_dir();
    let shown = tokio::task::spawn_blocking(move || show(&data_dir, &title, &line)).await;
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

/// Writes the notifier app around a copy of `exe` unless it is already
/// current, then signs it ad hoc so Launch Services accepts it.
fn write_sender(bundle: &Path, exe: &Path) -> Result<()> {
    let plist = bundle.join("Contents/Info.plist");
    let plist_body = sender_plist();
    let copy = bundle.join("Contents/MacOS").join(SENDER_EXE);
    let binary = std::fs::read(exe).ctx(format!("reading {}", exe.display()))?;
    let current = std::fs::read_to_string(&plist).is_ok_and(|s| s == plist_body)
        && std::fs::read(&copy).is_ok_and(|b| b == binary);
    if current {
        return Ok(());
    }
    let macos = bundle.join("Contents/MacOS");
    std::fs::create_dir_all(&macos).ctx(format!("creating {}", macos.display()))?;
    // Replaced, not rewritten in place, so a running copy keeps its file.
    let tmp = macos.join(format!("{SENDER_EXE}.tmp"));
    std::fs::write(&tmp, &binary).ctx(format!("writing {}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))
            .ctx(format!("making {} executable", tmp.display()))?;
    }
    std::fs::rename(&tmp, &copy).ctx(format!("writing {}", copy.display()))?;
    std::fs::write(&plist, plist_body).ctx(format!("writing {}", plist.display()))?;
    #[cfg(target_os = "macos")]
    {
        let signed = std::process::Command::new("/usr/bin/codesign")
            .args(["--force", "--sign", "-"])
            .arg(bundle)
            .output()
            .ctx("running codesign")?
            .status
            .success();
        if !signed {
            return Err(Error::msg("codesign failed on the notifier app"));
        }
    }
    Ok(())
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

/// Hands the notice to Condense's notifier app (a copy of this binary in its
/// own bundle). macOS refuses notifications a process posts under another
/// app's identity, so the poster has to be that app.
#[cfg(target_os = "macos")]
fn show(data_dir: &Path, title: &str, body: &str) -> Result<()> {
    let bundle = data_dir.join(SENDER_BUNDLE);
    let exe = std::env::current_exe().ctx("locating dense")?;
    write_sender(&bundle, &exe)?;
    register_sender(&bundle)?;
    let posted = std::process::Command::new(bundle.join("Contents/MacOS").join(SENDER_EXE))
        .args(["notify-post", title, body])
        .stdin(std::process::Stdio::null())
        .status()
        .ctx("running the notifier")?
        .success();
    if posted {
        Ok(())
    } else {
        Err(Error::msg("the notifier failed"))
    }
}

/// `dense notify-post`: post as the app this binary runs in.
#[cfg(target_os = "macos")]
pub fn post(title: &str, body: &str) -> Result<()> {
    // Set before the first show so notify-rust never falls back to its
    // AppleScript lookup, which can block on a prompt.
    notify_rust::set_application(SENDER_ID).map_err(|e| Error::msg(e.to_string()))?;
    notify_rust::Notification::new()
        .summary(title)
        .body(body)
        .show()
        .map(drop)
        .map_err(|e| Error::msg(e.to_string()))
}

#[cfg(not(target_os = "macos"))]
pub fn post(title: &str, body: &str) -> Result<()> {
    show(Path::new(""), title, body)
}

#[cfg(windows)]
fn show(_data_dir: &Path, title: &str, body: &str) -> Result<()> {
    notify_rust::Notification::new()
        .summary(title)
        .body(body)
        .show()
        .map(drop)
        .map_err(|e| Error::msg(e.to_string()))
}

#[cfg(not(any(target_os = "macos", windows)))]
fn show(_data_dir: &Path, _title: &str, _body: &str) -> Result<()> {
    Err(Error::msg(
        "notifications are only shown on macOS and Windows",
    ))
}

/// Registered with Launch Services so macOS knows the id to post as. No
/// sudo: this is the per-user database.
#[cfg(target_os = "macos")]
fn register_sender(bundle: &Path) -> Result<()> {
    let ok = std::process::Command::new(LSREGISTER)
        .arg("-f")
        .arg(bundle)
        .status()
        .ctx("running lsregister")?
        .success();
    if ok {
        Ok(())
    } else {
        Err(Error::msg("lsregister failed"))
    }
}

async fn test(cfg: &Config) -> Result<()> {
    let creds = crate::api::auth::load_creds(cfg);
    let line = match Api::authed(cfg, &creds) {
        Ok(api) => harness::savings_line(&api, "claude_code", FETCH_TIMEOUT).await,
        Err(_) => None,
    };
    let body = line.unwrap_or_else(|| "No savings this week yet".to_string());
    // The same off-runtime-thread path an engine takes.
    let (title, shown, data_dir) = (title("Claude Code"), body.clone(), cfg.data_dir());
    tokio::task::spawn_blocking(move || show(&data_dir, &title, &shown))
        .await
        .map_err(|e| Error::msg(e.to_string()))??;
    ui::success(format!("Sent: {body}"));
    if cfg!(target_os = "macos") {
        ui::note("The first one asks to allow notifications from Condense; allow it to see them");
    }
    if !enabled(cfg) {
        ui::note("Launch notifications are off; turn them on with `dense notifications on`");
    }
    Ok(())
}

fn sender_plist() -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDisplayName</key><string>Condense</string>
  <key>CFBundleExecutable</key><string>{SENDER_EXE}</string>
  <key>CFBundleIdentifier</key><string>{SENDER_ID}</string>
  <key>CFBundleName</key><string>Condense</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>LSUIElement</key><true/>
</dict>
</plist>
"#
    )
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
    fn the_notifier_app_wraps_a_copy_of_dense_and_is_rewritten_on_change() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("dense");
        std::fs::write(&src, "#!/bin/sh\nexit 0\n").unwrap();
        let bundle = tmp.path().join(SENDER_BUNDLE);
        write_sender(&bundle, &src).unwrap();
        let plist = std::fs::read_to_string(bundle.join("Contents/Info.plist")).unwrap();
        assert!(plist.contains("<string>chat.condense.notifier</string>"));
        let copy = bundle.join("Contents/MacOS").join(SENDER_EXE);
        assert_eq!(std::fs::read(&copy).unwrap(), std::fs::read(&src).unwrap());
        let before = std::fs::metadata(&copy).unwrap().modified().unwrap();
        write_sender(&bundle, &src).unwrap();
        assert_eq!(
            std::fs::metadata(&copy).unwrap().modified().unwrap(),
            before
        );
        std::fs::write(&src, "#!/bin/sh\nexit 1\n").unwrap();
        write_sender(&bundle, &src).unwrap();
        assert_eq!(std::fs::read(&copy).unwrap(), std::fs::read(&src).unwrap());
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
