# Changelog

All notable changes to dense. Format follows Conventional Commits; versions
are computed by git-cliff.

## [0.16.6] - 2026-12-21

### Bug Fixes
- Keep --args-from-env first when routing Desktop's engine

## [0.16.5] - 2026-12-16

### Features
- Enable Codex's built-in web search on condense providers

## [0.16.4] - 2026-12-09

### Bug Fixes
- Respect the user's auto-compact window

## [0.16.2] - 2026-12-08

### Bug Fixes
- Banner no longer names Claude Code- Bump serde_json to 1.0.157 for RUSTSEC-2026-0649

### Features
- Add `dense codex-desktop install|status|uninstall`

## [0.16.0] - 2026-12-04

### Documentation
- Describe dense kimchi

### Features
- Route Kimchi through Condense with dense kimchi

### Miscellaneous
- Bump yanked pin-project-lite to 0.2.19

## [0.15.3] - 2026-12-02

### Bug Fixes
- Take dense out of the Codex app's settings

### CI
- Fix clippy 1.100 ordering config and url advisory

### Features
- Route the Codex desktop app via persist- Route Claude Desktop and the Codex app by default- Ask about the Codex app and explain a replaced background service

## [0.15.2] - 2026-11-12

### Bug Fixes
- Route built-in keyless free models- Update rustix for RUSTSEC-2026-0486

### CI
- Use official Ubuntu archive for Linux build dependencies- Fall back to Ubuntu mirror when archive DNS fails

## [0.15.1] - 2026-11-10

### Bug Fixes
- Load /dense commands in Desktop's engine

## [0.15.0] - 2026-11-10

### Documentation
- Add condense.chat, docs and dashboard links

### Features
- Show 30-day savings and new-release notice at launch- Plain weekly savings line instead of the bar- Unify terminal output and clarify savings

### Performance
- Cap the launch lookups at 1.5s

### Refactor
- Pass the footer line as an argument, not an env var

## [0.14.0] - 2026-11-08

### Bug Fixes
- Send the repo on heartbeats for every user

### Documentation
- Guide first sessions and show reproducible savings- Publish coding-agent cost and quality benchmarks

### Features
- Route the Claude Code VS Code extension through dense

## [0.13.0] - 2026-11-06

### Bug Fixes
- Forget the org switch whenever the logged-in user changes- Keep one device id when first runs race- Run dense <tool> directly while the org switch is off- Send only network remotes and look them up once per branch- Cap usage batches per flush so other jobs keep their turn- Tie the machine-wide state to the profile the daemon runs for- Let -e beat CONDENSE_URL and accept a bare zone- Stop a status check turning a starting daemon away- Say an expired code means logging in again- Pick up a login without waiting out the backoff- Report a missing tool before asking for a login- Never lose a shell profile, and respect --no-modify-path- Never add a session id behind a short-flag resume- Put Desktop back when a device leaves its org- Address the device management review- Keep credentials and remote helpers from leaving the machine- Keep launches on unmanaged devices quiet and bounded- Follow redirects within the api's own origin

### Features
- Run device management and offline usage as a daemon job- Follow the org switch and mark routed Desktop sessions- Send git remote, HEAD and dense version on heartbeats- Collect usage on managed devices only, behind cargo features- Route a managed device without any setup- Refuse to undo routing on a device the org manages

### Testing
- Stop two tests racing parallel forks and a reused port- Run the missing-tool test on Unix only- Gate the managed PATH tests on remote-control

## [0.12.0] - 2026-11-05

### Documentation
- Say when the watcher re-hashes a bundle

### Features
- Follow Claude Desktop in any state and offer it in setup

## [0.11.0] - 2026-11-02

### Features
- Route Claude Desktop's engine through condense

## [0.10.0] - 2026-09-20

### Bug Fixes
- Keep output_usd as its own field- Include historical estimates and show gains above limits- Compact report to fit terminal width- Add compact moon phase legend- Compare with and without condense in separate bars- Keep inactive session windows visible- Clarify plan benefits and separate comparison bars- Simplify report hierarchy and share bar scale- Label optimized subscription Dense Claude

### CI
- Retry the release upload when GitHub fails it

### Features
- Tag every request with the harness kind- Subscription limits with condense vs without it- Read the per-model usage API, send the final kind

## [0.9.0] - 2026-09-17

### Bug Fixes
- Keep shipped assets LF on windows checkouts

### Features
- Report account, savings, and session context- /dense:info in every harness, scoped to the run

## [0.8.2] - 2026-09-16

### Bug Fixes
- Spell out the keys on every prompt

## [0.8.1] - 2026-09-16

### Bug Fixes
- Lead the login note with the code, link as fallback

## [0.8.0] - 2026-09-16

### Features
- Sign in first and ask which agent to route- Multiselect which tools to route through condense

### Miscellaneous
- Bump rustls to 0.23.45 for RUSTSEC-2026-0285

## [0.7.3] - 2026-08-31

### Bug Fixes
- Send the ChatGPT-OAuth rewrite back to condense

## [0.7.2] - 2026-08-31

### Bug Fixes
- Don't assert first-party behind an upstream override

### Refactor
- One rule for the Anthropic-only knobs

## [0.7.1] - 2026-08-19

### Bug Fixes
- Force Tool Search off behind an upstream override

## [0.7.0] - 2026-08-15

### Bug Fixes
- POSIX sh compatibility for install.sh- Bump webbrowser for RUSTSEC-2026-0257

### Features
- Proper opencode support

## [0.6.0] - 2026-06-29

### Features
- Route OpenCode through condense via `dense opencode`- Dynamic model resolution + client-side Gemini signature replay- Implement MultiTool trait for OpenCode and enhance run function

### Refactor
- Ride the shared harness via MultiTool- Install thought_signature plugin globally, write-once- Express providers via Dialect types (MultiDialect)- Address review nits — purer apply, no silent drops- Tighten vestigial pub(crate) to private- Collapse Tool/MultiTool + Dialect/MultiDialect into one

## [0.5.0] - 2026-06-23

### Features
- Pin codex's Responses transport (WS default, CONDENSE_CODEX_WEBSOCKET=0 for HTTP)

## [0.4.0] - 2026-06-22

### Bug Fixes
- BYO upstream auth — let codex attach its own credential- Use collision-proof provider id `condense_cli`

### Features
- Route Codex through condense

## [0.3.3] - 2026-06-18

### Bug Fixes
- Pin auto-compact window to the full 1M- Force-enable Tool Search behind the proxy

## [0.3.2] - 2026-06-17

### Bug Fixes
- Assert first-party base url to keep 1M context window

## [0.3.1] - 2026-06-12

### Bug Fixes
- Keep the base URL path when building request URLs

## [0.3.0] - 2026-06-12

### Features
- XDG-style config and data dirs on macOS

## [0.2.0] - 2026-06-11

### Bug Fixes
- Keep every wizard path inside the cliclack frame- Don't suggest a shell restart when nothing was wired

### CI
- Conventional-commit check on PRs; dependabot prefixes; dist retention

### Features
- Fetch binaries and manifests from GitHub releases- Open-source read-the-code note at the top of setup- Cliclack-framed login and register flows

### Miscellaneous
- Bump actions/create-github-app-token from 2 to 3

### Performance
- Size-optimized release profile; dedupe the dep tree

## [0.1.1] - 2026-06-11

### CI
- Portable sha256 in the package step- Begin-release with the releaser app

## [0.1.0] - 2026-06-11

### CI
- Route the release cut through a PR- Dispatch required checks for bot-created release PRs

### Features
- Dense — the durable condense CLI

