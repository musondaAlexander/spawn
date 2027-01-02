# Changelog

What changes for people who use Spawn, newest version first. Versions follow [semantic versioning](https://semver.org); before 1.0, any version may change how things work.

## 0.6.4 (not released yet)

- **Settings in the Spawn Control app,** at the bottom of its menu, for everything that can be set. New there:
  - **Light or dark:** the same as Windows, always light, or always dark.
  - **See-through window:** turn it off if you do not want your desktop to shine through.
  - **Use mouse and keyboard at once:** turn it off to only look at somebody's screen first, also when they allow control.
  - **Folder to start in** on this computer when you open somebody's files.
- *Server* and *Controllers* moved from the app's menu into the settings. The assistant's models and the updates are there too.

## 0.6.3

- **A new look.** Spawn Control and the Spawn window on the other computer are panes of glass over soft light, in light and dark, with a clearer typeface. Green is only for what is connected. The dashboard in a browser has the same typeface in neutral colours. In the Spawn window everybody with access now has a pane of their own, and nothing works differently there.
- The bar on a screen that somebody sees is a stronger green, so that it is noticed on any desktop.
- **Spawn Control is now an app on Windows,** with everything the dashboard has: connecting, commands, the screen, the assistant, tickets and updates. Setup adds *Spawn Control* to the Start menu. *Spawn Dashboard* leaves it: nothing opens in the browser any more unless you run `spawn dashboard`.
- **Each computer looks like one** in the app: a laptop, a desktop, a server or a virtual machine, with its processor and memory in use, and dark when it is off.
- **Files side by side:** in the app, this computer is on the left and the other one on the right. Drag files or whole folders either way.

## 0.6.2

- **End access on Linux:** `sudo spawn-agent end-access` ends everyone's access to that computer at once and stops the commands they are running. With a number it ends only that person's access. Until now this needed the Spawn window, which is for Windows.

## 0.6.1

- **Allow one person without asking.** For servers and other computers where nobody sits: in the Spawn window there, choose *Allow without asking* beside a name, or tick it when you accept them. They can then see and control the screen at any time, until somebody at that computer chooses *Ask every time again* or ends their access. It needs an administrator of that computer once.
- This replaces *Stop asking* from 0.6.0, which was for everyone. If you had chosen that, those who have access now stay allowed, each by themselves; people who get access later are asked for.
- **Files, by drag and drop.** In the dashboard, open a computer and choose *Files*, then drop files or whole folders on the page, or on the picture of its screen. On the other computer, people drop files on their Spawn window. Nothing is replaced, and every file is checked when it arrives. The [guide](docs/guide/files.md) says more.
- Both computers need this version.

## 0.6.0

- **See and control a Windows computer's screen** from its page in the dashboard: *View screen*. The person there is asked each time and chooses between only looking and control, and a bar with *Stop* stays on their screen. An administrator of a computer can turn the question off for it. The [guide](docs/guide/screen.md) says more. Both computers need this version.

## 0.5.1

- On a new installation, two parts of Spawn starting at the same moment could each make a key, and the server's number shown could be wrong. The first key is now always kept. Existing installations were not affected.

## 0.5.0

- **Assistant:** ask about your computers in the dashboard, or say what should be done. A model answers and runs the commands. Deletes, restarts and other risky commands wait until you choose *Run*.
- Use your own model: Anthropic, DeepSeek, OpenAI, Google Gemini, Mistral or OpenRouter with your API key, or one on the same computer with llama.cpp, Ollama or LM Studio.
- With a provider's model, conversations and what commands print are sent to that provider. The [guide](docs/guide/assistant.md) says what else to know before you use it.

## 0.4.0

- **Updates from inside Spawn.** When there is a new version, the Spawn window shows *Update*, and the dashboard shows it in the menu. From a computer's page you can update the Spawn on that computer too. Each download is checked against Spawn's release key before it runs. This version still has to be installed by hand once, on every computer.
- **A new dashboard:** computers are shown as screens, lit while they are online, with their code, who uses them and whether they ask for help. Find one by name, person or code. The menu is at the side.
- The Spawn window can be made larger and maximised.
- Tickets in a terminal, and for Claude Code: `spawn ticket ls`, `show`, `reply` and `close`.

## 0.3.0

- **Tickets:** people ask for help from the Spawn window on their computer (*Ask for help*), or with `spawn-agent help-me` on Linux. It goes to the server the computer joined, or else to the controller that has access.
- *Tickets* in the dashboard: who is waiting, the conversation with them, who is working on it, and closing it. On a server, every approved controller sees them.
- Update the computers too: a client from before this version has no *Ask for help*. Run the newest client setup there; who has access stays as it is.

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
