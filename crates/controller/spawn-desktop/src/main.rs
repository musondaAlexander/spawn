//! Spawn Control as a desktop app, drawn with GPUI.
//!
//! Everything it shows and does goes through the dashboard's own address on
//! this computer (`door.rs`), so the person can do here what they can do in
//! the browser, with the same checks and the same records.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![cfg_attr(test, allow(clippy::unwrap_used))]

#[cfg(not(windows))]
compile_error!("the desktop app is for Windows so far; elsewhere, use `spawn dashboard`");

mod activity;
mod art;
mod chat;
mod computer;
mod desk;
mod door;
mod files;
mod folders;
mod home;
mod input;
mod look;
mod options;
mod prefs;
mod screen;
mod settings;
mod tickets;
mod transfers;
mod video;

use desk::{Place, Way, scrolling};
use settings::Section;

fn main() {
    prefs::load();
    desk::run();
}
