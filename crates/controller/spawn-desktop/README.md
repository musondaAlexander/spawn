# Spawn as a desktop app

Everything the dashboard does, as a native window drawn with [GPUI](https://github.com/zed-industries/gpui), the Rust toolkit of the Zed editor. It works with the Spawn Control installed on this computer, version 0.6.3 or newer. **The computers in it are real:** a command runs there with full administrator rights and is recorded with your name.

Setup for Windows installs it beside `spawn.exe`, as *Spawn Control* in the Start menu. It has its own workspace, so its dependencies never reach the rest of Spawn ([DECISIONS.md](../../../DECISIONS.md), 2027-01-01). Build it from its own folder:

```powershell
cd crates/controller/spawn-desktop
cargo run --release
```

- **Computers:** connect by code, run commands, see how they are doing, rename and remove them.
- **Files:** this computer on the left, the other one on the right. Drag files and folders either way, or from Windows' own folders onto the right side.
- **Screen:** live, with mouse and keyboard once the person there allows it (Windows only).
- **Assistant, tickets, activity and setup files,** as in the browser.
- **Settings:** light or dark, how screens and files start, models, the server and updates. A new setting goes on one of these pages; a new page is one more `Section` in `src/settings.rs`. The app's own choices are in `src/prefs.rs`.

To try it with made-up computers, start the demo ([docs/development.md](../../../docs/development.md)) and set `SPAWN_LINK_FILE` to the full path of `target/demo/link`. `SPAWN_LOOK=light` or `dark` shows the other look, `SPAWN_FOLDER` starts the files in another folder, `SPAWN_APP_SETTINGS` names another file for the app's own settings, and `SPAWN_ONLY_LOOK=1` never sends the mouse to a screen, for watching this computer's own.
