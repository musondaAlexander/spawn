//! Windows: a named pipe for the people signed in at this computer.
//!
//! The access list lets in the system, administrators and interactive users
//! (at the keyboard or by remote desktop), nobody over the network, and no
//! one but the agent's own account and administrators can create another end
//! of the pipe. Who a caller is comes from their Windows token.
//!
//! Tokio and std offer neither the access list nor the caller's token, so
//! this file calls Windows directly; it is the agent's only unsafe code
//! (DECISIONS.md).
#![allow(
    unsafe_code,
    reason = "named pipe security and caller identity have no safe API"
)]

use std::{
    ffi::c_void,
    fmt::Write as _,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    ptr::null_mut,
};

use spawn_core::ipc::Address;
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use windows_sys::Win32::{
    Foundation::{HANDLE, LocalFree},
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        GetLengthSid, GetTokenInformation, IsWellKnownSid, RevertToSelf, SECURITY_ATTRIBUTES,
        SID_AND_ATTRIBUTES, TOKEN_GROUPS, TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TOKEN_USER,
        TokenGroups, TokenSessionId, TokenUser, WinBuiltinAdministratorsSid,
    },
    System::{
        Pipes::ImpersonateNamedPipeClient,
        RemoteDesktop::{ProcessIdToSessionId, WTSGetActiveConsoleSessionId},
        Threading::{GetCurrentThread, OpenThreadToken},
    },
};

use super::{Caller, MAX_CLIENTS};

/// Full access for the system, administrators and the agent's own account;
/// interactive users may connect, read and write (`0x12018b`, the rights
/// `spawn_core::ipc::connect` asks for), but not create a pipe end.
const ACCESS: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;OW)(A;;0x12018b;;;IU)";
/// Group attributes: in force, or present but only used to refuse things.
/// The second is how Windows marks an administrator who has not confirmed
/// the elevation prompt.
const GROUP_ENABLED: u32 = 0x4;
const GROUP_DENY_ONLY: u32 = 0x10;

pub(super) type ServerStream = NamedPipeServer;

pub(super) struct Listener {
    path: PathBuf,
    /// The end the next caller gets. There is always one, so the name can
    /// never be taken over.
    waiting: NamedPipeServer,
}

impl Listener {
    pub(super) fn open(address: &Address) -> io::Result<Self> {
        let path = address.path().to_owned();
        let waiting = pipe_end(&path, ACCESS, true, MAX_CLIENTS + 4)?;
        Ok(Self { path, waiting })
    }

    pub(super) async fn next(&mut self) -> io::Result<ServerStream> {
        loop {
            let connected = self.waiting.connect().await;
            let next = pipe_end(&self.path, ACCESS, false, MAX_CLIENTS + 4)?;
            let stream = std::mem::replace(&mut self.waiting, next);
            // An error here is a caller that has already gone.
            if connected.is_ok() {
                return Ok(stream);
            }
        }
    }
}

/// A pipe for one program, open to whoever `access` (SDDL) names.
pub(crate) fn private_pipe(path: &Path, access: &str) -> io::Result<NamedPipeServer> {
    pipe_end(path, access, true, 1)
}

/// The session at the monitor; `None` while Windows switches between two.
pub(super) fn screen_session() -> Option<u32> {
    // SAFETY: takes nothing and only returns a number.
    let session = unsafe { WTSGetActiveConsoleSessionId() };
    (session != u32::MAX).then_some(session)
}

/// The session this program runs in; 0 is the one of services.
pub(crate) fn own_session() -> Option<u32> {
    let mut session = 0_u32;
    // SAFETY: `session` outlives the call.
    let known = unsafe { ProcessIdToSessionId(std::process::id(), &raw mut session) };
    (known != 0).then_some(session)
}

fn pipe_end(
    path: &Path,
    access: &str,
    first: bool,
    instances: usize,
) -> io::Result<NamedPipeServer> {
    let sddl: Vec<u16> = access.encode_utf16().chain([0]).collect();
    let mut descriptor: *mut c_void = null_mut();
    // SAFETY: `sddl` is a NUL-terminated string that outlives the call, and
    // `descriptor` receives an allocation freed below.
    let converted = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &raw mut descriptor,
            null_mut(),
        )
    };
    if converted == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
        lpSecurityDescriptor: descriptor,
        bInheritHandle: 0,
    };
    // SAFETY: `attributes` is initialised, points to the valid descriptor
    // from above, and both live until the call returns.
    let created = unsafe {
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .max_instances(instances)
            .create_with_security_attributes_raw(path, (&raw mut attributes).cast())
    };
    // SAFETY: `descriptor` was allocated by the conversion above, is not
    // used after this, and is freed once.
    unsafe {
        LocalFree(descriptor);
    }
    created
}

