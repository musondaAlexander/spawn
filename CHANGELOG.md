# Changelog

What changes for people who use Spawn, newest version first. Versions follow [semantic versioning](https://semver.org); before 1.0, any version may change how things work.

## 0.2.1

- Give a computer a name you know, such as *Grace's laptop*, on its page. Before, a computer connected with only its code was always listed under its own name. Nothing changes on the computer itself.

## 0.2.0

Spawn now comes in three editions: client, controller and server.

- **Client:** a setup file anyone can download, for the computer that needs help. It shows a code, and nobody gets in until the person there accepts. Until now, every computer needed a setup file made by a controller; those still work.
- **Server:** one list of computers and one history for a team. Clients and controllers join it with its twenty-digit number, and an administrator of the server approves each of them. A controller opens the server's dashboard from its own.
- *Join a server* in the Spawn window, `spawn-agent join` on Linux, and *Server* in the controller's dashboard.
- `spawn admin` commands for a server without a screen: `server-number`, `controllers`, `approve-controller` and `remove-controller`.
- Running the client setup on a computer that has Spawn updates it and changes nobody's access.

## 0.1.0

The first public release, an early one: read the [known limits](https://github.com/musondaAlexander/spawn/blob/main/SECURITY.md#known-limits-of-this-release) before you connect a computer that matters.

- Setup files that install Spawn Control on Windows and Linux, and make the setup files for other computers.
- Connect a computer by the nine-digit code on its screen, on any network, without open ports or a VPN.
- A dashboard on your own computer: connect computers, see how they are doing, run commands, and read past output.
- The `spawn` command, with JSON output for scripts.
- A window on the other computer (Windows) that shows who has access and ends it.
- Claude Code prepared by setup, with its own limited key.
