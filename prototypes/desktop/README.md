# Spawn as a desktop app

An early version, drawn with [GPUI](https://github.com/zed-industries/gpui), the Rust toolkit of the Zed editor. It shows the computers of the Spawn Control installed on this computer and runs commands on them. **They are real:** a command runs there with full administrator rights and is recorded with your name.

It is not in the setup files yet and has its own workspace, so its dependencies never reach Spawn's lock file.

```powershell
cd prototypes/desktop
cargo run
```

- **Works:** the computers, their health and history, commands with live output and *Stop*, tickets with their conversation and your answers. Light and dark follow Windows.
- **Opens the dashboard instead:** *Connect* (it copies the code for you to paste), *Files*, *View screen*, *Assistant* and *Activity*.

It does everything through the `spawn` command and never reads a key. To try it with made-up computers, start the demo ([docs/development.md](../../docs/development.md)) and set `APPDATA` to `target/demo/config` and `SPAWN_PROGRAM` to `target/debug/spawn.exe`, both as full paths.
