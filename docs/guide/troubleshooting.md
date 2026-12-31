# Troubleshooting

- **A node never shows up:** on the node, check the agent's status (`sudo spawn-agent status` on Linux; on Windows, open `C:\Program Files\Spawn Agent\spawn-agent.exe`) and its log. Both machines need internet access (outbound HTTPS and UDP) to meet through the relay; on the same network, the node can also use UDP 4433 at an address listed in `advertise`. The agent log says whether the connection is `Direct` or `Relayed`.
- **"the control machine refused this setup file":** the file expired (30 days), was used up, or the machine was removed. Make a new one with `spawn node-installer`.
- **The dashboard does not open:** run `spawn dashboard` in a terminal; it says why. If another program uses port 8444, set `dashboard_port` in `control.conf` and restart the **Spawn** service.
- **The dashboard does not know the code:** the setup must have finished on the other computer, which needs internet access. On that computer, *Spawn* in the Start menu (or `spawn-agent code`; *Spawn - My connect code* on computers set up before the window) shows the code again.
- **"Nobody can answer at that computer":** nobody there has the Spawn window or icon open (nobody is signed in, or the icon was closed). They open *Spawn* from the Start menu, then you try again.
- **They pressed *Accept* and Windows asked for a password:** their account is not an administrator. Someone who knows an administrator's password types it there; otherwise nobody at that computer can let you in.
- **You want everyone out of a computer now:** on Windows, open *Spawn* from the Start menu there and choose *End access* beside each name. On Linux, run `sudo spawn-agent end-access`. If it says that Spawn Agent is not running, nobody is connected, but they can be again once it starts.
- **"No server has that number":** the server must be switched on with internet access, and in server mode (`sudo spawn admin server-number` on it shows the number). A server that was just started needs a few seconds.
- **"The server refused this controller":** it was removed there. Someone on the server chooses *Approve again* under *Controllers*; then leave and join again.
- **An update did not work:** the message says whether GitHub could not be reached or the download was not genuine. If it keeps failing, run the newest setup file from the website. The log is in [Settings and files](settings.md).
- **`spawn` says this computer is not set up:** run the control setup again; it rewrites your `client.conf`.

Still stuck? [Open an issue](https://github.com/musondaAlexander/spawn/issues) with what you did, what you saw and the version `spawn status` shows. Leave out keys, codes and setup files.
