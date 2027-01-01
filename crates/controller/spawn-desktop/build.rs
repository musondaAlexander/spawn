//! Gives the program its icon and the name people see in Task Manager and on
//! the taskbar.

use std::env;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=spawn.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut resource = winresource::WindowsResource::new();
    resource
        .set("FileDescription", "Spawn Control")
        .set("ProductName", "Spawn Control")
        .set("OriginalFilename", "spawn-desktop.exe")
        .set_icon("spawn.ico");
    if let Err(err) = resource.compile() {
        // The program works the same without them.
        println!("cargo::warning=no icon in spawn-desktop.exe: {err}");
    }
}
