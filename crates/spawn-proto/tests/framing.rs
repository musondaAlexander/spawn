//! Framing behaviour and property-based round trips for every message.

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use proptest::{collection::vec, option, prelude::*};
use spawn_proto::{
    Arch, FixedBytes, FrameError, HealthSummary, JobId, MAX_FRAME_LEN, NodeId, NodeToServer, Os,
    OutputStream, RequestId, ServerToNode, Shell, decode, encode, read_frame, write_frame,
};

fn bytes32() -> impl Strategy<Value = FixedBytes<32>> {
    any::<[u8; 32]>().prop_map(FixedBytes)
}

fn bytes64() -> impl Strategy<Value = FixedBytes<64>> {
    (any::<[u8; 32]>(), any::<[u8; 32]>()).prop_map(|(a, b)| {
        let mut out = [0_u8; 64];
        out[..32].copy_from_slice(&a);
        out[32..].copy_from_slice(&b);
        FixedBytes(out)
    })
}

fn os() -> impl Strategy<Value = Os> {
    prop_oneof![
        Just(Os::Windows),
        Just(Os::Linux),
        Just(Os::Macos),
        Just(Os::Other)
    ]
}

fn arch() -> impl Strategy<Value = Arch> {
    prop_oneof![
        Just(Arch::X86_64),
        Just(Arch::Aarch64),
        Just(Arch::Arm),
        Just(Arch::Other)
    ]
}

fn shell() -> impl Strategy<Value = Shell> {
    prop_oneof![
        Just(Shell::Default),
        Just(Shell::Sh),
        Just(Shell::Bash),
        Just(Shell::Pwsh),
        Just(Shell::Cmd)
    ]
}

fn job() -> impl Strategy<Value = JobId> {
    any::<String>().prop_map(JobId)
}

fn node_to_server() -> impl Strategy<Value = NodeToServer> {
    prop_oneof![
        (
            any::<String>(),
            any::<u16>(),
            any::<String>(),
            os(),
            arch(),
            bytes32()
        )
            .prop_map(
                |(id, proto_ver, agent_ver, os, arch, hw_fp)| NodeToServer::Hello {
                    node_id: NodeId(id),
                    proto_ver,
                    agent_ver,
                    os,
                    arch,
                    hw_fp,
                }
            ),
        (any::<u64>(), 0.0_f32..=100.0, any::<u64>(), any::<u64>()).prop_map(
            |(uptime_s, cpu_percent, mem_used_bytes, mem_total_bytes)| NodeToServer::Heartbeat {
                health: HealthSummary {
                    uptime_s,
                    cpu_percent,
                    mem_used_bytes,
                    mem_total_bytes,
                },
            }
        ),
        (job(), any::<bool>(), vec(any::<u8>(), 0..512)).prop_map(|(job_id, err, bytes)| {
            NodeToServer::JobOutput {
                job_id,
                stream: if err {
                    OutputStream::Stderr
                } else {
                    OutputStream::Stdout
                },
                bytes,
            }
        }),
        (job(), any::<i32>(), any::<u64>()).prop_map(|(job_id, code, duration_ms)| {
            NodeToServer::JobExit {
                job_id,
                code,
                duration_ms,
            }
        }),
        (any::<String>(), any::<bool>())
            .prop_map(|(text, auto_fix)| NodeToServer::Ticket { text, auto_fix }),
        (any::<String>(), any::<bool>()).prop_map(|(id, allow)| NodeToServer::ConsentReply {
            request_id: RequestId(id),
            allow,
        }),
        (bytes32(), bytes64()).prop_map(|(new_pub, sig_by_old)| NodeToServer::KeyRotate {
            new_pub,
            sig_by_old,
        }),
    ]
}

