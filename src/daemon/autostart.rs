//! Per-user autostart for `dense daemon run`: a systemd user unit (Linux), a
//! launchd agent (macOS), a hidden Startup-folder launcher (Windows). The
//! entry pins `--url` so the daemon serves the profile it was installed from,
//! and carries the installing shell's PATH/XDG dirs so it finds the same
//! tools and credentials. There is one entry per user: one daemon owns the
//! shared shim dir.

use std::path::{Path, PathBuf};

use crate::Result;
use crate::config::Config;
use crate::error::{Context, Error};

const LABEL: &str = "chat.condense.dense.daemon";
#[cfg(all(unix, not(target_os = "macos")))]
const UNIT: &str = "dense-daemon.service";
const UTF16_LE_BOM: [u8; 2] = [0xFF, 0xFE];
/// Milliseconds the Windows launcher waits before restarting a crashed daemon.
const VBS_RESTART_MS: u32 = 10_000;

/// What install/uninstall did, for the caller to print.
pub struct Report {
    pub notes: Vec<String>,
    pub path: PathBuf,
}

/// `dense --url <api> daemon run` — the command every autostart entry runs.
pub fn command(cfg: &Config) -> Result<(PathBuf, Vec<String>)> {
    let exe = std::env::current_exe().ctx("locating the dense binary")?;
    Ok((
        exe,
        vec![
            "--url".into(),
            cfg.api_base_url.clone(),
            "daemon".into(),
            "run".into(),
        ],
    ))
}

/// Write the entry and start it now. Fails (leaving the entry, which still
/// applies at next login) when the service manager would not start it.
pub fn install(cfg: &Config) -> Result<Report> {
    let path = entry_path(cfg)?;
    let (exe, args) = command(cfg)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ctx(format!("creating {}", parent.display()))?;
    }
    std::fs::create_dir_all(cfg.daemon_dir()).ctx("creating dense daemon dir")?;
    let mut notes = Vec::new();
    if let Some(note) = replaced_note(cfg, &path) {
        notes.push(note);
    }
    let entry = render(cfg, &exe, &args, &env_vars());
    let entry = if cfg!(windows) {
        utf16_le(&entry)
    } else {
        entry.into_bytes()
    };
    std::fs::write(&path, entry).ctx(format!("writing {}", path.display()))?;
    activate(&path).map_err(|e| {
        Error::msg(format!(
            "autostart entry written to {} but the daemon could not be started: {e}",
            path.display()
        ))
    })?;
    Ok(Report { notes, path })
}

/// The autostart entry, if installed.
pub fn installed(cfg: &Config) -> Option<PathBuf> {
    entry_path(cfg).ok().filter(|p| p.exists())
}

/// Stop and remove the entry; `None` when there was nothing installed.
/// `pid` is the running daemon's, for platforms that stop it by pid.
pub fn uninstall(cfg: &Config, pid: Option<u32>) -> Result<Option<Report>> {
    let Some(path) = installed(cfg) else {
        return Ok(None);
    };
    let notes = deactivate(&path, pid);
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).ctx(format!("removing {}", path.display())),
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = run("systemctl", &["--user", "daemon-reload"]);
    Ok(Some(Report { notes, path }))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn activate(_path: &Path) -> Result<()> {
    run("systemctl", &["--user", "daemon-reload"])?;
    run("systemctl", &["--user", "enable", "--now", UNIT])
}

#[cfg(target_os = "macos")]
fn activate(path: &Path) -> Result<()> {
    let p = path.to_string_lossy();
    let _ = run("launchctl", &["unload", &p]);
    run("launchctl", &["load", "-w", &p])
}

/// WMI creates the launcher, so it sits outside the caller's job object (an SSH
/// session kills its job on exit) and inherits none of the caller's handles,
/// which also lets `dense claude-desktop install | ...` see EOF.
#[cfg(windows)]
fn activate(path: &Path) -> Result<()> {
    run(
        "powershell.exe",
        &["-NoProfile", "-Command", &start_command(path)],
    )
}

#[cfg(all(unix, not(target_os = "macos")))]
fn deactivate(_path: &Path, _pid: Option<u32>) -> Vec<String> {
    run("systemctl", &["--user", "disable", "--now", UNIT])
        .err()
        .map(|e| vec![format!("systemctl disable: {e}")])
        .unwrap_or_default()
}

