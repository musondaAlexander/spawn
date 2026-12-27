# Security

Spawn runs commands with full rights on other computers, so security reports matter a great deal.

## Report a problem

**Please do not open a public issue.** Use [Report a vulnerability](https://github.com/musondaAlexander/spawn/security/advisories/new) on GitHub, which only the maintainer can read. Include what an attacker could do, the steps to show it, and the version (`spawn status`).

You will get an answer as soon as possible. Once there is a fix, it is published with credit to you, unless you prefer otherwise.

## Supported versions

Only the newest release gets fixes for now.

## Known limits of this release

These are known, so there is no need to report them:

- **Commands are not limited by rules yet.** Anyone with an admin or technician key can run any command, as SYSTEM or root, on every connected computer. Runs are recorded, not prevented. The policy engine is on the [plan](PLAN.md).
- **Setup files are not signed** with a publisher certificate, so Windows warns about them. Each release has checksums and GitHub attestations instead: see [Check your download](docs/guide/install.md#check-your-download).
- **Claude Code runs as your user account.** Its own key limits what it may do in Spawn, but a program running as you could read your key file.
- **Everyone approved on a server reaches every computer on it.** Controllers get a technician's rights: they run commands, but do not decide who joins. Rights per computer or per person are not built yet.
- **Updates trust the release key.** It is a secret of the GitHub repository, so whoever takes over the maintainer's GitHub account could publish an update that installed programs accept. Nothing is installed unless a person starts it. `updates = off` turns it off.
- **Codes are not secret.** A connect code only identifies a computer. It gives no access without confirmation. The same goes for a server's number, which only lets someone ask to join.
