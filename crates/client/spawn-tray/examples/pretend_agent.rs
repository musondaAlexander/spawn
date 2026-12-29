//! Shows the Spawn window in one of its states without an agent, to work on
//! how it looks:
//!
//! ```text
//! cargo run -p spawn-tray --example pretend_agent -- asked
//! cargo run -p spawn-tray -- --channel spawn-pretend
//! ```

#[cfg(windows)]
fn state(name: &str) -> spawn_proto::ipc::DeskState {
    use spawn_proto::{
        PublicKeyBytes, RequestId,
        ipc::{AskState, ControlState, DeskState, LinkState, ScreenAsk},
    };
    let control = |id: u8, who: &str, machine: &str, link, running| ControlState {
        key: PublicKeyBytes::from([id; 32]),
        who: who.into(),
        machine: machine.into(),
        home: who.is_empty(),
        server: false,
        link,
        running,
        always: false,
    };
    let mut state = DeskState {
        code: "813 542 116".into(),
        online: true,
        by_code: true,
        version: env!("CARGO_PKG_VERSION").into(),
        may_accept: true,
        windows: u32::from(name != "unseen"),
        ..DeskState::default()
    };
    let ask = AskState {
        request_id: RequestId("a_1".into()),
        control: PublicKeyBytes::from([4; 32]),
        who: "alex".into(),
        machine: "ALEX-PC".into(),
        number: "204 118 733".into(),
        seconds_left: 118,
    };
    match name {
        "offline" => state.online = false,
        "home" => state.controls = vec![control(1, "", "", LinkState::Waiting, 0)],
        "connected" | "confirm" => {
            state.controls = vec![
                control(1, "", "", LinkState::Connected, 0),
                control(2, "alex", "ALEX-PC", LinkState::Connected, 1),
                control(3, "jordan", "FRONT-DESK", LinkState::Off, 0),
            ];
        }
        "helped" => state.controls = vec![control(2, "alex", "ALEX-PC", LinkState::Connected, 1)],
        "help" | "answered" => {
            state.controls = vec![control(2, "OFFICE-SERVER", "", LinkState::Connected, 0)];
            state.help.to = Some(spawn_proto::ipc::Helper {
                name: "OFFICE-SERVER".into(),
                connected: true,
            });
            if name == "answered" {
                let message = |from: Option<&str>, text: &str| spawn_proto::TicketMessage {
                    from: from.map(str::to_owned),
                    text: text.into(),
                    at: 0,
                };
                state.help.tickets = vec![spawn_proto::Ticket {
                    number: 12,
                    status: spawn_proto::TicketStatus::InProgress,
                    taken_by: Some("jordan".into()),
                    messages: vec![
                        message(
                            None,
                            "Nothing prints since this morning. The printer is on.",
                        ),
                        message(
                            Some("jordan"),
                            "Thanks, I can see that the print service has stopped. I am starting it again now.",
                        ),
                        message(None, "It works again, thank you!"),
                    ],
                }];
            }
        }
        "always" => {
            state.controls = vec![
                control(2, "alex", "ALEX-PC", LinkState::Connected, 0),
                control(3, "jordan", "FRONT-DESK", LinkState::Connecting, 0),
            ];
            state.controls[0].always = true;
        }
        "update" => {
            state.controls = vec![control(2, "alex", "ALEX-PC", LinkState::Connected, 0)];
            state.update.version = Some("0.5.0".into());
        }
        "removed" => state.controls = vec![control(1, "", "", LinkState::Removed, 0)],
        "asked" | "unseen" => state.ask = Some(ask),
        "asked-screen" => {
            state.controls = vec![control(2, "alex", "ALEX-PC", LinkState::Connected, 0)];
            state.screen_ask = Some(ScreenAsk {
                request_id: RequestId("s_1".into()),
                control: PublicKeyBytes::from([2; 32]),
                who: "alex".into(),
                seconds_left: 58,
            });
        }
        "asked-user" => {
            state.may_accept = false;
            state.ask = Some(ask);
        }
        _ => {}
    }
    state
}

#[cfg(windows)]
#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    use spawn_core::ipc::Address;
    use spawn_proto::{
        ipc::{AgentToWindow, WindowToAgent},
        read_frame, write_frame,
    };
    use tokio::net::windows::named_pipe::ServerOptions;

    let name = std::env::args().nth(1).unwrap_or_default();
    let address = Address::custom("spawn-pretend");
    loop {
        let mut pipe = ServerOptions::new().create(address.path())?;
        pipe.connect().await?;
        let shown = AgentToWindow::State(state(&name));
        while let Ok(Some(message)) = read_frame::<_, WindowToAgent>(&mut pipe).await {
            println!("{message:?}");
            let answered = !matches!(message, WindowToAgent::Hello { .. });
            let next = if answered && name.starts_with("asked") {
                AgentToWindow::State(state("connected"))
            } else {
                shown.clone()
            };
            if write_frame(&mut pipe, &next).await.is_err() {
                break;
            }
        }
    }
}

#[cfg(not(windows))]
fn main() {
    println!("The Spawn window is for Windows.");
}