#[cfg(target_os = "macos")]
fn deactivate(path: &Path, _pid: Option<u32>) -> Vec<String> {
    run("launchctl", &["unload", "-w", &path.to_string_lossy()])
        .err()
        .map(|e| vec![format!("launchctl unload: {e}")])
        .unwrap_or_default()
}

/// The launcher restarts the daemon only while its own file exists, so the
/// file goes first; then the daemon is stopped.
#[cfg(windows)]
fn deactivate(path: &Path, pid: Option<u32>) -> Vec<String> {
    let mut notes = Vec::new();
    if let Err(e) = std::fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        notes.push(format!("removing {}: {e}", path.display()));
    }
    let Some(pid) = pid else { return notes };
    let image = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "dense.exe".into());
    // The image filter keeps a stale, reused pid from killing something else.
    if let Err(e) = run(
        "taskkill",
        &[
            "/F",
            "/FI",
            &format!("PID eq {pid}"),
            "/FI",
            &format!("IMAGENAME eq {image}"),
        ],
    ) {
        notes.push(format!("could not stop daemon pid {pid}: {e}"));
    }
    notes
}

#[cfg(all(unix, not(target_os = "macos")))]
fn entry_path(cfg: &Config) -> Result<PathBuf> {
    let base = cfg
        .config_dir()
        .parent()
        .ok_or_else(|| Error::msg("config dir has no parent"))?;
    Ok(base.join("systemd").join("user").join(UNIT))
}

#[cfg(target_os = "macos")]
fn entry_path(cfg: &Config) -> Result<PathBuf> {
    Ok(cfg
        .home()
        .join("Library")
        .join("LaunchAgents")
        .join(format!("{LABEL}.plist")))
}

/// `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Startup` — the config
/// dir is `%APPDATA%\dense`.
#[cfg(windows)]
fn entry_path(cfg: &Config) -> Result<PathBuf> {
    let appdata = cfg
        .config_dir()
        .parent()
        .ok_or_else(|| Error::msg("config dir has no parent"))?;
    Ok(appdata
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join("Startup")
        .join("dense-daemon.vbs"))
}

/// An entry's text, in either encoding `install` has written.
fn decode_entry(raw: &[u8]) -> String {
    let Some(utf16) = raw.strip_prefix(&UTF16_LE_BOM) else {
        return String::from_utf8_lossy(raw).into_owned();
    };
    let units: Vec<u16> = utf16
        .as_chunks()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    String::from_utf16_lossy(&units)
}

/// Environment the daemon needs to see what the installing shell sees. A
/// Windows logon session already carries the user's environment.
fn env_vars() -> Vec<(String, String)> {
    if cfg!(windows) {
        return Vec::new();
    }
    ["PATH", "XDG_CONFIG_HOME", "XDG_DATA_HOME"]
        .into_iter()
        .filter_map(|k| std::env::var(k).ok().map(|v| (k.to_string(), v)))
        .collect()
}

/// What to tell the user when the entry being overwritten ran the daemon
/// for another condense server: there is one entry per machine.
fn replaced_note(cfg: &Config, entry: &Path) -> Option<String> {
    let raw = std::fs::read(entry).ok()?;
    let old = decode_entry(&raw);
    if old.contains(&cfg.api_base_url) {
        return None;
    }
    let Some(url) = entry_url(&old) else {
        return Some(format!(
            "The background service was set up by another dense install; it now runs for `{}`. \
             Run `dense daemon install` from that install to get it back.",
            cfg.profile()
        ));
    };
    let named = cfg
        .list_cached_profiles()
        .into_iter()
        .chain(std::iter::once("prod".to_string()))
        .find(|n| {
            let p = if n == "prod" {
                Some(crate::profile::Profile::prod())
            } else {
                cfg.load_cached_profile(n)
            };
            p.is_some_and(|p| p.api_url.trim_end_matches('/') == url.trim_end_matches('/'))
        });
    let was = named.map_or_else(|| format!("`{url}`"), |n| format!("profile `{n}` ({url})"));
    Some(format!(
        "The background service ran for {was}; it now runs for profile `{}` instead, \
         since there is one per computer. Claude Desktop and editor routing for {was} \
         is no longer kept up to date. To switch it back: `dense --url {url} daemon install`.",
        cfg.profile()
    ))
}

