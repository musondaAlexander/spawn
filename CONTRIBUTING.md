# Contributing to Spawn

Thank you for helping. Bug reports, ideas, documentation and code are all welcome.

## Report a problem or suggest something

[Open an issue](https://github.com/musondaAlexander/spawn/issues). For a bug, say what you did, what you expected and what happened, with your system and the version `spawn status` shows. Never post keys, tokens, connect codes or setup files.

Found a security problem? Do not open an issue: follow [SECURITY.md](SECURITY.md).

## Change the code

1. **For anything larger than a small fix, open an issue first,** so we can agree on the approach before you spend time on it. [PLAN.md](PLAN.md) shows what is being worked on and [BACKLOG.md](BACKLOG.md) what is waiting.
2. Fork the repository and make a branch. [docs/development.md](docs/development.md) explains how to build, run and test everything, also without installing it.
3. Before you open a pull request, run what CI runs:

   ```sh
   cargo fmt --all --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   cargo deny check
   ```

4. Open the pull request, and say what changes for the person using Spawn.

## House rules

- **Keep the agent small.** It runs on other people's computers. A new dependency in `spawn-agent` needs a good reason, and CI fails above 10 MB.
- **Crates depend on each other only as [PLAN.md](PLAN.md) section 4 allows.** A test enforces it.
- **Guard tests stay as they are.** The release-blocking tests listed in PLAN.md section 7 change only with the maintainer's agreement.
- **Privileged actions are recorded.** Anything that touches a connected computer writes an audit row.
- **Secrets are never logged.**
- **JSON output is a contract.** If you change what `--json` prints, update `docs/json-schemas` and the snapshots.
- **Documentation changes with the code.** If people use Spawn differently after your change, update `docs/guide` in the same pull request.
- **Commit messages** are conventional, scoped and imperative: `fix(scheduler): list jobs in the order they started`.

## Licence of your contribution

Spawn is under the [Apache License 2.0](LICENSE). By contributing, you agree that your contribution is under the same licence (its section 5). Everyone taking part follows the [code of conduct](CODE_OF_CONDUCT.md).
