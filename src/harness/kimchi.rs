use std::fs;
use std::path::PathBuf;

use serde_json::{Map, Value, json};

use crate::api::dialect::Dialect;
use crate::config::Config;
use crate::harness::{self, Target, Tool};
use crate::{Result, ui};

const DENSE_BIN_ENV: &str = "CONDENSE_DENSE_BIN";
const EXTENSION: &str = include_str!("../../assets/kimchi/condense-route.js");
const EXTENSION_FILE: &str = "condense-route.js";
/// The proxy's own default upstreams; a provider already on one needs no
/// override header.
const NATIVE_ANTHROPIC: &str = "https://api.anthropic.com";
const NATIVE_OPENAI: &str = "https://api.openai.com/v1";
const ROUTES_ENV: &str = "CONDENSE_KIMCHI_ROUTES";

pub struct Kimchi {
    extension: Option<PathBuf>,
}

impl Tool for Kimchi {
    /// The extension finds kimchi's providers at runtime and repoints each
    /// OpenAI- or Anthropic-dialect one at condense, for this process only.
    fn apply(&self, cmd: &mut tokio::process::Command, targets: &[Target]) {
        let Some(extension) = &self.extension else {
            return;
        };
        cmd.arg("-e").arg(extension);
        cmd.env(ROUTES_ENV, build_routes(targets));
        if let Ok(exe) = std::env::current_exe() {
            cmd.env(DENSE_BIN_ENV, exe);
        }
    }

    fn binary(&self) -> &str {
        "kimchi"
    }

    fn dialects(&self) -> &'static [Dialect] {
        &[Dialect::Anthropic, Dialect::OpenAi]
    }

    fn kind(&self) -> &'static str {
        "kimchi"
    }

    fn label(&self) -> &str {
        "Kimchi"
    }
}

/// `dense kimchi` — every OpenAI- or Anthropic-compatible provider kimchi has,
/// its own gateway included, rerouted through condense with the real base
/// carried in the upstream-url header.
pub async fn run(cfg: &Config, args: &[String]) -> Result<()> {
    let extension = if takes_extension(args) {
        stage_extension(cfg)
            .map_err(|e| ui::warning(format!("Could not prepare the Kimchi extension: {e}")))
            .ok()
    } else {
        ui::stderr_note(format!(
            "Kimchi may read `{}` as a subcommand, so this run is not routed through Condense",
            args.first().map_or("", String::as_str)
        ));
        None
    };
    harness::launch(cfg, Kimchi { extension }, args).await
}

/// The `CONDENSE_KIMCHI_ROUTES` payload: pi `api` → the condense base a
/// provider speaking it moves to, the headers it gains, and the base that
/// needs no upstream override.
fn build_routes(targets: &[Target]) -> String {
    let mut routes = Map::new();
    for target in targets {
        let (apis, base_url, native): (&[&str], String, &str) = match target.route {
            "anthropic" => (
                &["anthropic-messages"],
                target.base_url.clone(),
                NATIVE_ANTHROPIC,
            ),
            "openai" => (
                &["openai-completions", "openai-responses"],
                harness::with_v1(&target.base_url),
                NATIVE_OPENAI,
            ),
            _ => continue,
        };
        let headers: Map<String, Value> = target
            .headers
            .iter()
            .map(|(name, value)| (name.clone(), json!(escape(value))))
            .collect();
        let entry = json!({"baseUrl": base_url, "headers": headers, "native": native});
        for api in apis {
            routes.insert((*api).to_string(), entry.clone());
        }
    }
    Value::Object(routes).to_string()
}

/// Kimchi resolves `$NAME` and a leading `!` in config strings; keep ours literal.
fn escape(value: &str) -> String {
    let value = value.replace('$', "$$");
    if value.starts_with('!') {
        format!("${value}")
    } else {
        value
    }
}

/// Stage the extension under dense's own data dir, rewriting it only when it
/// changed, so only the kimchi dense launches loads it.
fn stage_extension(cfg: &Config) -> Result<PathBuf> {
    let dir = cfg.data_dir().join("kimchi");
    fs::create_dir_all(&dir)?;
    let file = dir.join(EXTENSION_FILE);
    if fs::read_to_string(&file).ok().as_deref() != Some(EXTENSION) {
        fs::write(&file, EXTENSION)?;
    }
    Ok(file)
}

