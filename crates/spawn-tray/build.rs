//! Gives the Windows program its icon and the name people see in Windows'
//! permission prompt, Task Manager and taskbar settings.

use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=spawn.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let icon = PathBuf::from("spawn.ico");
    let mut resource = winresource::WindowsResource::new();
    resource
        .set("FileDescription", "Spawn")
        .set("ProductName", "Spawn")
        .set("OriginalFilename", "spawn-window.exe");
    if fs::exists(&icon).unwrap_or(false) {
        resource.set_icon("spawn.ico");
    }
    if let Err(err) = resource.compile() {
        // The program works the same without them.
        println!("cargo::warning=no icon in spawn-tray.exe: {err}");
    }
}
