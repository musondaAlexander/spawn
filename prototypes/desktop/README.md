# Spawn as a desktop app: a trial

A window drawn with [GPUI](https://github.com/zed-industries/gpui), the Rust toolkit of the Zed editor, to see what Spawn would feel like as a real app. Everything in it is made up: it connects to nothing and reads no keys. It is not part of the product and has its own workspace, so its dependencies never reach Spawn's lock file or setup files.

GPUI 0.3 needs a newer Rust than Spawn is pinned to (tried with 1.100):

```powershell
rustup toolchain install 1.100.0 --profile minimal
cd prototypes/desktop
cargo +1.100.0 run
```

Typing works in the code field, the filter and the computers react, and it follows Windows' light or dark mode. Tickets, Assistant, Activity, Files and View screen are drawn but do nothing.