/// Kimchi dispatches a leading non-flag word to a subcommand (its own or an
/// installed package's) before any session flag is read, and a leading `-e`
/// would turn that subcommand into a prompt; so `-e` only goes ahead of a flag.
fn takes_extension(args: &[String]) -> bool {
    args.first().is_none_or(|first| first.starts_with('-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in for pi: `registerProvider` merges defined keys over the
    /// previous registration, and a registered `baseUrl` moves every model.
    const PI_HARNESS: &str = r#"
import extension from "./condense-route.mjs";
const scenario = JSON.parse(process.env.SCENARIO);
process.env.CONDENSE_KIMCHI_ROUTES = scenario.routes;
const registered = new Map(Object.entries(scenario.registered ?? {}));
const register = (id, config) => {
	const effective = { ...registered.get(id) };
	for (const [key, value] of Object.entries(config)) if (value !== undefined) effective[key] = value;
	registered.set(id, effective);
};
const handlers = {};
let calls = [];
const pi = {
	on: (event, handler) => (handlers[event] ??= []).push(handler),
	registerProvider: (id, config) => {
		calls.push({ id, ...config });
		register(id, config);
	},
	registerCommand: () => {},
};
const ctx = {
	modelRegistry: {
		getAll: () => scenario.models.map((m) => ({ ...m, baseUrl: registered.get(m.provider)?.baseUrl ?? m.baseUrl })),
		getRegisteredProviderConfig: (id) => registered.get(id),
	},
};
extension(pi);
const out = [];
for (const step of scenario.steps) {
	if (typeof step === "string") {
		calls = [];
		for (const handler of handlers[step] ?? []) await handler({ type: step }, ctx);
		out.push(calls.sort((a, b) => a.id.localeCompare(b.id)));
	} else {
		register(step.id, step.config);
	}
}
console.log(JSON.stringify(out));
"#;
    const CONDENSE_ANTHROPIC: &str = "https://api.example.com/anthropic";
    const CONDENSE_OPENAI: &str = "https://api.example.com/openai/v1";
    const GATEWAY_ANTHROPIC: &str = "https://llm.kimchi.dev/anthropic";
    const GATEWAY_OPENAI: &str = "https://llm.kimchi.dev/openai/v1";
    const UPSTREAM: &str = "x-condense-upstream-url";

    fn model(provider: &str, api: &str, base: &str) -> Value {
        json!({"provider": provider, "id": format!("{provider}-m"), "api": api, "baseUrl": base})
    }

    /// Run the staged extension under node against a pi stand-in; `None` when
    /// node is not installed (CI runners always have it).
    fn run_extension(targets: &[Target], mut scenario: Value) -> Option<Value> {
        scenario["routes"] = json!(build_routes(targets));
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("condense-route.mjs"), EXTENSION).unwrap();
        fs::write(dir.path().join("harness.mjs"), PI_HARNESS).unwrap();
        let output = match std::process::Command::new("node")
            .arg(dir.path().join("harness.mjs"))
            .env("SCENARIO", scenario.to_string())
            .output()
        {
            Ok(output) => output,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("node is not installed; skipping the extension check");
                return None;
            }
            Err(e) => panic!("running node: {e}"),
        };
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Some(serde_json::from_slice(&output.stdout).unwrap())
    }

    fn targets() -> Vec<Target> {
        vec![
            Target {
                route: "anthropic",
                base_url: CONDENSE_ANTHROPIC.into(),
                headers: vec![("x-condense-session-id".into(), "s".into())],
                upstream: None,
            },
            Target {
                route: "openai",
                base_url: "https://api.example.com/openai".into(),
                headers: vec![("x-condense-session-id".into(), "s".into())],
                upstream: None,
            },
        ]
    }

    #[test]
    fn apply_puts_the_extension_ahead_of_the_users_flags() {
        let tool = Kimchi {
            extension: Some(PathBuf::from("/d/kimchi/condense-route.js")),
        };
        let mut cmd = tokio::process::Command::new("kimchi");
        tool.apply(&mut cmd, &targets());
        cmd.args(["-p", "hi"]);
        let args: Vec<_> = cmd.as_std().get_args().collect();
        assert_eq!(args, ["-e", "/d/kimchi/condense-route.js", "-p", "hi"]);
        assert!(
            cmd.as_std()
                .get_envs()
                .any(|(k, v)| k == ROUTES_ENV && v.is_some())
        );

        let bare = Kimchi { extension: None };
        let mut cmd = tokio::process::Command::new("kimchi");
        bare.apply(&mut cmd, &targets());
        cmd.args(["update"]);
        let args: Vec<_> = cmd.as_std().get_args().collect();
        assert_eq!(args, ["update"]);
        assert!(cmd.as_std().get_envs().all(|(k, _)| k != ROUTES_ENV));
    }

    #[test]
    fn each_pi_api_maps_to_its_condense_route() {
        let mut targets = targets();
        targets[0]
            .headers
            .push(("x-condense-auth-token".into(), "!t$k".into()));
        let r: Value = serde_json::from_str(&build_routes(&targets)).unwrap();
        let anthropic = &r["anthropic-messages"];
        assert_eq!(anthropic["baseUrl"], CONDENSE_ANTHROPIC);
        assert_eq!(anthropic["native"], NATIVE_ANTHROPIC);
        assert_eq!(anthropic["headers"]["x-condense-auth-token"], "$!t$$k");
        for api in ["openai-completions", "openai-responses"] {
            assert_eq!(r[api]["baseUrl"], CONDENSE_OPENAI, "{api}");
            assert_eq!(r[api]["native"], NATIVE_OPENAI, "{api}");
            assert_eq!(r[api]["headers"]["x-condense-session-id"], "s", "{api}");
        }
        assert_eq!(r.as_object().map(Map::len), Some(3));
    }

    #[test]
    fn gateway_and_user_providers_route_keeping_their_own_headers() {
        let gateway_headers = json!({
            "User-Agent": "kimchi/1",
            "X-Provider-Type": "ai-enabler",
            "X-CastAi-Organization-Id": "org",
        });
        let Some(steps) = run_extension(
            &targets(),
            json!({
                "models": [
                    model("kimchi-dev", "openai-completions", GATEWAY_OPENAI),
                    {"provider": "kimchi-dev", "id": "auto", "api": "openai-completions", "baseUrl": GATEWAY_OPENAI},
                    model("kimchi-dev/openai", "openai-responses", GATEWAY_OPENAI),
                    model("kimchi-dev/openai", "openai-completions", GATEWAY_OPENAI),
                    model("kimchi-dev/anthropic", "anthropic-messages", GATEWAY_ANTHROPIC),
                    model("kimchi-dev/openai-codex", "openai-codex-responses", GATEWAY_OPENAI),
                    model("anthropic", "anthropic-messages", "https://api.anthropic.com/"),
                    model("deepseek", "openai-completions", "https://api.deepseek.com/v1"),
                    model("ollama", "openai-completions", "http://localhost:11434/v1"),
                    model("lan", "openai-completions", "https://192.168.1.5/v1"),
                    model("gemini", "google-generative-ai", "https://generativelanguage.googleapis.com"),
                    model("split", "openai-completions", "https://a.example/v1"),
                    model("split", "openai-completions", "https://b.example/v1"),
                    model("mixed", "openai-completions", "https://c.example/v1"),
                    model("mixed", "anthropic-messages", "https://c.example/v1"),
                ],
                "registered": {"kimchi-dev": {
                    "headers": gateway_headers,
                    "apiKey": "$KIMCHI_API_KEY",
                    "authHeader": true,
                }},
                "steps": ["session_start", "before_agent_start"],
            }),
        ) else {
            return;
        };
        let first = steps[0].as_array().unwrap();
        let ids: Vec<&str> = first.iter().filter_map(|c| c["id"].as_str()).collect();
        assert_eq!(
            ids,
            [
                "anthropic",
                "deepseek",
                "kimchi-dev",
                "kimchi-dev/anthropic",
                "kimchi-dev/openai"
            ]
        );
        let call = |id: &str| first.iter().find(|c| c["id"] == id).unwrap();

        let gateway = call("kimchi-dev");
        assert_eq!(gateway["baseUrl"], CONDENSE_OPENAI);
        assert_eq!(gateway["headers"][UPSTREAM], GATEWAY_OPENAI);
        assert_eq!(gateway["headers"]["x-condense-session-id"], "s");
        for (name, value) in gateway_headers.as_object().unwrap() {
            assert_eq!(&gateway["headers"][name], value, "{name}");
        }
        // Only the base and headers move; the key and auth stay kimchi's.
        assert_eq!(gateway.as_object().map(Map::len), Some(3));

        assert_eq!(call("kimchi-dev/openai")["baseUrl"], CONDENSE_OPENAI);
        let anthropic = call("kimchi-dev/anthropic");
        assert_eq!(anthropic["baseUrl"], CONDENSE_ANTHROPIC);
        assert_eq!(anthropic["headers"][UPSTREAM], GATEWAY_ANTHROPIC);
        assert_eq!(
            call("deepseek")["headers"][UPSTREAM],
            "https://api.deepseek.com/v1"
        );
        assert!(call("anthropic")["headers"][UPSTREAM].is_null());

        assert_eq!(
            steps[1],
            json!([]),
            "an unchanged route is not re-registered"
        );
    }

    #[test]
    fn kimchis_own_re_registration_is_routed_again_before_the_next_prompt() {
        let custom = "https://llm.example.org/openai/v1";
        let Some(steps) = run_extension(
            &targets(),
            json!({
                "models": [model("kimchi-dev", "openai-completions", GATEWAY_OPENAI)],
                "steps": [
                    "session_start",
                    {"id": "kimchi-dev", "config": {"baseUrl": custom, "headers": {"User-Agent": "kimchi/2"}}},
                    "before_agent_start",
                ],
            }),
        ) else {
            return;
        };
        assert_eq!(steps[0][0]["headers"][UPSTREAM], GATEWAY_OPENAI);
        let again = &steps[1][0];
        assert_eq!(again["baseUrl"], CONDENSE_OPENAI);
        assert_eq!(again["headers"][UPSTREAM], custom);
        assert_eq!(again["headers"]["User-Agent"], "kimchi/2");
        assert_eq!(again["headers"]["x-condense-session-id"], "s");
    }

    #[test]
    fn explicit_global_upstream_wins_over_the_providers_own() {
        let mut targets = targets();
        targets[1]
            .headers
            .push((UPSTREAM.into(), "https://forced".into()));
        let Some(steps) = run_extension(
            &targets,
            json!({
                "models": [model("kimchi-dev", "openai-completions", GATEWAY_OPENAI)],
                "steps": ["session_start"],
            }),
        ) else {
            return;
        };
        assert_eq!(steps[0][0]["headers"][UPSTREAM], "https://forced");
    }

    #[test]
    fn only_a_leading_flag_takes_the_extension() {
        let args = |a: &[&str]| a.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        assert!(takes_extension(&args(&[])));
        assert!(takes_extension(&args(&["-p", "update"])));
        assert!(takes_extension(&args(&["--model", "kimchi-dev/auto"])));
        assert!(takes_extension(&args(&["--version"])));
        assert!(takes_extension(&args(&["--", "update"])));
        for first in [
            "update",
            "login",
            "install",
            "my-package-cmd",
            "fix the bug",
        ] {
            assert!(!takes_extension(&args(&[first, "-e", "x"])), "{first}");
        }
    }

    #[test]
    fn the_extension_is_staged_under_denses_data_dir() {
        let root = tempfile::tempdir().unwrap();
        let cfg = Config::for_test(root.path(), "http://127.0.0.1:9");
        let path = stage_extension(&cfg).unwrap();
        assert_eq!(path, cfg.data_dir().join("kimchi").join(EXTENSION_FILE));
        assert_eq!(fs::read_to_string(&path).unwrap(), EXTENSION);
    }
}
