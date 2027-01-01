# Install Spawn

Spawn comes in three editions. Each computer needs one of them:

| Edition | For | Windows | Linux |
|---|---|---|---|
| **Client** | the computer that needs help | [Download](https://github.com/musondaAlexander/spawn/releases/latest/download/Spawn-Client-Setup-windows-x86_64.exe) | [Download](https://github.com/musondaAlexander/spawn/releases/latest/download/spawn-client-setup-linux-x86_64) |
| **Controller** | the computer you help from | [Download](https://github.com/musondaAlexander/spawn/releases/latest/download/Spawn-Control-Setup-windows-x86_64.exe) | [Download](https://github.com/musondaAlexander/spawn/releases/latest/download/spawn-control-setup-linux-x86_64) |
| **Server** | a team that shares computers | [Download](https://github.com/musondaAlexander/spawn/releases/latest/download/Spawn-Server-Setup-windows-x86_64.exe) | [Download](https://github.com/musondaAlexander/spawn/releases/latest/download/spawn-server-setup-linux-x86_64) |

This page installs the controller, called *Spawn Control* on your computer. For the others, see [Connect a computer](connect.md) and [Set up a server](server.md).

> **This is an early release.** Until the rules that limit commands are built, anyone with an admin or technician key can run any command on every connected computer, as SYSTEM or root. Every run is recorded. Only connect computers you own or are trusted with, and keep Spawn away from critical systems for now.

## On Windows

1. Download [Spawn Control Setup for Windows](https://github.com/musondaAlexander/spawn/releases/latest/download/Spawn-Control-Setup-windows-x86_64.exe).
2. Open it and choose *Yes* when Windows asks. If Windows says it protected your PC, first [check your download](#check-your-download), then choose *More info* and *Run anyway*. Spawn is not signed with a publisher certificate yet.
3. *Spawn Control* opens by itself. Later, find it in the Start menu. To use it in a browser instead, run `spawn dashboard` in a terminal.

Spawn is built for 64-bit Windows and tested on Windows 11.

## On Linux

Download [Spawn Control Setup for Linux](https://github.com/musondaAlexander/spawn/releases/latest/download/spawn-control-setup-linux-x86_64), then:

```sh
chmod +x spawn-control-setup-linux-x86_64
sudo ./spawn-control-setup-linux-x86_64
spawn dashboard
```

It needs a 64-bit x86 system with systemd and glibc 2.35 or newer, such as Ubuntu 22.04, Debian 12 or Fedora 36.

## Check your download

Every release has a `SHA256SUMS.txt`. Compare its line for your file with what your computer calculates. On Windows:

```powershell
Get-FileHash .\Spawn-Control-Setup-windows-x86_64.exe
```

On Linux:

```sh
sha256sum -c SHA256SUMS.txt --ignore-missing
```

With the [GitHub CLI](https://cli.github.com) you can also check that GitHub built the file from Spawn's public source:

```sh
gh attestation verify spawn-control-setup-linux-x86_64 --repo musondaAlexander/spawn
```

## What setup does

- Installs the `spawn` program and adds it to your PATH.
- Creates a data folder for the key, the database, the settings and the log, which only the system and administrators can read.
- Starts the **Spawn** service, which starts with the computer and restarts after failures.
- On Windows, allows incoming UDP 4433 in the firewall, so computers on the same network can connect directly. Others connect through the relay without it.
- Creates your admin key in your own settings folder, readable only by you, so the `spawn` command works at once.
- Puts the setup files for other computers, `Spawn Node Setup.exe` and `spawn-node-setup-linux-x86_64`, on your Desktop.
- [Prepares Claude Code](claude-code.md).

[Settings and files](settings.md) lists where everything is.

## Update

When there is a new version, Spawn says so: in the dashboard's menu, and in the Spawn window on a computer that gets help. Choose *Update*. Spawn downloads it, checks that it is a genuine release, installs it and restarts by itself. Keys, computers, names, tickets and history stay.

- **A connected computer:** open its page in the dashboard and choose *Update its Spawn*. Nobody has to be there. On the computer itself, `spawn-agent update` does the same (on Windows in `C:\Program Files\Spawn Agent`).
- **Versions before 0.4** cannot do this yet: install 0.4 or newer by hand once.
- [Settings](settings.md#updates) turns looking for updates off.

You can always update by hand as well. Download the newer setup file and open it. It updates the program, renews your key and makes fresh setup files. Your control key, list of computers and history are kept. An older version never replaces a newer one.

To update a connected computer, run the newest client setup there. Who has access stays as it is.

## Remove

- **Windows:** Settings, Apps, then *Spawn Control* or *Spawn Agent*, and *Uninstall*.
- **Linux:** `sudo spawn uninstall` on the control machine, `sudo spawn-agent uninstall` on the others.

Keys and databases are kept, so installing again keeps your computers. Add `--purge` to the command to delete them too. Removing Spawn Control also deletes your key, the setup files on your Desktop and what it added for Claude Code.
