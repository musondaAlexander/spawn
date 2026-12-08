//! GUARD G3 (token part, protocol): the enrolment token inside the `Enroll`
//! message never appears in `Debug` output, which is what `tracing` uses
//! for `?message` fields on both the agent and the relay.
//!
//! RELEASE-BLOCKING and OWNED BY THE USER (AGENT.md §3.1). Do not modify this
//! file, or loosen any rule in it, without the user's explicit sign-off.

use spawn_proto::{Arch, EnrollToken, FixedBytes, NodeToServer, Os};

#[test]
fn enroll_tokens_are_redacted_in_debug_output() {
    let secret = format!("se_{}", "c0ffee".repeat(10) + "abcd");
    let token = EnrollToken::new(secret.clone());
    let message = NodeToServer::Enroll {
        proto_ver: 1,
        token: token.clone(),
        agent_ver: "0.1.0".into(),
        os: Os::Linux,
        arch: Arch::X86_64,
        hw_fp: FixedBytes([0xA1; 32]),
        hostname: "build-01".into(),
    };
    for debug in [
        format!("{token:?}"),
        format!("{token:#?}"),
        format!("{message:?}"),
        format!("{message:#?}"),
    ] {
        assert!(!debug.contains(&secret), "GUARD G3: token in {debug}");
        assert!(
            !debug.contains("c0ffee"),
            "GUARD G3: token fragment in {debug}"
        );
    }
    // The value is still there for the code that must send it.
    assert_eq!(token.expose(), secret);
}
