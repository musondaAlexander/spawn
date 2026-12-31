# Commands

The `spawn` command does the dashboard's work in a terminal. For example, to see your computers and run a command on one:

```powershell
spawn ls
spawn exec "GRACE'S LAPTOP" "Get-Service Spooler"
```

A computer is called by words of its name, its alias or its id. Commands run with full rights: as SYSTEM through PowerShell on Windows, and as root through `sh` on Linux.

| Command | What it does |
|---|---|
| `spawn dashboard` | open the dashboard in your browser (`--no-open` prints the link) |
| `spawn status` | is Spawn Control installed and running? |
| `spawn ls [--online] [--tag k=v]` | your machines, and which are connected now |
| `spawn info <node>` | everything about one machine: id, alias, or words of its name |
| `spawn exec <node> <command…>` | run a command on a machine, with live output; Ctrl-C stops it there, while closing the window leaves it running (`--shell`, `--timeout`, `--cwd`, `--env K=V`, `--detach` to return at once) |
| `spawn job ls` / `show <job>` / `output <job>` | past and running jobs, and everything they printed (`--tail`, `--grep`, `--follow`) |
| `spawn job wait <job>` / `cancel <job>` | wait for a job's result (`--timeout`, 540 s by default; the job carries on after), or stop it |
| `spawn ticket ls` / `show <number>` | people asking for help, and one conversation (`--all` for closed ones too) |
| `spawn ticket reply <number> "…"` / `close <number>` | answer in their Spawn window, or close it |
| `spawn whoami` | your user, role and permissions |
| `spawn node pending` | machines waiting for approval |
| `spawn node approve <id> …` / `deny <id> …` | approve or turn away a machine (admins) |
| `spawn node-installer` | fresh node setup files on your Desktop (`--ttl 7d`, `--uses 20`, `--out DIR`) |
| `spawn enroll-token …` | a one-time token instead of a setup file (advanced) |
| `spawn admin create-token --user sam --role technician` | a token for another person (run as administrator; Claude Code gets its own from setup) |
| `spawn admin server-number` / `controllers` | on a server: its number, and who asked to join |
| `spawn admin approve-controller c_… --reason …` / `remove-controller c_… --reason …` | on a server: let a controller in, or take its access |
| `spawn admin revoke-token t_… --reason …` / `add-site …` | revoke a token, add a site |

Every command supports `--json` ([schemas](../json-schemas)). Exit codes: `0` ok, `1` failed (including a command that exited non-zero), `2` usage or validation error, unknown or ambiguous machine, `5` machine offline.

On a computer with the client, `sudo spawn-agent update` installs the newest version, `sudo spawn-agent join <number>` joins a server, `sudo spawn-agent accept` answers requests to connect, `sudo spawn-agent end-access` [ends everyone's access](connect.md#end-access-on-linux), and `sudo spawn-agent status` (Linux) or double-clicking `C:\Program Files\Spawn Agent\spawn-agent.exe` (Windows) shows the service state, node id, connect code and fingerprint.
