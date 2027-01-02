# Development

You need Rust (rustup installs the version in `rust-toolchain.toml` by itself). Docker is needed only on Windows, to carry the Linux agent in the setup file.

```sh
cargo xtask dist              # the client, controller and server setup files, in dist/
cargo xtask dist --no-linux   # on Windows without Docker: Windows computers only
cargo xtask site              # the website, in target/site/
```

To run everything in terminals without installing services, follow the [quickstart](quickstart.md).

- How work is done here: [AGENT.md](../AGENT.md). Sprints and status: [PLAN.md](../PLAN.md). Why things are the way they are: [DECISIONS.md](../DECISIONS.md). The full specification: [SPAWN.md](../SPAWN.md).
- Build: `cargo build --workspace` · Test: `cargo test --workspace` · Lint: `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings` · Licences and advisories: `cargo deny check` · Agent size guard: `cargo xtask size-check` · Release files: `cargo xtask dist`.
- **Windows Firewall prompts for development builds:** when Windows asks whether to allow `spawn.exe` or `spawn-agent.exe` from `target\`, choose **Cancel**. *Allow* adds a rule that opens every TCP and UDP port on public networks for that program. Nodes still connect through the relay, and the installed service has its own narrow rule (UDP 4433). The setup programs themselves open no listening sockets, so they never prompt.
- Run without installing: `spawn serve --data-dir data` (control service in a terminal), and `spawn-agent --orchestrator-key <64 hex> --key-file node.key --enroll se_…` (the key is in the join information `spawn --json enroll-token` prints; add `--orchestrator 127.0.0.1:4433 --relay disabled` to stay off the relays).
- Cross-network test: `tests/e2e/cross-network.sh` puts control and a node on two Docker networks with no route between them; they connect through the public relays.
- **The Spawn window** (`crates/client/spawn-tray`): `cargo run -p spawn-tray --example pretend_agent -- asked` plays an agent in one of its states (`asked`, `connected`, `offline`, …) and `cargo run -p spawn-tray -- --channel spawn-pretend` shows the window for it. `cargo test -p spawn-orchestrator --test dashboard the_person -- --ignored` (after `cargo build -p spawn-tray`) answers a real call in the real window, pressing its buttons through UI Automation; it opens windows on your desktop.
- Pretend Linux machines on one computer: `bash tests/e2e/linux-nodes.sh add NAME` (on Windows, from Git Bash: PowerShell's `bash` is WSL's) starts an Ubuntu container that boots systemd and runs the real Linux node setup file from your Desktop in it; `ls`, `status`, `log`, `shell` and `rm NAME | --all` manage them. The containers run privileged (systemd needs it), so use them only for testing.
- Docs: `docs/api.md` (HTTPS API and scopes), `docs/protocol.md` (agent protocol and enrolment), `docs/audit.md` (audit log), `docs/api-errors.md` (error envelope).

Crates: `spawn-proto` (wire protocol), `spawn-core` (identity, TLS, install support), `spawn-api` (JSON contract), `spawn-cli` (client commands), `spawn-agent`, and the orchestrator modules under `crates/server/` (`spawn-orchestrator` builds `spawn`, the control program).

## The website

`site/` holds the landing page, and `docs/guide/*.md` the guide. `cargo xtask site` puts them together in `target/site/`. A push to `main` that changes either publishes them to GitHub Pages.

The pages of the guide are listed in `xtask/src/site.rs`. When a feature changes how people use Spawn, change its guide page in the same commit.

For screenshots and videos, a demo dashboard shows made-up computers: `cargo test -p spawn-orchestrator --test dashboard demo -- --ignored`. It writes a sign-in link to `target/demo/link` and runs until you delete that file. `python site/_app.py computers screen settings` takes the website's pictures from it with the real desktop app, light and dark; the `demo` of `--test server_edition` is for `team ticket`, and `window card` needs none. To record Claude Code with the demo, start it with `APPDATA` (Linux: `XDG_CONFIG_HOME`) set to `target/demo/config`: it then uses a limited key that reaches only these computers.

## Releases

**Once, before the first signed release:** `cargo xtask release-key` makes the key that installed programs accept updates from. It puts the private half on your clipboard, to be pasted as the repository secret `SPAWN_RELEASE_KEY`, and says what to do. Commit the public half, `crates/shared/spawn-core/release-key.pub`. Whoever has the private half, or can change the release workflow and push a tag, can run programs on every computer that updates itself. Keep two-step sign-in on for GitHub, and keep a copy of the key in a password manager: without it, every computer has to be updated by hand once.

1. Set `version` in `Cargo.toml`, run `cargo check` to update `Cargo.lock`, and describe the version in `CHANGELOG.md`.
2. Commit, then tag it (`git tag -s v0.2.0 -m "Spawn 0.2.0"`) and push the tag.
3. When the release is published, push `main`, which publishes the website. Not before, if its download buttons name new files.

The release workflow builds the client, controller and server setup files for Windows and Linux, the last two carrying the agents for both, and publishes them with checksums and attestations. The website's download buttons always point to the newest release.

`downloads.yml` records every release's download counts in `downloads.csv` on the `stats` branch, one set a day, because GitHub only shows running totals. The site's *Download numbers* page reads both. Every three hours it also writes the number of setup files downloaded to `downloads.json`, for the badge in the README.
