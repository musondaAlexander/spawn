//! Where this person's own folders and the drives are. Windows knows: they can be on another
//! drive or in a cloud folder.
#![allow(
    unsafe_code,
    reason = "Windows has no safe API for it (DECISIONS.md, 2027-01-01)"
)]

use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};

use windows::{
    Win32::{
        Storage::FileSystem::GetLogicalDrives,
        System::Com::CoTaskMemFree,
        UI::Shell::{
            FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_LocalAppData,
            FOLDERID_Profile, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
        },
    },
    core::GUID,
};

fn known(folder: &GUID) -> Option<PathBuf> {
    // SAFETY: Windows allocates the text and ends it with a zero. It is
    // copied before it is freed, once, by the function meant for it.
    let text = unsafe {
        let text = SHGetKnownFolderPath(folder, KF_FLAG_DEFAULT, None).ok()?;
        let copy = OsString::from_wide(text.as_wide());
        CoTaskMemFree(Some(text.0.cast_const().cast()));
        copy
    };
    (!text.is_empty()).then(|| text.into())
}

pub fn desktop() -> Option<PathBuf> {
    known(&FOLDERID_Desktop)
}

pub fn documents() -> Option<PathBuf> {
    known(&FOLDERID_Documents)
}

pub fn downloads() -> Option<PathBuf> {
    known(&FOLDERID_Downloads)
}

pub fn home() -> Option<PathBuf> {
    known(&FOLDERID_Profile)
}

/// Where programs keep what belongs to this person on this computer only.
pub fn local() -> Option<PathBuf> {
    known(&FOLDERID_LocalAppData)
}

/// Every drive of this computer, as `C:\`.
pub fn drives() -> impl Iterator<Item = String> {
    // SAFETY: takes nothing and gives one bit for each letter.
    let letters = unsafe { GetLogicalDrives() };
    ('A'..='Z')
        .enumerate()
        .filter(move |(at, _)| letters & (1 << at) != 0)
        .map(|(_, letter)| format!("{letter}:\\"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn windows_knows_this_persons_folders() {
        for folder in [super::home(), super::downloads(), super::desktop()] {
            assert!(folder.unwrap().is_absolute());
        }
        let home = super::home().unwrap();
        assert!(super::drives().any(|drive| home.starts_with(drive)));
    }
}