/// Reads who is at the other end from their Windows token. The caller must
/// have sent something already.
pub(super) fn identify(stream: &ServerStream) -> io::Result<Caller> {
    let token = client_token(stream)?;
    let session = token_information(&token, TokenSessionId)?;
    // A 32-bit number, first in the buffer (Windows is little-endian).
    let session = session.first().copied().unwrap_or(0) & u64::from(u32::MAX);
    let user = token_information(&token, TokenUser)?;
    let groups = token_information(&token, TokenGroups)?;
    // SAFETY: Windows filled `user` with a `TOKEN_USER` whose SID points
    // into the same buffer, which is aligned and lives until the end of the
    // function; `GetLengthSid` gives the size of that valid SID.
    let sid = unsafe {
        let user = &*user.as_ptr().cast::<TOKEN_USER>();
        let length = GetLengthSid(user.User.Sid) as usize;
        std::slice::from_raw_parts(user.User.Sid.cast::<u8>(), length)
    };
    let mut who = format!("{session}:");
    for byte in sid {
        let _ = write!(who, "{byte:02x}");
    }
    // SAFETY: Windows filled `groups` with a `TOKEN_GROUPS`: a count and
    // that many entries, whose SIDs point into the same buffer. The slice is
    // made from the buffer's own pointer, so it covers all entries.
    let may_accept = unsafe {
        let header = groups.as_ptr().cast::<TOKEN_GROUPS>();
        let count = (*header).GroupCount as usize;
        let first = (&raw const (*header).Groups).cast::<SID_AND_ATTRIBUTES>();
        std::slice::from_raw_parts(first, count)
            .iter()
            .any(|group| {
                group.Attributes & (GROUP_ENABLED | GROUP_DENY_ONLY) != 0
                    && IsWellKnownSid(group.Sid, WinBuiltinAdministratorsSid) != 0
            })
    };
    Ok(Caller {
        may_accept,
        who,
        session: u32::try_from(session).unwrap_or(0),
    })
}

/// The caller's token, taken by briefly acting as them. There is no `await`
/// in here, so nothing else runs on this thread meanwhile.
fn client_token(stream: &ServerStream) -> io::Result<OwnedHandle> {
    let pipe: HANDLE = stream.as_raw_handle();
    let mut token: HANDLE = null_mut();
    // SAFETY: `pipe` is an open pipe handle owned by `stream`; `token`
    // receives a new handle. The thread goes back to its own identity before
    // anything else happens; if it cannot, the process ends rather than run
    // on as someone else (as Microsoft advises).
    let (opened, error) = unsafe {
        if ImpersonateNamedPipeClient(pipe) == 0 {
            return Err(io::Error::last_os_error());
        }
        let opened = OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &raw mut token);
        let error = io::Error::last_os_error();
        if RevertToSelf() == 0 {
            std::process::abort();
        }
        (opened, error)
    };
    if opened == 0 {
        return Err(error);
    }
    // SAFETY: the call above succeeded, so `token` is an open handle that
    // nothing else owns.
    Ok(unsafe { OwnedHandle::from_raw_handle(token) })
}

/// One piece of token information, in a buffer aligned for any of its types.
fn token_information(token: &OwnedHandle, class: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<u64>> {
    let handle: HANDLE = token.as_raw_handle();
    let mut size = 0_u32;
    // SAFETY: asks only for the size; no buffer is written.
    unsafe {
        GetTokenInformation(handle, class, null_mut(), 0, &raw mut size);
    }
    let mut buffer = vec![0_u64; (size as usize).div_ceil(8).max(1)];
    let room = u32::try_from(buffer.len() * 8).unwrap_or(size);
    // SAFETY: `buffer` has `room` writable bytes and outlives the call.
    let read = unsafe {
        GetTokenInformation(
            handle,
            class,
            buffer.as_mut_ptr().cast(),
            room,
            &raw mut size,
        )
    };
    if read == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(buffer)
}
