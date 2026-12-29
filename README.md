![dense, the Condense CLI](https://raw.githubusercontent.com/condense-chat/.github/main/profile/dense-banner.png)

[condense.chat](https://condense.chat) · [condense.chat/docs](https://condense.chat/docs/) · [helm.condense.chat](https://helm.condense.chat)

**Use fewer tokens in Claude Code, Codex, OpenCode, and Kimchi.** A long debugging session can send the same file reads, diffs, and test logs to the model dozens of times. The open-source `dense` CLI launches your coding agent and routes its model requests through Condense’s hosted compression proxy.

**63.8% lower estimated model cost** across 64 recorded coding sessions. Replaying all 11,712 turns at Claude Opus 4.8 rates put the baseline at $861.28 and condense at $312.20. [See the benchmark replay](#reproduce-the-benchmark).

[Benchmarks](https://condense-chat.github.io/dense/benchmarks/) · [Condense vs. Headroom](https://condense-chat.github.io/dense/compare/headroom/) · [Install](#install) · [Try one session](#try-one-session) · [Privacy](#privacy) · [CLI docs](https://condense.chat/docs/cli/) · [Plans](https://condense.chat/pricing/)

## Install

Start with Claude Code, Codex, OpenCode, or Kimchi installed and working on your machine.

### macOS and Linux

```sh
curl -fsSL https://cli.condense.chat/unix | sh
```

### Windows PowerShell

```powershell
irm https://cli.condense.chat/nt | iex
```

The installer opens setup and signs you in to Condense through your browser. Setup preselects the agents it finds and also routes the Claude desktop app (its local Code sessions) and the Codex app; without a terminal it takes these defaults. **For a one-session trial, press Space to uncheck each selected agent, then Enter, and answer No for Claude Desktop and the Codex app.** Undo later with `dense codex-desktop uninstall` (the Codex app), `dense unpersist codex` (the Codex CLI) or `dense claude-desktop uninstall`. [View the install scripts](https://github.com/condense-chat/dense/tree/main/install).

## Try one session

From your project directory, launch the agent you already use. Pass it the same flags and arguments as usual.

| Claude Code | Codex | OpenCode | Kimchi |
| --- | --- | --- | --- |
| `dense claude` | `dense codex` | `dense opencode` | `dense kimchi` |

Try a task you can verify. For example, open a project with a failing test and ask the agent to find the cause, fix it, and rerun the test. Once it finishes, type `/dense:info` inside the agent to see the input tokens and model cost before and after compression.

Run `dense info` from a separate terminal for lifetime totals. On a Claude subscription, `dense usage` also shows how much of your plan Anthropic says you’ve used and estimates what the same work would have used without compression. [How the estimate works](https://condense.chat/blog/dense-usage/).

<details><summary>Which Kimchi providers are routed</summary>

`dense kimchi` routes any OpenAI- or Anthropic-compatible provider Kimchi has, for that one process. That includes the Kimchi gateway (`auto` too) and providers you added to `~/.config/kimchi/harness/models.json`. Your models, keys and default model stay Kimchi's own, and Kimchi's config files are never changed.

- **Not routed:** native Gemini and Vertex, AWS Bedrock, the ChatGPT subscription rows, and local or `http` endpoints. They keep working, without compression.
- **Subcommands** such as `dense kimchi update` run as usual, without routing. Start a session with a flag, for example `dense kimchi -p "…"`, rather than a bare prompt as the first word.

Inside Kimchi, type `/dense-info` to see this session's savings.

</details>

## Use your usual launch command

If you selected Claude Code during setup, just type `claude`. You can change that choice later for any supported agent.

```sh
dense persist claude     # route future claude sessions through Condense
dense unpersist claude   # return to launching with dense claude on demand
```

## If Condense is unavailable

In a terminal, dense does not switch to your provider by itself: requests fail until Condense is back. To keep working, turn dense off and run your agent directly. These commands work even when Condense can't be reached.

| Where you work | Turn dense off | Then |
| --- | --- | --- |
| Terminal, VS Code and similar editors | `dense unpersist` | Run `claude`, `codex`, `opencode` or `kimchi` without `dense` in front. In an editor, reload the window. |
| Codex app and its editor extension | `dense codex-desktop uninstall` | Restart the app. |
| Claude Desktop | `dense claude-desktop uninstall` | Quit the app before you run the command, then reopen it. |

In Claude Desktop and VS Code, new Claude sessions start directly on their own when dense can't connect to Condense. A session that is already open does not switch.

You need your own login or API key with the provider. Your conversation then goes straight to the provider under that account, without Condense's compression, usage tracking or budgets.

When Condense is back, turn on the tools you use again, for example `dense persist claude codex`, and start a new session. For the apps, run `dense codex-desktop install` or `dense claude-desktop install`. If your organization manages dense on your device, these commands are turned off: ask your admin.

## Reproduce the benchmark

This accelerated [benchmark replay](https://github.com/condense-chat/minmax-bench/tree/main/runs/run-5c61ab52-8eea-4fee-97a4-5c64ee5344af) compares the same coding sessions with and without condense. It runs offline, simulates prompt-cache reads and writes, and prices the resulting token counts at Claude Opus 4.8 rates. The right side shows cumulative estimated cost and tokens.

![Offline benchmark replay across 11,712 turns: baseline $861.28, condense $312.20 in estimated model cost.](https://raw.githubusercontent.com/condense-chat/.github/main/profile/benchmark-replay.gif)

Across all 11,712 turns, condense removed 72.7% of input tokens and reduced estimated model cost by $549.08. Estimated cost fell 9.2% on turns under 16k input tokens and 73.1% in the 400k–800k range. These figures exclude Condense fees.

With [uv](https://docs.astral.sh/uv/) installed, reproduce the report from the saved measurements. No model calls or API key are needed.

```sh
git clone https://github.com/condense-chat/minmax-bench
cd minmax-bench
uv run minmax-bench report 5c61ab52-8eea-4fee-97a4-5c64ee5344af
```

This replay measures the cost of the recorded workload. To see how compression affects the agent’s work, read [how we compare the agent’s next action and full task runs](https://github.com/condense-chat/minmax-bench/blob/main/docs/quality.md).

<details><summary>My agent starts, but I don’t see savings</summary>

Run `dense status` to check your login and `dense doctor` to check the installation. If the session shows `pricing pending`, wait a few minutes and check again. To start a fresh session, launch the agent explicitly, for example with `dense claude`, send a request, and check `/dense:info` in that session. [Agent setup guide](https://condense.chat/docs/coding-agents/).

</details>

<details><summary>More CLI commands</summary>

| Command | What it does |
| --- | --- |
| `dense login / dense logout` | Sign this machine in or out. |
| `dense setup` | Change which agents and desktop apps use Condense. |
| `dense unpersist <tool>` | Stop routing a tool's CLI automatically. |
| `dense claude-desktop uninstall` | Stop routing Claude Desktop and restore its engines. |
| `dense codex-desktop install / status / uninstall` | Route the Codex app (ChatGPT desktop and the IDE extension), check it, or restore its settings. |
| `dense info [SESSION]` | See savings and account settings, or inspect a session. Includes token split charts. Add `--details` for exact counts and IDs; `--bar`, `--matrix`, and `--json` are also available. |
| `dense usage claude` | Check Claude limits and estimated gain. Use --json for usage data or --attributed-only to exclude untagged requests. |
| `dense status` | See your login, tool setup, and background service. Add `--details` for server and diagnostic information. |
| `dense doctor` | Check the CLI installation. |
| `dense self update` | Update the CLI. |
| `dense self uninstall` | Remove the CLI and its shell integration. |

</details>

<details><summary>Build from source</summary>

```sh
cargo build --release
cargo clippy --all-targets -- -D warnings
cargo test
```

For a static Linux binary, build with `--target x86_64-unknown-linux-musl`.

</details>

## Privacy

Your agent’s requests pass through the Condense proxy. By default, conversation content is deleted after seven days of inactivity. Zero data retention is available on request. [Read the retention policy](https://condense.chat/security/).

[Releases](https://github.com/condense-chat/dense/releases) · [Contributing](https://github.com/condense-chat/dense/blob/main/CONTRIBUTING.md) · [MIT license](https://github.com/condense-chat/dense/blob/main/LICENSE) · [Report an issue](https://github.com/condense-chat/dense/issues)
