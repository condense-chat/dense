//! A live condense session: a heartbeat posted while a tool runs, and an end
//! signal when it exits, so usage and presence track the real process.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::json;

use crate::api::Api;

/// Bounds every git call so a wedged repo never holds up a heartbeat.
const GIT_TIMEOUT: Duration = Duration::from_secs(2);

const HEARTBEAT_SECS: u64 = 30;

/// Longest chat title sent, in characters.
const MAX_TITLE_CHARS: usize = 200;

/// A repo whose remote lookup found nothing (or timed out) is asked again after this.
const REMOTE_RETRY: Duration = Duration::from_secs(300);

/// Reads the tool's current chat name; called right before each heartbeat,
/// None while the chat is unnamed.
pub type TitleReader = Box<dyn FnMut() -> Option<String> + Send>;

/// The remote for the last (cwd, branch) seen; looked up again when either
/// changes, or after [`REMOTE_RETRY`] while it is still missing.
#[derive(Default)]
struct RemoteCache {
    key: Option<(PathBuf, String)>,
    looked_at: Option<Instant>,
    remote: Option<String>,
}

pub struct Session {
    pub id: String,
    thread_titles: crate::codex_titles::Titles,
    title: Arc<Mutex<Option<String>>>,
    title_reader: Arc<Mutex<Option<TitleReader>>>,
}

impl Session {
    pub async fn end(&self, api: &Api) {
        api.post_forget("/v1/sessions/end", &json!({ "session_id": self.id }))
            .await;
    }

    pub fn new() -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            thread_titles: Arc::default(),
            title: Arc::default(),
            title_reader: Arc::default(),
        }
    }

    /// Re-read the chat name with `reader` right before every heartbeat from
    /// now on, so a rename goes out on the next beat.
    pub fn read_title_with(&self, reader: TitleReader) {
        if let Ok(mut slot) = self.title_reader.lock() {
            *slot = Some(reader);
        }
    }

    /// Names by the tool's own thread id, for a tool that can't tell which of
    /// its chats this session is; the server keeps only the one it has seen.
    pub fn thread_titles(&self) -> crate::codex_titles::Titles {
        Arc::clone(&self.thread_titles)
    }

    /// Spawn a background task heartbeating every [`HEARTBEAT_SECS`] until the
    /// returned handle is aborted. The body is rebuilt per beat so cwd/branch
    /// track a long session. `repo` adds the git remote and HEAD.
    pub fn start_heartbeat(&self, api: &Api, repo: bool) -> tokio::task::JoinHandle<()> {
        let api = api.clone();
        let id = self.id.clone();
        let title = Arc::clone(&self.title);
        let reader = Arc::clone(&self.title_reader);
        let thread_titles = Arc::clone(&self.thread_titles);
        tokio::spawn(async move {
            let mut remotes = RemoteCache::default();
            loop {
                let cwd = std::env::current_dir().unwrap_or_default();
                let mut body = body_in(&cwd, &id, &mut remotes, repo).await;
                refresh_title(&reader, &title).await;
                if let Some(t) = title.lock().ok().and_then(|t| t.clone()) {
                    body["title"] = t.into();
                }
                if let Some(names) = thread_titles.lock().ok().filter(|n| !n.is_empty()) {
                    body["thread_titles"] = serde_json::json!(*names);
                }
                api.post_forget("/v1/sessions/heartbeat", &body).await;
                tokio::time::sleep(Duration::from_secs(HEARTBEAT_SECS)).await;
            }
        })
    }
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

/// Run the title reader, if any, off the runtime thread (its first read may
/// scan a long transcript) and store what it says.
async fn refresh_title(
    reader: &Arc<Mutex<Option<TitleReader>>>,
    title: &Arc<Mutex<Option<String>>>,
) {
    let Some(mut read) = reader.lock().ok().and_then(|mut r| r.take()) else {
        return;
    };
    let Ok((read, name)) = tokio::task::spawn_blocking(move || {
        let name = read();
        (read, name)
    })
    .await
    else {
        return;
    };
    if let Ok(mut slot) = reader.lock() {
        slot.get_or_insert(read);
    }
    if let Ok(mut slot) = title.lock() {
        *slot = name.as_deref().and_then(clean_title);
    }
}

async fn body_in(
    cwd: &Path,
    session_id: &str,
    remotes: &mut RemoteCache,
    repo: bool,
) -> serde_json::Value {
    let head = git(cwd, &["rev-parse", "HEAD", "--abbrev-ref", "HEAD"]).await;
    let (branch, head_sha) = match head.as_deref().and_then(|h| h.split_once('\n')) {
        Some((sha, branch)) => (branch.to_string(), Some(sha.to_string())),
        None => (String::new(), None),
    };
    let head_sha = head_sha.filter(|_| repo);
    let key = (cwd.to_path_buf(), branch.clone());
    let missing = head_sha.is_some()
        && remotes.remote.is_none()
        && remotes
            .looked_at
            .is_none_or(|at| at.elapsed() >= REMOTE_RETRY);
    if remotes.key.as_ref() != Some(&key) || missing {
        let tracked = Some(branch.as_str()).filter(|b| !b.is_empty() && *b != "HEAD");
        remotes.remote = match head_sha {
            Some(_) => git_remote(cwd, tracked).await,
            None => None,
        };
        remotes.key = Some(key);
        remotes.looked_at = Some(Instant::now());
    }
    let mut body = json!({
        "session_id": session_id,
        "cwd": cwd.display().to_string(),
        "branch": branch,
        "pid": std::process::id(),
        "host": gethostname::gethostname().to_string_lossy().into_owned(),
        "dense_version": env!("CARGO_PKG_VERSION"),
    });
    if let Some(remote) = &remotes.remote {
        body["git_remote"] = remote.as_str().into();
    }
    if let Some(sha) = head_sha {
        body["head_sha"] = sha.into();
    }
    body
}

