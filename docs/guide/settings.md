# Settings and files

## In the Spawn Control app

Choose *Settings* at the bottom of the menu. Every choice applies at once.

| Section | What you set there |
|---|---|
| **Appearance** | Light, dark or the same as Windows, and whether your desktop shines through the window |
| **Screen and files** | Whether mouse and keyboard work at once when somebody allows control of their screen, and the folder of this computer that *Files* starts in |
| **Models** | The models of the [assistant](assistant.md) |
| **Server** | The [server](server.md) this controller works with |
| **Controllers** | On a server: who may work through it |
| **Updates** | Which version you have, and whether there is a newer one |

You see *Models*, *Server* and *Controllers* only if you may use them. Appearance, screen and files are yours alone: they are kept for your Windows account on this computer.

## Where everything is

| | Windows | Linux |
|---|---|---|
| Control program | `C:\Program Files\Spawn\spawn.exe` | `/usr/local/bin/spawn` |
| Control data (key, database, `control.conf`, logs) | `C:\ProgramData\Spawn\control` | `/var/lib/spawn/control` |
| Your CLI settings (`client.conf`) | `%APPDATA%\Spawn` | `~/.config/spawn` |
| Claude Code's key (`claude.conf`) | `%APPDATA%\Spawn` | `~/.config/spawn` |
| Claude Code's Spawn skill and permissions | `%USERPROFILE%\.claude` | `~/.claude` |
| Your choices in the Spawn Control app (`app.json`) | `%LOCALAPPDATA%\Spawn` | |
| Agent program | `C:\Program Files\Spawn Agent\spawn-agent.exe` | `/usr/local/bin/spawn-agent` |
| Agent settings (`agent.conf`) | `C:\ProgramData\Spawn\node` | `/etc/spawn/agent.conf` |
| Agent data (key, node id) and log | `C:\ProgramData\Spawn\node` | `/var/lib/spawn/node`, `journalctl -u spawn-agent` |
| [Files](files.md) that go both ways (Spawn Files) | `C:\Users\Public\Spawn Files` | `/srv/spawn-files` |
| The server a controller joined (`server.conf`) | in the control data | in the control data |
| Control log | `C:\ProgramData\Spawn\control\logs\spawn.log` | `journalctl -u spawn` |

`control.conf` keys: `listen` (HTTPS API, default `127.0.0.1:8443`), `quic_listen` (UDP port for direct node connections, default `0.0.0.0:4433`), `relay` (`default`: n0's public relays, so nodes on any network can connect; `disabled`: same network only; or your own relay URLs, `https://…`), `advertise` (direct address hints given to nodes, e.g. `192.168.1.10:4433`; detected when empty), `dashboard_port` (default `8444`; `0` turns the dashboard off; it only ever opens on this machine), `server_mode` (`on` makes this machine [a server](server.md)), and `server_port` (default `8445`: where a controller opens its server's dashboard, at 127.0.0.2 on the controller itself). After changing `relay` or `advertise`, restart the service and make new node setup files (`spawn node-installer`).

## Relays and the code directory

Computers that cannot reach each other directly meet through a relay server. By default these are the public relays of [n0](https://n0.computer), who make iroh, the connection library Spawn uses. A relay forwards encrypted packets and cannot read them.

Codes for [computers someone else set up](connect.md#a-computer-someone-else-set-up) are looked up in a public directory, also run by n0 by default. `code_directory` in `control.conf` and `agent.conf` changes that: `default`, `off`, or the `https://` address of your own.

## Updates

Every few hours Spawn asks GitHub whether there is a newer release. It sends nothing about you or your computers. It installs nothing by itself: a person chooses *Update*, or starts it from the dashboard.

A release counts only if it is signed with Spawn's release key, whose public half is built into the program, and only if it is newer than the installed one. A download that differs from what was signed is thrown away.

`updates = off` in `control.conf` or `agent.conf` stops looking. If you build Spawn yourself, `update_url` (a folder with your release's files) and `update_key` (your own public key, from `cargo xtask release-key`) name your own releases.

## Use Spawn from another computer

By default the API listens on this machine only. To allow other computers:

1. Set `listen = 0.0.0.0:8443` in `C:\ProgramData\Spawn\control\control.conf`, then restart the **Spawn** service.
2. Allow TCP 8443 in the firewall.
3. Give each person their own token (`spawn admin create-token`) and the fingerprint from `C:\ProgramData\Spawn\control\orchestrator.fingerprint`. They set `SPAWN_URL=https://<control-ip>:8443`, `SPAWN_FINGERPRINT` and `SPAWN_TOKEN`.

The connection is pinned to your control machine's key, so nobody can impersonate it. For a team, [a server](server.md) is simpler: controllers join it by number, without a token or an open port.