fn server_to_node() -> impl Strategy<Value = ServerToNode> {
    prop_oneof![
        (any::<String>(), bytes32()).prop_map(|(display_name, policy_digest)| {
            ServerToNode::Welcome {
                display_name,
                policy_digest,
            }
        }),
        (
            job(),
            any::<String>(),
            shell(),
            option::of(any::<String>()),
            vec((any::<String>(), any::<String>()), 0..4),
            any::<u32>()
        )
            .prop_map(
                |(job_id, cmd, shell, cwd, env, timeout_s)| ServerToNode::Exec {
                    job_id,
                    cmd,
                    shell,
                    cwd,
                    env,
                    timeout_s,
                }
            ),
        (job(), any::<u16>(), any::<u16>())
            .prop_map(|(job_id, cols, rows)| ServerToNode::PtyOpen { job_id, cols, rows }),
        (job(), any::<String>(), bytes32(), any::<u64>()).prop_map(
            |(job_id, dest, sha256, size)| ServerToNode::FilePut {
                job_id,
                dest,
                sha256,
                size,
            }
        ),
        (job(), any::<String>()).prop_map(|(job_id, path)| ServerToNode::FileGet { job_id, path }),
        any::<bool>().prop_map(|full| ServerToNode::Health { full }),
        (any::<String>(), any::<String>(), any::<String>()).prop_map(|(id, who, reason)| {
            ServerToNode::ConsentRequest {
                request_id: RequestId(id),
                who,
                reason,
            }
        }),
        job().prop_map(|job_id| ServerToNode::Cancel { job_id }),
        Just(ServerToNode::Revoke),
        (any::<String>(), bytes32(), bytes64())
            .prop_map(|(url, sha256, sig)| ServerToNode::Update { url, sha256, sig }),
    ]
}

proptest! {
    #[test]
    fn node_to_server_round_trips(msg in node_to_server()) {
        let frame = encode(&msg).unwrap();
        prop_assert_eq!(decode::<NodeToServer>(&frame[4..]).unwrap(), msg);
    }

    #[test]
    fn server_to_node_round_trips(msg in server_to_node()) {
        let frame = encode(&msg).unwrap();
        prop_assert_eq!(decode::<ServerToNode>(&frame[4..]).unwrap(), msg);
    }

    /// Hostile input must produce an error, never a panic.
    #[test]
    fn arbitrary_bytes_never_panic(body in vec(any::<u8>(), 0..256)) {
        let _ = decode::<NodeToServer>(&body);
        let _ = decode::<ServerToNode>(&body);
    }
}

#[test]
fn prefix_is_big_endian_body_length() {
    let frame = encode(&ServerToNode::Revoke).unwrap();
    let body_len = u32::from_be_bytes(frame[..4].try_into().unwrap());
    assert_eq!(body_len as usize, frame.len() - 4);
}

#[test]
fn trailing_bytes_are_rejected() {
    let mut frame = encode(&ServerToNode::Revoke).unwrap();
    frame.push(0);
    assert!(matches!(
        decode::<ServerToNode>(&frame[4..]),
        Err(FrameError::TrailingBytes(1))
    ));
}

#[test]
fn oversized_messages_are_refused_on_encode() {
    let msg = NodeToServer::JobOutput {
        job_id: JobId::from("j"),
        stream: OutputStream::Stdout,
        bytes: vec![0; MAX_FRAME_LEN],
    };
    assert!(matches!(encode(&msg), Err(FrameError::TooLarge { .. })));
}

#[tokio::test]
async fn stream_carries_several_frames_then_clean_eof() {
    let (mut client, mut server) = tokio::io::duplex(1024);
    let sent = [ServerToNode::Health { full: true }, ServerToNode::Revoke];
    for msg in &sent {
        write_frame(&mut client, msg).await.unwrap();
    }
    drop(client);
    for msg in &sent {
        let got: ServerToNode = read_frame(&mut server).await.unwrap().unwrap();
        assert_eq!(&got, msg);
    }
    assert!(
        read_frame::<_, ServerToNode>(&mut server)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn oversized_prefix_is_rejected_before_allocating() {
    let (mut client, mut server) = tokio::io::duplex(64);
    tokio::io::AsyncWriteExt::write_all(&mut client, &u32::MAX.to_be_bytes())
        .await
        .unwrap();
    let err = read_frame::<_, ServerToNode>(&mut server)
        .await
        .unwrap_err();
    assert!(matches!(err, FrameError::TooLarge { .. }));
}

#[tokio::test]
async fn eof_mid_frame_is_truncated() {
    let (mut client, mut server) = tokio::io::duplex(64);
    let frame = encode(&ServerToNode::Health { full: false }).unwrap();
    tokio::io::AsyncWriteExt::write_all(&mut client, &frame[..frame.len() - 1])
        .await
        .unwrap();
    drop(client);
    let err = read_frame::<_, ServerToNode>(&mut server)
        .await
        .unwrap_err();
    assert!(matches!(err, FrameError::Truncated));
}
