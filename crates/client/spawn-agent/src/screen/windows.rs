//! Windows: starts the program that captures the screen, in the session of
//! the person in front of it.
//!
//! The installed agent is a service, and services have no screen. So the
//! program runs in the session at the monitor, **as the system**: only then
//! can it also show administrator prompts and the lock screen, and use the
//! mouse there. It is the installed `spawn-window.exe`, which only
//! administrators can change. It talks to the agent over a pipe with a
//! random name that only the system and administrators can open, and the
//! agent checks that the program at the other end is the one it started.
//!
//! An agent run by hand has a session of its own: there the program simply
//! runs as the same person.
#![allow(
    unsafe_code,
    reason = "starting a program in another session has no safe API"
)]

use std::{
    fmt::Write as _,
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
    sync::Arc,
    time::Duration,
};

use tokio::{
    net::windows::named_pipe::NamedPipeServer,
    time::{sleep, timeout},
};
use windows_sys::Win32::{
    Foundation::HANDLE,
    Security::{
        DuplicateTokenEx, SecurityImpersonation, SetTokenInformation, TOKEN_ADJUST_DEFAULT,
        TOKEN_ADJUST_SESSIONID, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_QUERY, TokenPrimary,
        TokenSessionId,
    },
    System::{
        Pipes::GetNamedPipeClientProcessId,
        Threading::{
            CREATE_NO_WINDOW, CreateProcessAsUserW, GetCurrentProcess, OpenProcessToken,
            PROCESS_INFORMATION, STARTUPINFOW, TerminateProcess,
        },
    },
};

use crate::ipc;

/// Only the system, administrators and the agent's own account.
const ACCESS: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;OW)";
/// Time the program has to connect.
const STARTING: Duration = Duration::from_secs(10);
/// Time it has to end by itself.
const ENDING: Duration = Duration::from_secs(2);

/// The running program: ended with this.
pub(super) struct Running {
    process: Arc<OwnedHandle>,
    id: u32,
}

impl Drop for Running {
    fn drop(&mut self) {
        // It ends by itself when its pipe closes, and lets go of the keys
        // first; this makes sure of it.
        let process = Arc::clone(&self.process);
        tokio::spawn(async move {
            sleep(ENDING).await;
            // SAFETY: `process` is an open process handle, held until after
            // the call. If the program has ended, nothing happens.
            unsafe {
                TerminateProcess(process.as_raw_handle(), 0);
            }
        });
    }
}

pub(super) fn possible(program: &Path) -> bool {
    program.is_file() && ipc::screen_session().is_some()
}

/// Starts it and waits until it has connected.
pub(super) async fn start(program: &Path) -> io::Result<(Running, NamedPipeServer)> {
    let mut random = [0_u8; 16];
    getrandom::fill(&mut random).map_err(|_| io::Error::other("no random numbers"))?;
    let mut name = String::from(r"\\.\pipe\SpawnScreen-");
    for byte in random {
        let _ = write!(name, "{byte:02x}");
    }
    let pipe = ipc::private_pipe(Path::new(&name), ACCESS)?;
    let running = if ipc::own_session() == Some(0) {
        let session = ipc::screen_session()
            .ok_or_else(|| io::Error::other("nobody can sit at this computer now"))?;
        in_session(program, &name, session)?
    } else {
        let child = std::process::Command::new(program)
            .args(["--screen", &name])
            .spawn()?;
        Running {
            id: child.id(),
            process: Arc::new(child.into()),
        }
    };
    timeout(STARTING, pipe.connect())
        .await
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
    let mut client = 0_u32;
    // SAFETY: `pipe` is an open pipe handle, and `client` outlives the call.
    let known = unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &raw mut client) };
    if known == 0 || client != running.id {
        return Err(io::Error::other("another program answered"));
    }
    Ok((running, pipe))
}

/// Starts `program` as the agent's own account (the system) in `session`.
fn in_session(program: &Path, pipe: &str, session: u32) -> io::Result<Running> {
    let check = |ok: i32| {
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    };
    let mut own: HANDLE = null_mut();
    // SAFETY: `own` receives a new handle, taken over below.
    let own = unsafe {
        check(OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_DUPLICATE | TOKEN_QUERY,
            &raw mut own,
        ))?;
        OwnedHandle::from_raw_handle(own)
    };
    let mut token: HANDLE = null_mut();
    // SAFETY: `own` is an open token; `token` receives a new handle, taken
    // over below.
    let token = unsafe {
        check(DuplicateTokenEx(
            own.as_raw_handle(),
            TOKEN_ASSIGN_PRIMARY
                | TOKEN_DUPLICATE
                | TOKEN_QUERY
                | TOKEN_ADJUST_DEFAULT
                | TOKEN_ADJUST_SESSIONID,
            null(),
            SecurityImpersonation,
            TokenPrimary,
            &raw mut token,
        ))?;
        OwnedHandle::from_raw_handle(token)
    };
    // SAFETY: the information is one `u32`, as `TokenSessionId` requires.
    unsafe {
        check(SetTokenInformation(
            token.as_raw_handle(),
            TokenSessionId,
            (&raw const session).cast(),
            4,
        ))?;
    }
    let wide = |text: &std::ffi::OsStr| -> Vec<u16> { text.encode_wide().chain([0]).collect() };
    let file = wide(program.as_os_str());
    // The pipe's name has no spaces or quotes; the path cannot have quotes.
    let mut line = wide(format!("\"{}\" --screen {pipe}", program.display()).as_ref());
    let mut desktop = wide(r"winsta0\default".as_ref());
    // SAFETY: both are plain data for which all zeros is a valid value.
    let (mut startup, mut started): (STARTUPINFOW, PROCESS_INFORMATION) =
        unsafe { (std::mem::zeroed(), std::mem::zeroed()) };
    startup.cb = u32::try_from(size_of::<STARTUPINFOW>()).unwrap_or(0);
    startup.lpDesktop = desktop.as_mut_ptr();
    // SAFETY: all strings end in NUL and, like the structures, outlive the
    // call; `line` may be written to, as the call requires. No handles are
    // inherited. The two handles returned are owned here from now on.
    unsafe {
        check(CreateProcessAsUserW(
            token.as_raw_handle(),
            file.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NO_WINDOW,
            null(),
            null(),
            &raw const startup,
            &raw mut started,
        ))?;
        drop(OwnedHandle::from_raw_handle(started.hThread));
        Ok(Running {
            process: Arc::new(OwnedHandle::from_raw_handle(started.hProcess)),
            id: started.dwProcessId,
        })
    }
}
