//! Job streams over real QUIC on loopback, against a hand-written node:
//! output and exit, cancel, offline nodes and broken streams.

#![allow(
    clippy::unwrap_used,
    reason = "tests; a panic is the desired failure mode"
)]

use std::{
    net::SocketAddr,
    sync::Arc,
    time::{Duration, Instant},
};

use spawn_core::{
    identity::NodeIdentity,
    net::{self, NetConfig, Relays},
};
use spawn_orch_relay::{
    Admission, Denied, EnrollDenied, EnrollInfo, EnrolledNode, ExecRequest, HelloInfo, JobError,
    JobEvent, NodeDirectory, NodeId, OutputStream, PublicKeyBytes, Relay, RelayConfig, Sessions,
    Shell,
};
use spawn_proto::{
    Arch, Digest, NodeToServer, Os, PROTO_VER, ServerToNode, read_frame, write_frame,
};

const NODE: &str = "n_0000beef";

struct OneNode;

impl NodeDirectory for OneNode {
    async fn admit(&self, _key: PublicKeyBytes, _hello: HelloInfo) -> Result<Admission, Denied> {
        Ok(Admission {
            node_id: NodeId::from(NODE),
            display_name: "TEST NODE".into(),
        })
    }

    async fn enroll(
        &self,
        _key: PublicKeyBytes,
        _request: EnrollInfo,
    ) -> Result<EnrolledNode, EnrollDenied> {
        Err(EnrollDenied::Refused)
    }
}

struct Node {
    connection: net::Connection,
    // Keeps the control stream and the endpoint open for the whole test.
    _control: (net::SendStream, net::RecvStream),
    _endpoint: net::Endpoint,
}