/// One line, no control characters, at most [`MAX_TITLE_CHARS`]; `None` when blank.
fn clean_title(raw: &str) -> Option<String> {
    let line = raw
        .split(|c: char| c.is_whitespace() || c.is_control())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    (!line.is_empty()).then(|| line.chars().take(MAX_TITLE_CHARS).collect())
}

async fn git(cwd: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = tokio::process::Command::new("git");
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(test)]
    cmd.env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    let out = tokio::time::timeout(GIT_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !text.is_empty()).then_some(text)
}

/// The branch's upstream remote, else `origin`, else the first remote.
async fn git_remote(cwd: &Path, branch: Option<&str>) -> Option<String> {
    if let Some(b) = branch {
        let key = format!("branch.{b}.remote");
        if let Some(name) = git(cwd, &["config", "--get", &key]).await
            && let Some(url) = remote_url(cwd, &name).await
        {
            return Some(url);
        }
    }
    if let Some(url) = remote_url(cwd, "origin").await {
        return Some(url);
    }
    let names = git(cwd, &["remote"]).await?;
    remote_url(cwd, names.lines().next()?).await
}

async fn remote_url(cwd: &Path, name: &str) -> Option<String> {
    public_remote(&git(cwd, &["remote", "get-url", name]).await?)
}

