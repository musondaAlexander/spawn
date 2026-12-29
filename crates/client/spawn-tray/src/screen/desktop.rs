//! Windows has several desktops: the usual one, and one of its own for
//! administrator prompts and the lock screen. A thread sees and controls
//! only the one it is on, so capture and input follow the one in use.
//! Moving to Windows' own needs the rights of the system.

use windows::Win32::{
    Foundation::HANDLE,
    System::{
        StationsAndDesktops::{
            CloseDesktop, DESKTOP_ACCESS_FLAGS, GetThreadDesktop, GetUserObjectInformationW, HDESK,
            OpenInputDesktop, SetThreadDesktop, UOI_NAME,
        },
        Threading::GetCurrentThreadId,
    },
};

const GENERIC_ALL: u32 = 0x1000_0000;

/// The desktop one thread is on. The thread must not have windows.
#[derive(Default)]
pub(super) struct Desktop {
    on: Option<(HDESK, Vec<u16>)>,
}

fn name(desktop: HDESK) -> Vec<u16> {
    let mut name = [0_u16; 64];
    // SAFETY: `name` is writable for the size given, and outlives the call.
    let known = unsafe {
        GetUserObjectInformationW(
            HANDLE(desktop.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            128,
            None,
        )
    };
    if known.is_err() {
        return Vec::new();
    }
    name.iter().copied().take_while(|c| *c != 0).collect()
}

impl Desktop {
    /// Moves this thread to the desktop in use now. Stays where it is if it
    /// may not go there.
    pub(super) fn follow(&mut self) {
        // SAFETY: the handle is closed below, unless the thread is on that
        // desktop from now on; then `self` keeps it until the next move.
        unsafe {
            let Ok(now) = OpenInputDesktop(
                windows::Win32::System::StationsAndDesktops::DESKTOP_CONTROL_FLAGS(0),
                false,
                DESKTOP_ACCESS_FLAGS(GENERIC_ALL),
            ) else {
                return;
            };
            let there = name(now);
            let here = match &self.on {
                Some((_, name)) => name.clone(),
                None => GetThreadDesktop(GetCurrentThreadId())
                    .map(name)
                    .unwrap_or_default(),
            };
            if here == there || SetThreadDesktop(now).is_err() {
                let _ = CloseDesktop(now);
                return;
            }
            if let Some((old, _)) = self.on.replace((now, there)) {
                let _ = CloseDesktop(old);
            }
        }
    }
}