/// The `--url` the entry passes to `dense`, whatever the entry's format.
fn entry_url(entry: &str) -> Option<String> {
    let rest = &entry[entry.find("--url")? + "--url".len()..];
    let start = rest.find("http")?;
    let url: String = rest[start..]
        .chars()
        .take_while(|c| !c.is_whitespace() && !matches!(c, '<' | '"' | '\''))
        .collect();
    (!url.is_empty()).then_some(url)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn render(_cfg: &Config, exe: &Path, args: &[String], env: &[(String, String)]) -> String {
    render_systemd(exe, args, env)
}

#[cfg(target_os = "macos")]
fn render(cfg: &Config, exe: &Path, args: &[String], env: &[(String, String)]) -> String {
    render_launchd(&cfg.daemon_dir().join("daemon.log"), exe, args, env)
}

#[cfg(windows)]
fn render(_cfg: &Config, exe: &Path, args: &[String], _env: &[(String, String)]) -> String {
    render_vbs(exe, args)
}

/// systemd expands `%` specifiers everywhere and `$VAR` in `ExecStart`,
/// quoted or not, so both are doubled.
#[cfg_attr(
    not(any(test, all(unix, not(target_os = "macos")))),
    expect(dead_code, reason = "the Linux renderer")
)]
fn render_systemd(exe: &Path, args: &[String], env: &[(String, String)]) -> String {
    let quote = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    let exec: Vec<String> = std::iter::once(exe.to_string_lossy().into_owned())
        .chain(args.iter().cloned())
        .map(|a| quote(&a.replace('%', "%%").replace('$', "$$")))
        .collect();
    let environment: String = env
        .iter()
        .map(|(k, v)| {
            format!(
                "Environment={}\n",
                quote(&format!("{k}={v}").replace('%', "%%"))
            )
        })
        .collect();
    format!(
        "[Unit]\nDescription=dense device daemon\nAfter=network-online.target\n\n\
         [Service]\n{environment}ExecStart={}\nRestart=always\nRestartSec=10\n\n\
         [Install]\nWantedBy=default.target\n",
        exec.join(" ")
    )
}

#[cfg_attr(
    not(any(test, target_os = "macos")),
    expect(dead_code, reason = "the macOS renderer")
)]
fn render_launchd(log: &Path, exe: &Path, args: &[String], env: &[(String, String)]) -> String {
    let program: String = std::iter::once(exe.to_string_lossy().into_owned())
        .chain(args.iter().cloned())
        .map(|a| format!("    <string>{}</string>\n", xml_escape(&a)))
        .collect();
    let vars: String = env
        .iter()
        .map(|(k, v)| {
            format!(
                "    <key>{}</key>\n    <string>{}</string>\n",
                xml_escape(k),
                xml_escape(v)
            )
        })
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n<dict>\n\
         \x20 <key>Label</key>\n  <string>{LABEL}</string>\n\
         \x20 <key>ProgramArguments</key>\n  <array>\n{program}  </array>\n\
         \x20 <key>EnvironmentVariables</key>\n  <dict>\n{vars}  </dict>\n\
         \x20 <key>RunAtLoad</key>\n  <true/>\n\
         \x20 <key>KeepAlive</key>\n  <true/>\n\
         \x20 <key>StandardErrorPath</key>\n  <string>{}</string>\n\
         </dict>\n</plist>\n",
        xml_escape(&log.to_string_lossy())
    )
}

/// A VBScript launcher: `Run …, 0, True` runs the console binary with no
/// window and waits; a non-zero exit is restarted while this file exists. `Run`
/// raises when it can't start the binary, and unhandled that's a modal dialog.
#[cfg_attr(
    not(any(test, windows)),
    expect(dead_code, reason = "the Windows renderer")
)]
fn render_vbs(exe: &Path, args: &[String]) -> String {
    let line: Vec<String> = std::iter::once(exe.to_string_lossy().into_owned())
        .chain(args.iter().cloned())
        .map(|a| format!("\"{a}\""))
        .collect();
    format!(
        "Set sh = CreateObject(\"WScript.Shell\")\r\n\
         Set fso = CreateObject(\"Scripting.FileSystemObject\")\r\n\
         Do\r\n\
         \x20 On Error Resume Next\r\n\
         \x20 rc = sh.Run(\"{}\", 0, True)\r\n\
         \x20 failed = Err.Number <> 0\r\n\
         \x20 On Error GoTo 0\r\n\
         \x20 If rc = 0 And Not failed Then Exit Do\r\n\
         \x20 WScript.Sleep {VBS_RESTART_MS}\r\n\
         \x20 If Not fso.FileExists(WScript.ScriptFullName) Then Exit Do\r\n\
         Loop\r\n",
        line.join(" ").replace('"', "\"\"")
    )
}

