//! GUARD G9: protocol compatibility (SPAWN.md §6, PLAN.md §7).
//!
//! RELEASE-BLOCKING and OWNED BY THE USER (AGENT.md §3.1).
//!
//! `vectors/v1.txt` pins the exact postcard bytes of one example of every
//! protocol-v1 message. Rules:
//! - Existing vector lines must never change or disappear: an agent or
//!   orchestrator one version behind must keep decoding them (N-1 policy).
//! - New variants (append-only) add new lines. Adding lines needs no sign-off;
//!   changing or removing a line does.
//! - To add lines: `SPAWN_BLESS_NEW=1 cargo test -p spawn-proto --test g9_compat`.
//!   This only appends missing names and never rewrites existing lines.

#![allow(
    clippy::unwrap_used,
    reason = "guard test; a panic is the desired failure mode"
)]

use std::{collections::BTreeMap, fmt::Write as _, path::PathBuf};

use spawn_proto::{
    Arch, EnrollToken, FixedBytes, HealthSummary, JobId, MIN_PROTO_VER, NodeId, NodeToServer, Os,
    OutputStream, PROTO_VER, RequestId, ServerToNode, Shell, decode, negotiate,
};

#[derive(Debug, PartialEq)]
enum Msg {
    Up(NodeToServer),
    Down(ServerToNode),
}

/// One fixed example per message variant. Never edit an existing entry.
fn examples() -> Vec<(&'static str, Msg)> {
    let job = || JobId::from("j_5d1e");
    vec![
        (
            "n2s.hello",
            Msg::Up(NodeToServer::Hello {
                node_id: NodeId::from("n_7f3a9c21"),
                proto_ver: 1,
                agent_ver: "0.1.0".into(),
                os: Os::Windows,
                arch: Arch::X86_64,
                hw_fp: FixedBytes([0xA1; 32]),
            }),
        ),
        (
            "n2s.heartbeat",
            Msg::Up(NodeToServer::Heartbeat {
                health: HealthSummary {
                    uptime_s: 86_400,
                    cpu_percent: 12.5,
                    mem_used_bytes: 4_294_967_296,
                    mem_total_bytes: 17_179_869_184,
                },
            }),
        ),
        (
            "n2s.job_output",
            Msg::Up(NodeToServer::JobOutput {
                job_id: job(),
                stream: OutputStream::Stderr,
                bytes: b"Spooler stopped\r\n".to_vec(),
            }),
        ),
        (
            "n2s.job_exit",
            Msg::Up(NodeToServer::JobExit {
                job_id: job(),
                code: -1,
                duration_ms: 84_213,
            }),
        ),
        (
            "n2s.ticket",
            Msg::Up(NodeToServer::Ticket {
                text: "Printer not printing".into(),
                auto_fix: true,
            }),
        ),
        (
            "n2s.consent_reply",
            Msg::Up(NodeToServer::ConsentReply {
                request_id: RequestId::from("r_91c2"),
                allow: false,
            }),
        ),
        (
            "n2s.key_rotate",
            Msg::Up(NodeToServer::KeyRotate {
                new_pub: FixedBytes([0x5E; 32]),
                sig_by_old: FixedBytes([0x51; 64]),
            }),
        ),
        (
            "s2n.welcome",
            Msg::Down(ServerToNode::Welcome {
                display_name: "JAMES LAWLESS FRONT DESK LAPTOP".into(),
                policy_digest: FixedBytes([0xD1; 32]),
            }),
        ),
        (
            "s2n.exec",
            Msg::Down(ServerToNode::Exec {
                job_id: job(),
                cmd: "Get-Printer | ft Name,PrinterStatus".into(),
                shell: Shell::Pwsh,
                cwd: Some("C:\\".into()),
                env: vec![("LANG".into(), "C".into())],
                timeout_s: 300,
            }),
        ),
        (
            "s2n.pty_open",
            Msg::Down(ServerToNode::PtyOpen {
                job_id: job(),
                cols: 120,
                rows: 40,
            }),
        ),
        (
            "s2n.file_put",
            Msg::Down(ServerToNode::FilePut {
                job_id: job(),
                dest: "/tmp/app-1.4.0.tar.gz".into(),
                sha256: FixedBytes([0x0F; 32]),
                size: 1_048_576,
            }),
        ),
        (
            "s2n.file_get",
            Msg::Down(ServerToNode::FileGet {
                job_id: job(),
                path: "/var/log/syslog".into(),
            }),
        ),
        ("s2n.health", Msg::Down(ServerToNode::Health { full: true })),
        (
            "s2n.consent_request",
            Msg::Down(ServerToNode::ConsentRequest {
                request_id: RequestId::from("r_91c2"),
                who: "claude".into(),
                reason: "restart print spooler".into(),
            }),
        ),
        (
            "s2n.cancel",
            Msg::Down(ServerToNode::Cancel { job_id: job() }),
        ),
        ("s2n.revoke", Msg::Down(ServerToNode::Revoke)),
        (
            "s2n.update",
            Msg::Down(ServerToNode::Update {
                url: "https://spawn.example/dl/spawn-agent-0.2.0".into(),
                sha256: FixedBytes([0xE2; 32]),
                sig: FixedBytes([0x77; 64]),
            }),
        ),
        // S3 (appended; protocol v1 stays open until the first release).
        (
            "n2s.enroll",
            Msg::Up(NodeToServer::Enroll {
                proto_ver: 1,
                token: EnrollToken::new(format!("se_{}", "0123456789abcdef".repeat(4))),
                agent_ver: "0.1.0".into(),
                os: Os::Linux,
                arch: Arch::Aarch64,
                hw_fp: FixedBytes([0xB2; 32]),
                hostname: "build-01".into(),
            }),
        ),
        (
            "s2n.enrolled",
            Msg::Down(ServerToNode::Enrolled {
                node_id: NodeId::from("n_7f3a9c21"),
                display_name: "build-01".into(),
                pending: true,
            }),
        ),
    ]
}