/// A network remote with credentials, query and fragment removed. Anything else
/// is dropped: local paths and `file://` name directories, and helpers such as
/// `ext::` carry whole commands.
fn public_remote(url: &str) -> Option<String> {
    if url.contains("://") {
        let mut url = reqwest::Url::parse(url).ok()?;
        if !matches!(url.scheme(), "http" | "https" | "ssh" | "git") || url.host_str().is_none() {
            return None;
        }
        url.set_username("").ok()?;
        url.set_password(None).ok()?;
        url.set_query(None);
        url.set_fragment(None);
        return Some(url.into());
    }
    let url = url.split(['?', '#']).next().unwrap_or_default();
    let (user, rest) = url.split_once('@').unwrap_or(("", url));
    let (host, path) = rest.split_once(':')?;
    let scp = !user.contains([':', '/', '\\'])
        && host.len() > 1
        && !host.contains(['/', '\\'])
        && !path.is_empty()
        && !path.starts_with(':');
    scp.then(|| url.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(dir: &Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    fn repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        sh(p, &["init", "-q", "-b", "main"]);
        sh(
            p,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "x",
            ],
        );
        dir
    }

    #[test]
    fn helpers_and_lookalikes_never_go_out() {
        for remote in [
            "ext::sh -c ssh\\ git@host\\ %S\\ /home/me/secret",
            "ext::sh -c \"curl https://host/x\"",
            "gcrypt::/home/me/private.git",
            "gcrypt::rsync://host/backup",
            "fd::3",
            "rsync://host/repo",
            "ftp://host/repo",
            "user:token@host:o/r.git",
            "/home/a@b:c",
            "host:",
            "h:o/r",
        ] {
            assert_eq!(public_remote(remote), None, "{remote}");
        }
    }

    #[test]
    fn a_password_is_never_mistaken_for_the_host() {
        assert_eq!(
            public_remote("https://user:tok@en@git.example/o/r.git").as_deref(),
            Some("https://git.example/o/r.git")
        );
        assert_eq!(
            public_remote("https://user:p/ss@host/o")
                .as_deref()
                .filter(|u| u.contains("ss@")),
            None
        );
    }

    #[test]
    fn only_network_remotes_go_out_and_without_secrets() {
        let p = |u| public_remote(u);
        assert_eq!(
            p("https://u:tok@git.example/o/r.git").as_deref(),
            Some("https://git.example/o/r.git")
        );
        assert_eq!(
            p("https://git.example/o/r.git?private_token=x#frag").as_deref(),
            Some("https://git.example/o/r.git")
        );
        assert_eq!(
            p("git@github.com:o/r.git").as_deref(),
            Some("git@github.com:o/r.git")
        );
        assert_eq!(
            p("ssh://git@host/o/r@x").as_deref(),
            Some("ssh://host/o/r@x")
        );
        assert_eq!(p("/home/u/clients/acme/repo.git"), None);
        assert_eq!(p("../sibling"), None);
        assert_eq!(p("file:///home/u/repo.git"), None);
        assert_eq!(p("C:\\src\\repo"), None);
        assert_eq!(p("./a:b"), None);
    }

    #[test]
    fn a_title_is_one_trimmed_line_and_capped() {
        assert_eq!(
            clean_title("  Fix\nthe \t login\u{7}bug "),
            Some("Fix the login bug".into())
        );
        assert_eq!(clean_title(" \n "), None);
        assert_eq!(
            clean_title(&"é".repeat(300)).map(|t| t.chars().count()),
            Some(MAX_TITLE_CHARS)
        );
    }

    #[tokio::test]
    async fn the_title_is_read_once_per_beat_and_follows_renames() {
        let s = Session::new();
        let names = Arc::new(Mutex::new(vec!["  ", " Second name ", "First name"]));
        let (reads, left) = (Arc::new(Mutex::new(0)), Arc::clone(&names));
        let counted = Arc::clone(&reads);
        s.read_title_with(Box::new(move || {
            *counted.lock().ok()? += 1;
            left.lock().ok()?.pop().map(str::to_string)
        }));
        let now = |s: &Session| s.title.lock().ok().and_then(|t| t.clone());
        refresh_title(&s.title_reader, &s.title).await;
        assert_eq!(now(&s).as_deref(), Some("First name"));
        refresh_title(&s.title_reader, &s.title).await;
        assert_eq!(now(&s).as_deref(), Some("Second name"));
        refresh_title(&s.title_reader, &s.title).await;
        assert!(now(&s).is_none(), "an unnamed chat clears the title");
        assert_eq!(reads.lock().map(|r| *r).ok(), Some(3));
    }

    #[tokio::test]
    async fn without_repo_no_git_fields_go_out() {
        let dir = repo();
        let p = dir.path();
        sh(p, &["remote", "add", "origin", "https://o.example/o.git"]);
        let body = body_in(p, "s", &mut RemoteCache::default(), false).await;
        assert_eq!(body["branch"], "main");
        assert!(body.get("git_remote").is_none() && body.get("head_sha").is_none());
    }

    #[cfg(feature = "session-repo")]
    #[tokio::test]
    async fn body_carries_repo_sha_and_version() {
        let dir = repo();
        let p = dir.path();
        sh(p, &["remote", "add", "zeta", "https://u:t@z.example/z.git"]);
        let body = body_in(p, "s", &mut RemoteCache::default(), true).await;
        assert_eq!(body["git_remote"], "https://z.example/z.git");
        assert_eq!(body["head_sha"].as_str().unwrap().len(), 40);
        assert_eq!(body["branch"], "main");
        assert_eq!(body["dense_version"], env!("CARGO_PKG_VERSION"));

        sh(p, &["remote", "add", "origin", "https://o.example/o.git"]);
        assert_eq!(
            body_in(p, "s", &mut RemoteCache::default(), true).await["git_remote"],
            "https://o.example/o.git"
        );

        sh(p, &["config", "branch.main.remote", "zeta"]);
        assert_eq!(
            body_in(p, "s", &mut RemoteCache::default(), true).await["git_remote"],
            "https://z.example/z.git"
        );
    }

    #[cfg(feature = "session-repo")]
    #[tokio::test]
    async fn remote_is_looked_up_again_only_when_cwd_or_branch_changes() {
        let dir = repo();
        let p = dir.path();
        sh(p, &["remote", "add", "origin", "https://o.example/o.git"]);
        let mut cache = RemoteCache::default();
        body_in(p, "s", &mut cache, true).await;
        sh(
            p,
            &["remote", "set-url", "origin", "https://n.example/n.git"],
        );
        assert_eq!(
            body_in(p, "s", &mut cache, true).await["git_remote"],
            "https://o.example/o.git"
        );
        sh(p, &["checkout", "-q", "-b", "other"]);
        assert_eq!(
            body_in(p, "s", &mut cache, true).await["git_remote"],
            "https://n.example/n.git"
        );
    }

    #[cfg(feature = "session-repo")]
    #[tokio::test]
    async fn a_remote_missing_at_first_is_looked_up_again_later() {
        let dir = repo();
        let p = dir.path();
        let mut cache = RemoteCache::default();
        assert!(
            body_in(p, "s", &mut cache, true)
                .await
                .get("git_remote")
                .is_none()
        );
        sh(p, &["remote", "add", "origin", "https://o.example/o.git"]);
        assert!(
            body_in(p, "s", &mut cache, true)
                .await
                .get("git_remote")
                .is_none()
        );
        cache.looked_at = Instant::now().checked_sub(REMOTE_RETRY);
        assert_eq!(
            body_in(p, "s", &mut cache, true).await["git_remote"],
            "https://o.example/o.git"
        );
    }

    #[tokio::test]
    async fn outside_a_repo_the_git_fields_are_omitted() {
        let dir = tempfile::tempdir().unwrap();
        let body = body_in(dir.path(), "s", &mut RemoteCache::default(), true).await;
        assert!(body.get("git_remote").is_none() && body.get("head_sha").is_none());
        assert_eq!(body["session_id"], "s");
        assert_eq!(body["branch"], "");
    }
}