async fn setup() -> (Arc<Sessions>, Node) {
    let identity = NodeIdentity::generate().unwrap();
    let relay = Relay::bind(
        &identity,
        RelayConfig::new(SocketAddr::from(([127, 0, 0, 1], 0))),
        Arc::new(OneNode),
    )
    .await
    .unwrap();
    let addr = relay.local_addr().unwrap();
    let sessions = relay.sessions();
    tokio::spawn(relay.run(std::future::pending::<()>()));

    let client = NodeIdentity::generate().unwrap();
    let endpoint = net::endpoint(
        &client,
        &NetConfig {
            relays: Relays::Disabled,
            ..NetConfig::default()
        },
    )
    .await
    .unwrap();
    let target = net::control_addr(&identity.public_key(), None, &[addr]).unwrap();
    let connection = endpoint.connect(target, net::ALPN).await.unwrap();
    let (mut send, mut recv) = connection.open_bi().await.unwrap();
    let hello = NodeToServer::Hello {
        node_id: NodeId::from(NODE),
        proto_ver: PROTO_VER,
        agent_ver: "0.1.0".into(),
        os: Os::current(),
        arch: Arch::current(),
        hw_fp: Digest::from([0; 32]),
    };
    write_frame(&mut send, &hello).await.unwrap();
    let welcome = read_frame::<_, ServerToNode>(&mut recv).await.unwrap();
    assert!(matches!(welcome, Some(ServerToNode::Welcome { .. })));
    let deadline = Instant::now() + Duration::from_secs(5);
    while sessions.get_by_node(&NodeId::from(NODE)).is_none() {
        assert!(Instant::now() < deadline, "session never registered");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    (
        sessions,
        Node {
            connection,
            _control: (send, recv),
            _endpoint: endpoint,
        },
    )
}

fn request(job: &str) -> ExecRequest {
    ExecRequest {
        job_id: job.into(),
        command: "echo hello".into(),
        shell: Shell::Default,
        cwd: Some("/tmp".into()),
        env: vec![("A".into(), "1".into())],
        timeout_s: 30,
    }
}

async fn collect(handle: &mut spawn_orch_relay::JobHandle) -> Vec<Result<JobEvent, JobError>> {
    let mut events = Vec::new();
    while let Some(event) = tokio::time::timeout(Duration::from_secs(10), handle.next())
        .await
        .expect("job event timed out")
    {
        events.push(event);
    }
    events
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_streams_its_output_then_its_exit() {
    let (sessions, node) = setup().await;
    let worker = tokio::spawn(async move {
        let (mut send, mut recv) = node.connection.accept_bi().await.unwrap();
        let Some(ServerToNode::Exec {
            job_id,
            cmd,
            shell,
            cwd,
            env,
            timeout_s,
        }) = read_frame::<_, ServerToNode>(&mut recv).await.unwrap()
        else {
            panic!("expected Exec");
        };
        assert_eq!(job_id.0, "j_1");
        assert_eq!(cmd, "echo hello");
        assert_eq!(shell, Shell::Default);
        assert_eq!(cwd.as_deref(), Some("/tmp"));
        assert_eq!(env, vec![("A".to_owned(), "1".to_owned())]);
        assert_eq!(timeout_s, 30);
        for (stream, bytes) in [
            (OutputStream::Stdout, &b"hello\n"[..]),
            (OutputStream::Stderr, &b"careful\n"[..]),
        ] {
            let output = NodeToServer::JobOutput {
                job_id: job_id.clone(),
                stream,
                bytes: bytes.to_vec(),
            };
            write_frame(&mut send, &output).await.unwrap();
        }
        let exit = NodeToServer::JobExit {
            job_id,
            code: 7,
            duration_ms: 12,
        };
        write_frame(&mut send, &exit).await.unwrap();
        let _ = send.finish();
        node
    });

    let mut handle = sessions
        .start_exec(&NodeId::from(NODE), request("j_1"))
        .await
        .unwrap();
    let events = collect(&mut handle).await;
    assert_eq!(
        events,
        vec![
            Ok(JobEvent::Output {
                stream: OutputStream::Stdout,
                bytes: b"hello\n".to_vec()
            }),
            Ok(JobEvent::Output {
                stream: OutputStream::Stderr,
                bytes: b"careful\n".to_vec()
            }),
            Ok(JobEvent::Exit {
                code: 7,
                duration_ms: 12
            }),
        ]
    );
    drop(worker.await.unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_reaches_the_node() {
    let (sessions, node) = setup().await;
    let worker = tokio::spawn(async move {
        let (mut send, mut recv) = node.connection.accept_bi().await.unwrap();
        let exec = read_frame::<_, ServerToNode>(&mut recv).await.unwrap();
        assert!(matches!(exec, Some(ServerToNode::Exec { .. })));
        let cancel = read_frame::<_, ServerToNode>(&mut recv).await.unwrap();
        let Some(ServerToNode::Cancel { job_id }) = cancel else {
            panic!("expected Cancel, got {cancel:?}");
        };
        let exit = NodeToServer::JobExit {
            job_id,
            code: -1,
            duration_ms: 5,
        };
        write_frame(&mut send, &exit).await.unwrap();
        node
    });
    let mut handle = sessions
        .start_exec(&NodeId::from(NODE), request("j_2"))
        .await
        .unwrap();
    handle.cancel().await;
    handle.cancel().await;
    assert_eq!(
        collect(&mut handle).await,
        vec![Ok(JobEvent::Exit {
            code: -1,
            duration_ms: 5
        })]
    );
    drop(worker.await.unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn offline_nodes_and_broken_streams_are_errors() {
    let (sessions, node) = setup().await;
    assert!(matches!(
        sessions
            .start_exec(&NodeId::from("n_missing"), request("j_3"))
            .await,
        Err(JobError::Offline)
    ));

    let worker = tokio::spawn(async move {
        let (mut send, mut recv) = node.connection.accept_bi().await.unwrap();
        let _ = read_frame::<_, ServerToNode>(&mut recv).await.unwrap();
        // Ends the stream without an exit message.
        send.finish().unwrap();
        node
    });
    let mut handle = sessions
        .start_exec(&NodeId::from(NODE), request("j_4"))
        .await
        .unwrap();
    let events = collect(&mut handle).await;
    assert!(
        matches!(events.as_slice(), [Err(JobError::Transport(_))]),
        "{events:?}"
    );
    drop(worker.await.unwrap());
}
