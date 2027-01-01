<p align="center">
  <a href="https://musondaalexander.github.io/spawn/"><img src="site/img/card.png" width="840" alt="Spawn. They read you a code. You fix their computer."></a>
</p>

<p align="center">
  <a href="https://github.com/musondaAlexander/spawn/releases/latest"><img src="https://img.shields.io/github/v/release/musondaAlexander/spawn?label=version&color=17181a&labelColor=55585d" alt="Newest version"></a>
  <a href="https://github.com/musondaAlexander/spawn/actions/workflows/ci.yml"><img src="https://github.com/musondaAlexander/spawn/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI status"></a>
  <a href="https://musondaalexander.github.io/spawn/downloads.html"><img src="https://img.shields.io/endpoint?url=https%3A%2F%2Fraw.githubusercontent.com%2FmusondaAlexander%2Fspawn%2Fstats%2Fdownloads.json&color=17181a&labelColor=55585d" alt="Downloads"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-17181a?labelColor=55585d" alt="Apache 2.0 licence"></a>
</p>

Spawn connects you to Windows and Linux computers on any network, so you can see their screen and use it (Windows), or run commands on them and read back everything they print, yourself or with Claude Code. Someone opens a small file and reads you a nine-digit code. You type it in, and you are connected. No open ports, no VPN, no accounts.

**[Website](https://musondaalexander.github.io/spawn/)** | **[Download](https://github.com/musondaAlexander/spawn/releases/latest)** | **[Guide](docs/guide/install.md)**

> [!WARNING]
> **This is an early release.** Rules that limit which commands are allowed are not built yet: anyone with an admin or technician key can run any command, as SYSTEM or root, on every connected computer. Every run is recorded. Only connect computers you own or are trusted with, and keep Spawn away from critical systems for now.

## Get started

| Edition | For | Download |
|---|---|---|
| **Client** | the computer that needs help | [Windows](https://github.com/musondaAlexander/spawn/releases/latest/download/Spawn-Client-Setup-windows-x86_64.exe), [Linux](https://github.com/musondaAlexander/spawn/releases/latest/download/spawn-client-setup-linux-x86_64) |
| **Controller** | the computer you help from | [Windows](https://github.com/musondaAlexander/spawn/releases/latest/download/Spawn-Control-Setup-windows-x86_64.exe), [Linux](https://github.com/musondaAlexander/spawn/releases/latest/download/spawn-control-setup-linux-x86_64) |
| **Server** | a team that shares computers | [Windows](https://github.com/musondaAlexander/spawn/releases/latest/download/Spawn-Server-Setup-windows-x86_64.exe), [Linux](https://github.com/musondaAlexander/spawn/releases/latest/download/spawn-server-setup-linux-x86_64) |

1. **Install the controller** on your computer ([steps](docs/guide/install.md)). The person you are helping installs the client.
2. **Type in the code** they read you.
3. **They accept,** and you are connected.

![The Spawn Control app, with a field for the code and the connected computers, each drawn as what it is](site/img/computers.webp)

## See their screen

**New in 0.6, for Windows computers.** Choose *View screen* on a computer's page, and its desktop appears in Spawn Control, live. Click, type and open their apps as if you sat at their desk.

![The Spawn Control app showing the screen of a computer called FRONT DESK. A bar at the top of that screen says who sees and controls it, with a Stop button](site/img/screen.webp)

- **They decide, every time:** only look, allow control, or decline. An administrator of a computer can turn the question off for it.
- **They always know:** a bar on their screen says who is there, and *Stop* ends it at once.
- **Quick:** up to 30 pictures a second at 1920x1080, straight from computer to computer when the networks allow it.
- **Private:** encrypted and never saved. The audit log records who asked and for how long, not what was seen. Claude cannot use it.

Both computers need Spawn 0.6. [How to see and control a screen](docs/guide/screen.md)

## Run commands

Work in the app, from a terminal, or by asking Claude Code "can you check Grace's laptop?":

```powershell
spawn ls
spawn exec "GRACE'S LAPTOP" "Get-Service Spooler"
```

## What it does

- **Reaches computers behind home routers.** Connections use [iroh](https://iroh.computer): computers find each other by public key, connect directly when they can, and otherwise through a relay that cannot read the traffic.
- **Shows the screen of Windows computers** and lets you use it, once the person there allows it. For a server where nobody sits, they can allow you for good.
- **Moves files by drag and drop,** both ways, checked when they arrive. [How to move files](docs/guide/files.md)
- **Keeps what commands print,** live and for 30 days (up to 10 MB per stream), with who ran them and when.
- **Works with Claude Code out of the box,** with a separate, limited key: Claude can run commands but never approve, add or remove a computer.
- **Leaves the person in charge.** On Windows, a window shows who has access and ends it with one button. On Linux, [one command](docs/guide/connect.md#end-access-on-linux) does.
- **Takes requests for help.** People ask from the Spawn window on their computer, and you or your team answer from the dashboard.
- **Runs on your own computer.** There is no Spawn account or cloud, and no usage reporting.

## How it fits together

```mermaid
flowchart LR
  you["You: dashboard and spawn command"] --> control
  claude["Claude Code, with its own key"] --> control
  control["Spawn Control<br>on your computer"] <-->|"encrypted, direct when possible"| agent["Spawn Agent<br>on each computer"]
  control <-.->|"otherwise"| relay["Relay<br>cannot read the traffic"]
  relay <-.-> agent
```

## Guide

[Install, update and remove](docs/guide/install.md) | [Connect a computer](docs/guide/connect.md) | [Set up a server](docs/guide/server.md) | [See a screen](docs/guide/screen.md) | [Move files](docs/guide/files.md) | [Tickets](docs/guide/tickets.md) | [Assistant](docs/guide/assistant.md) | [Commands](docs/guide/commands.md) | [Claude Code](docs/guide/claude-code.md) | [Settings and files](docs/guide/settings.md) | [Troubleshooting](docs/guide/troubleshooting.md)

For developers: [building and testing](docs/development.md), the [HTTPS API](docs/api.md), the [agent protocol](docs/protocol.md) and the [audit log](docs/audit.md).

## What comes next

- One command on many computers at once
- Rules for which commands may run where, with approval for risky ones
- Signed setup files and automatic updates

[PLAN.md](PLAN.md) has the full plan, and [BACKLOG.md](BACKLOG.md) the ideas waiting for a place in it.

## Contribute

Bug reports, ideas and code are welcome: start with [CONTRIBUTING.md](CONTRIBUTING.md). Report security problems privately, as [SECURITY.md](SECURITY.md) explains.

## Licence

[Apache License 2.0](LICENSE). The Geist typeface of the website and the dashboard is under the [SIL Open Font License](site/fonts/OFL.txt).