fn encode_body(msg: &Msg) -> Vec<u8> {
    match msg {
        Msg::Up(m) => postcard::to_stdvec(m).unwrap(),
        Msg::Down(m) => postcard::to_stdvec(m).unwrap(),
    }
}

fn decode_like(example: &Msg, body: &[u8]) -> Msg {
    match example {
        Msg::Up(_) => Msg::Up(decode(body).unwrap()),
        Msg::Down(_) => Msg::Down(decode(body).unwrap()),
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

fn vectors_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/vectors/v1.txt")
}

fn load_vectors() -> BTreeMap<String, String> {
    std::fs::read_to_string(vectors_path())
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.starts_with('#'))
        .map(|line| {
            let (name, hex) = line.split_once(' ').unwrap();
            (name.to_owned(), hex.trim().to_owned())
        })
        .collect()
}

#[test]
fn every_v1_vector_still_decodes_to_its_example() {
    let vectors = load_vectors();
    let examples: BTreeMap<_, _> = examples().into_iter().collect();
    for (name, hex) in &vectors {
        let example = examples
            .get(name.as_str())
            .unwrap_or_else(|| panic!("GUARD G9: vector {name} has no example (removed?)"));
        assert_eq!(
            &decode_like(example, &unhex(hex)),
            example,
            "GUARD G9: {name} no longer decodes to the same message"
        );
    }
}

#[test]
fn encoding_matches_pinned_bytes() {
    let mut vectors = load_vectors();
    let bless_new = std::env::var_os("SPAWN_BLESS_NEW").is_some();
    let mut appended = String::new();

    for (name, example) in examples() {
        let encoded = hex(&encode_body(&example));
        match vectors.get(name) {
            Some(pinned) => assert_eq!(
                &encoded, pinned,
                "GUARD G9: the wire layout of {name} changed (append a new variant instead)"
            ),
            None if bless_new => {
                let _ = writeln!(appended, "{name} {encoded}");
                vectors.insert(name.to_owned(), encoded);
            }
            None => panic!("GUARD G9: {name} has no pinned vector (run with SPAWN_BLESS_NEW=1)"),
        }
    }

    if !appended.is_empty() {
        let path = vectors_path();
        let mut text = std::fs::read_to_string(&path).unwrap_or_else(|_| {
            "# GUARD G9 golden vectors for protocol v1: `name hex(postcard body)`.\n\
             # Append-only. Changing or removing a line needs the user's sign-off.\n"
                .to_owned()
        });
        text.push_str(&appended);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

/// Pins the wire index of every value of every enum used inside messages
/// (the message vectors above only exercise one value of each).
#[test]
fn every_enum_value_keeps_its_wire_index() {
    fn index<T: serde::Serialize>(value: &T) -> Vec<u8> {
        postcard::to_stdvec(value).unwrap()
    }
    let os = [Os::Windows, Os::Linux, Os::Macos, Os::Other];
    let arch = [Arch::X86_64, Arch::Aarch64, Arch::Arm, Arch::Other];
    let shell = [
        Shell::Default,
        Shell::Sh,
        Shell::Bash,
        Shell::Pwsh,
        Shell::Cmd,
    ];
    let stream = [OutputStream::Stdout, OutputStream::Stderr];

    for (i, v) in os.iter().enumerate() {
        assert_eq!(index(v), [u8::try_from(i).unwrap()], "GUARD G9: Os::{v:?}");
    }
    for (i, v) in arch.iter().enumerate() {
        assert_eq!(
            index(v),
            [u8::try_from(i).unwrap()],
            "GUARD G9: Arch::{v:?}"
        );
    }
    for (i, v) in shell.iter().enumerate() {
        assert_eq!(
            index(v),
            [u8::try_from(i).unwrap()],
            "GUARD G9: Shell::{v:?}"
        );
    }
    for (i, v) in stream.iter().enumerate() {
        assert_eq!(
            index(v),
            [u8::try_from(i).unwrap()],
            "GUARD G9: OutputStream::{v:?}"
        );
    }
}

// The supported window is never wider than N-1 (checked at compile time).
const _: () = assert!(
    matches!(PROTO_VER.checked_sub(MIN_PROTO_VER), Some(0 | 1)),
    "GUARD G9: protocol window wider than N-1"
);
const _: () = assert!(MIN_PROTO_VER != 0, "GUARD G9: version 0 never existed");

#[test]
fn negotiation_accepts_exactly_n_and_n_minus_1() {
    assert_eq!(negotiate(PROTO_VER), Ok(PROTO_VER));
    assert_eq!(negotiate(MIN_PROTO_VER), Ok(MIN_PROTO_VER));
    assert!(negotiate(PROTO_VER + 1).is_err());
    assert!(negotiate(MIN_PROTO_VER - 1).is_err());
    assert!(negotiate(0).is_err(), "version 0 never existed");
}