fn run(program: &str, args: &[&str]) -> Result<()> {
    let out = std::process::Command::new(program)
        .args(args)
        .output()
        .map_err(|e| Error::msg(format!("running {program}: {e}")))?;
    if out.status.success() {
        return Ok(());
    }
    Err(Error::msg(format!(
        "{program} {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&out.stderr).trim()
    )))
}

#[cfg(any(test, windows))]
fn start_command(path: &Path) -> String {
    format!(
        "$r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create \
         -Arguments @{{CommandLine='wscript.exe \"{}\"'}}; if ($r.ReturnValue -ne 0) {{ exit 1 }}",
        path.display().to_string().replace('\'', "''")
    )
}

/// wscript takes a BOM-less `.vbs` for the ANSI codepage, so UTF-8 breaks any
/// non-ASCII path inside it.
fn utf16_le(text: &str) -> Vec<u8> {
    let units = text.encode_utf16().flat_map(u16::to_le_bytes);
    UTF16_LE_BOM.into_iter().chain(units).collect()
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(url: &str) -> Vec<String> {
        ["--url", url, "daemon", "run"].map(str::to_string).to_vec()
    }

    #[test]
    fn the_old_url_is_read_back_from_every_entry_format() {
        let exe = Path::new("/bin/dense");
        let url = "http://api.dev.condense.localhost";
        for entry in [
            render_launchd(Path::new("/tmp/log"), exe, &args(url), &[]),
            render_systemd(exe, &args(url), &[]),
            render_vbs(exe, &args(url)),
        ] {
            assert_eq!(entry_url(&entry).as_deref(), Some(url), "{entry}");
        }
    }

    #[test]
    fn replacing_another_profiles_service_says_which_and_how_back() {
        let root = tempfile::tempdir().unwrap();
        let cfg = Config::for_test(root.path(), "http://127.0.0.1:9");
        let entry = root.path().join("entry");
        let old = "https://api.condense.chat";
        std::fs::write(
            &entry,
            render_systemd(Path::new("/bin/dense"), &args(old), &[]),
        )
        .unwrap();
        let note = replaced_note(&cfg, &entry).unwrap();
        assert!(note.contains("profile `prod`"), "{note}");
        assert!(
            note.contains(&format!("dense --url {old} daemon install")),
            "{note}"
        );

        std::fs::write(
            &entry,
            render_systemd(Path::new("/bin/dense"), &args("http://127.0.0.1:9"), &[]),
        )
        .unwrap();
        assert!(replaced_note(&cfg, &entry).is_none());
        assert!(replaced_note(&cfg, &root.path().join("missing")).is_none());
    }

    #[test]
    fn the_entry_runs_a_command_the_cli_accepts() {
        use clap::Parser;

        let root = tempfile::tempdir().unwrap();
        let cfg = Config::for_test(root.path(), "http://127.0.0.1:9");
        let (_, args) = command(&cfg).unwrap();
        let argv = std::iter::once("dense".to_string()).chain(args);
        assert!(crate::cli::Cli::try_parse_from(argv).is_ok());
    }

    #[test]
    fn start_command_escapes_single_quotes() {
        assert_eq!(
            start_command(Path::new(r"C:\O'Neil\dense-daemon.vbs")),
            r#"$r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{CommandLine='wscript.exe "C:\O''Neil\dense-daemon.vbs"'}; if ($r.ReturnValue -ne 0) { exit 1 }"#
        );
    }

    #[test]
    fn systemd_unit_runs_daemon_with_the_install_env() {
        let env = vec![
            (
                "PATH".to_string(),
                "/home/u/.local/bin:/usr/bin".to_string(),
            ),
            ("XDG_CONFIG_HOME".to_string(), "/home/u/cfg".to_string()),
        ];
        let unit = render_systemd(
            Path::new("/home/u/.local/bin/dense"),
            &args("http://127.0.0.1:9"),
            &env,
        );
        assert!(unit.contains(
            "ExecStart=\"/home/u/.local/bin/dense\" \"--url\" \"http://127.0.0.1:9\" \"daemon\" \"run\"\n"
        ));
        assert!(unit.contains("Environment=\"PATH=/home/u/.local/bin:/usr/bin\"\n"));
        assert!(unit.contains("Environment=\"XDG_CONFIG_HOME=/home/u/cfg\"\n"));
        assert!(unit.contains("Restart=always"));
        assert!(unit.contains("WantedBy=default.target"));
    }

    #[test]
    fn systemd_unit_escapes_specifiers_and_variables() {
        let env = vec![("PATH".to_string(), "/opt/100%/bin".to_string())];
        let unit = render_systemd(Path::new("/x/$HOME/dense"), &args("http://h/a%2Fb"), &env);
        assert!(unit.contains("\"/x/$$HOME/dense\""));
        assert!(unit.contains("\"http://h/a%%2Fb\""));
        assert!(unit.contains("Environment=\"PATH=/opt/100%%/bin\"\n"));
    }

    #[test]
    fn launchd_plist_carries_args_and_env() {
        let env = vec![("PATH".to_string(), "/usr/bin:/a&b".to_string())];
        let plist = render_launchd(
            Path::new("/tmp/daemon.log"),
            Path::new("/usr/local/bin/dense"),
            &args("https://api.condense.chat"),
            &env,
        );
        assert!(plist.contains("<string>chat.condense.dense.daemon</string>"));
        assert!(plist.contains("    <string>/usr/local/bin/dense</string>\n    <string>--url</string>\n    <string>https://api.condense.chat</string>\n"));
        assert!(plist.contains("<key>PATH</key>\n    <string>/usr/bin:/a&amp;b</string>"));
        assert!(plist.contains("<key>KeepAlive</key>\n  <true/>"));
    }

    #[test]
    fn vbs_launcher_doubles_quotes_and_restarts_while_present() {
        let vbs = render_vbs(
            Path::new("C:\\dense.exe"),
            &["daemon".to_string(), "run".to_string()],
        );
        assert!(vbs.contains(
            "rc = sh.Run(\"\"\"C:\\dense.exe\"\" \"\"daemon\"\" \"\"run\"\"\", 0, True)\r\n"
        ));
        assert!(vbs.contains("WScript.Sleep 10000"));
    }

    #[test]
    fn vbs_launcher_survives_run_errors_and_stops_once_its_entry_is_gone() {
        let vbs = render_vbs(Path::new("C:\\dense.exe"), &[]);
        let at = |needle: &str| vbs.find(needle).unwrap();

        assert!(at("On Error Resume Next") < at("sh.Run"));
        assert!(at("sh.Run") < at("failed = Err.Number <> 0"));
        assert!(at("failed = Err.Number <> 0") < at("On Error GoTo 0"));
        // `rc` stays Empty after a failed Run, and Empty = 0 in VBScript.
        assert!(vbs.contains("If rc = 0 And Not failed Then Exit Do"));
        assert!(at("WScript.Sleep") < at("fso.FileExists"));
    }

    #[test]
    fn windows_entries_are_utf16_with_a_bom() {
        assert_eq!(
            utf16_le("Jos\u{e9}"),
            [0xFF, 0xFE, b'J', 0, b'o', 0, b's', 0, 0xE9, 0]
        );
    }

    #[test]
    fn another_profiles_entry_is_recognised_in_either_encoding() {
        let root = tempfile::tempdir().unwrap();
        let entry = root.path().join("entry");
        let body = "--url https://b.example\r\n";
        let here = Config::for_test(root.path(), "https://a.example");
        let there = Config::for_test(root.path(), "https://b.example");
        for raw in [utf16_le(body), body.as_bytes().to_vec()] {
            std::fs::write(&entry, raw).unwrap();
            let note = replaced_note(&here, &entry).expect("replaced");
            assert!(
                note.contains("dense --url https://b.example daemon install"),
                "{note}"
            );
            assert!(replaced_note(&there, &entry).is_none());
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn systemd_entry_lives_next_to_the_config_dir() {
        let root = tempfile::tempdir().unwrap();
        let cfg = Config::for_test(root.path(), "http://127.0.0.1:9");
        assert_eq!(
            entry_path(&cfg).unwrap(),
            root.path().join("systemd/user/dense-daemon.service")
        );
    }
}
