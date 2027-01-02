# Set up a server

A server is for a team. It keeps one list of computers and one history, and everyone who works through it sees the same. You do not need one to help people on your own: a controller is enough.

> **This is an early release.** Everyone you approve on a server can run any command, as SYSTEM or root, on every computer that joined it. Every run is recorded under their name. Approve only people you trust with all of them.

## 1. Install it

Choose a computer that is always on and has internet access. It needs no open ports and no fixed address.

- **Windows:** open [Spawn Server Setup](https://github.com/musondaAlexander/spawn/releases/latest/download/Spawn-Server-Setup-windows-x86_64.exe).
- **Linux:** download [the Linux setup](https://github.com/musondaAlexander/spawn/releases/latest/download/spawn-server-setup-linux-x86_64), then:

  ```sh
  chmod +x spawn-server-setup-linux-x86_64
  sudo ./spawn-server-setup-linux-x86_64
  ```

Setup ends with the server's number, twenty digits such as `4821 0937 5516 2240 7713`. The dashboard shows it too, under *Controllers* (in the Windows app: *Settings*, then *Controllers*).

If Spawn Controller is on that computer already, the server setup turns it into a server. It keeps its computers and history.

## 2. Join it

**A controller:** in the Windows app, choose *Settings*, then *Server*; in the dashboard, choose *Server*. Type in the number and choose *Join server*.

**A computer:** open *Spawn* from the Start menu, choose *Join a server* and type in the number. On Linux:

```sh
sudo spawn-agent join 4821 0937 5516 2240 7713
```

Joining needs an administrator of that computer.

## 3. Approve them on the server

Joining is only asking. Names can be made up, so compare the code first: the server and the one who joins show the same nine digits.

- **Controllers** wait under *Controllers*. Choose *Approve*.
- **Computers** wait under *Computers*. Choose *Connect*.

On a server without a screen, use its terminal, with `sudo`:

```sh
sudo spawn admin server-number
sudo spawn admin controllers
sudo spawn admin approve-controller c_1a2b3c4d --reason "new in support"
spawn node pending
spawn node approve n_1a2b3c4d --name "FRONT DESK" --device-type desktop --purpose support --reason "front desk"
```

## 4. Work through it

On the controller, in the Windows app choose *Settings*, then *Server*, then *Open its computers*. In the dashboard, choose *Server*, then *Open the server*. The server's computers open in the same place, through the same encrypted connection. You can run commands and read history there. Only the server's own administrators connect and remove computers.

The computers you connect on your controller yourself stay on it. The server does not see them.

The `spawn` command and Claude Code work with the computers of the machine they run on. They do not reach a server from a controller yet.

## Take access away

- **A controller:** *Remove* under *Controllers* on the server. It works at once, also for pages it has open.
- **A computer:** its page on the server, *Remove this computer*. The person there can also end the server's access in their Spawn window, or on Linux with `sudo spawn-agent end-access`.
- **Leave a server:** on the controller, *Server* (in the Windows app under *Settings*), then *Leave this server*.

## Turn server mode on or off

`server_mode = on` or `off` in `control.conf`, then restart the **Spawn** service. [Settings and files](settings.md) says where that file is.

## Why the number is so long

It proves that you reached the right server. A computer that joins a server gives it full access, and nobody could tell a fake server with the same short code from the real one. Nobody can make a second server with the same twenty digits. The number is not a secret: on its own it only lets someone ask.
