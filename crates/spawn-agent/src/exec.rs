//! Runs commands the control machine sends (SPAWN.md §4.1 `exec`). Each job
//! arrives on its own QUIC stream: `Exec` first, then possibly `Cancel`;
//! the agent answers with `JobOutput` chunks and one `JobExit`.
//! HUMAN-EYES PATH: this executes commands as the service account.
//!
//! - Output is streamed in chunks of at most [`CHUNK`] bytes, and at most
//!   [`MAX_STREAM_BYTES`] per stream are sent (the rest is discarded with a
//!   note), matching what the control machine keeps.
//! - Timeout, cancel, or a lost connection kill the whole process tree:
//!   the process group on Unix, `taskkill /T` on Windows. No `unsafe`.
//! - Commands are never logged here: they may contain secrets. The control
//!   machine audits them.

use std::{
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};

use spawn_core::net::{RecvStream, SendStream};
use spawn_proto::{
    JobId, NodeToServer, OutputStream, ServerToNode, Shell, read_frame, write_frame,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::{Child, Command},
    sync::{Semaphore, mpsc, watch},
    time::timeout,
};

/// Largest output chunk sent in one message.
pub const CHUNK: usize = 64 * 1024;
/// Most output sent per stream (stdout, stderr) of one job.
pub const MAX_STREAM_BYTES: u64 = 10 * 1024 * 1024;
/// Jobs that may run at once on this node; more wait their turn.
pub const MAX_CONCURRENT_JOBS: usize = 8;
/// Time allowed for the control machine to send `Exec` on a new stream.
const EXEC_TIMEOUT: Duration = Duration::from_secs(10);

/// Limits concurrent jobs and counts the ones running.
#[derive(Clone)]
pub struct JobSlots {
    permits: Arc<Semaphore>,
    running: Arc<watch::Sender<u32>>,
}

impl Default for JobSlots {
    fn default() -> Self {
        Self {
            permits: Arc::new(Semaphore::new(MAX_CONCURRENT_JOBS)),
            running: Arc::new(watch::Sender::new(0)),
        }
    }
}

impl JobSlots {
    /// How many jobs are running, for the person at the computer.
    #[must_use]
    pub fn running(&self) -> watch::Receiver<u32> {
        self.running.subscribe()
    }
}

/// Counts a job while it runs, however it ends.
struct Counted(Arc<watch::Sender<u32>>);

impl Counted {
    fn new(running: &Arc<watch::Sender<u32>>) -> Self {
        running.send_modify(|count| *count += 1);
        Self(Arc::clone(running))
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.send_modify(|count| *count = count.saturating_sub(1));
    }
}

/// Carries a cmd line from the first cmd to the second; see [`shell_command`].
#[cfg(windows)]
const CMD_LINE: &str = "SPAWN_CMD_LINE";

/// The program and arguments that run `command` with `shell`.
fn shell_command(shell: Shell, command: &str) -> Command {
    match shell {
        #[cfg(windows)]
        Shell::Default | Shell::Pwsh => {
            // UTF-8 output whatever the console code page.
            let script = format!(
                "$ProgressPreference = 'SilentlyContinue'\n\
                 $OutputEncoding = [Console]::OutputEncoding = [Text.Encoding]::UTF8\n{command}"
            );
            let program = if matches!(shell, Shell::Pwsh) && which("pwsh.exe") {
                std::path::PathBuf::from("pwsh.exe")
            } else {
                spawn_core::install::powershell()
            };
            let mut cmd = Command::new(program);
            cmd.args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
            ])
            // One argument, so its quoting is undone exactly. Not
            // `-EncodedCommand`: that writes errors as XML (CLIXML), on some
            // Windows builds even with `-OutputFormat Text`.
            .arg("-Command")
            .arg(script);
            cmd
        }
        #[cfg(windows)]
        Shell::Cmd => {
            let comspec = std::env::var_os("ComSpec")
                .unwrap_or_else(|| r"C:\Windows\System32\cmd.exe".into());
            let mut cmd = Command::new(&comspec);
            // cmd.exe writes in the code page its console had when it
            // started, which garbles other languages, and `chcp` does not
            // change that for the cmd that runs it. So a first cmd switches
            // the console to UTF-8 and starts the one that runs the line.
            // The line reaches that one untouched, as one cmd parses it:
            // through a variable expanded late (`!…!`), whose value cmd
            // does not parse again. The exit code stays the command's.
            cmd.env(CMD_LINE, format!("\"{command}\""));
            cmd.raw_arg(format!(
                "/d /v:on /s /c \"chcp 65001 >nul & \"{}\" /d /s /c !{CMD_LINE}!\"",
                std::path::Path::new(&comspec).display()
            ));
            cmd
        }
        #[cfg(not(windows))]
        Shell::Default | Shell::Sh => shell_c("sh", command),
        #[cfg(not(windows))]
        Shell::Pwsh => {
            let mut cmd = Command::new("pwsh");
            cmd.args(["-NoProfile", "-NonInteractive", "-Command", command]);
            cmd
        }
        #[cfg(not(windows))]
        Shell::Cmd => shell_c("cmd", command),
        #[cfg(windows)]
        Shell::Sh => shell_c("sh", command),
        Shell::Bash => shell_c("bash", command),
    }
}

fn shell_c(program: &str, command: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.arg("-c").arg(command);
    cmd
}

#[cfg(windows)]
fn which(program: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(program).is_file()))
}

/// Kills the process and everything it started.
fn kill_tree(child: &mut Child) {
    if let Some(pid) = child.id() {
        #[cfg(windows)]
        let _ = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        #[cfg(unix)]
        let _ = std::process::Command::new("kill")
            .args(["-KILL", "--", &format!("-{pid}")])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.start_kill();
}

/// Copies one pipe into output messages, up to [`MAX_STREAM_BYTES`].
async fn pump(
    job_id: JobId,
    stream: OutputStream,
    mut pipe: impl AsyncRead + Unpin,
    out: mpsc::Sender<NodeToServer>,
) {
    let mut buffer = vec![0_u8; CHUNK];
    let mut sent: u64 = 0;
    let mut noted = false;
    loop {
        let n = match pipe.read(&mut buffer).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        if sent >= MAX_STREAM_BYTES {
            // Keep draining so the command never blocks on a full pipe.
            if !noted {
                noted = true;
                let note = format!(
                    "\n[spawn: output truncated after {} MB]\n",
                    MAX_STREAM_BYTES / 1024 / 1024
                );
                let message = NodeToServer::JobOutput {
                    job_id: job_id.clone(),
                    stream,
                    bytes: note.into_bytes(),
                };
                if out.send(message).await.is_err() {
                    return;
                }
            }
            continue;
        }
        let room = usize::try_from(MAX_STREAM_BYTES - sent).unwrap_or(usize::MAX);
        let take = n.min(room);
        sent += take as u64;
        let message = NodeToServer::JobOutput {
            job_id: job_id.clone(),
            stream,
            bytes: buffer[..take].to_vec(),
        };
        if out.send(message).await.is_err() {
            return;
        }
    }
}

/// How a job ended.
#[derive(Debug)]
enum End {
    Exited(i32),
    TimedOut,
    Cancelled,
    Failed(String),
}

/// Serves one job stream: reads `Exec`, runs it, streams output, reports
/// the exit. Waits for a free slot first.
pub async fn serve_job(mut send: SendStream, mut recv: RecvStream, slots: JobSlots) {
    let first = timeout(EXEC_TIMEOUT, read_frame::<_, ServerToNode>(&mut recv)).await;
    let Ok(Ok(Some(ServerToNode::Exec {
        job_id,
        cmd,
        shell,
        cwd,
        env,
        timeout_s,
    }))) = first
    else {
        tracing::warn!("job stream did not start with Exec; ignored");
        return;
    };
    let Ok(_permit) = slots.permits.acquire().await else {
        return;
    };
    let _counted = Counted::new(&slots.running);
    tracing::info!(job = %job_id, ?shell, timeout_s, "job started");

    // Messages for the control machine go through one writer task.
    let (out, mut outbox) = mpsc::channel::<NodeToServer>(32);
    let writer = tokio::spawn(async move {
        while let Some(message) = outbox.recv().await {
            if write_frame(&mut send, &message).await.is_err() {
                return false;
            }
        }
        let _ = send.finish();
        true
    });

    // Cancel arrives on the same stream; reading lives in its own task.
    let (cancel_tx, mut cancelled) = mpsc::channel::<()>(1);
    let reader = tokio::spawn(async move {
        loop {
            match read_frame::<_, ServerToNode>(&mut recv).await {
                Ok(Some(ServerToNode::Cancel { .. })) => {
                    let _ = cancel_tx.send(()).await;
                }
                Ok(Some(_)) => {}
                // The stream or connection ended: stop the job too.
                Ok(None) | Err(_) => {
                    let _ = cancel_tx.send(()).await;
                    return;
                }
            }
        }
    });

    let started = Instant::now();
    let end = run(
        &job_id,
        shell,
        &cmd,
        cwd,
        &env,
        timeout_s,
        &out,
        &mut cancelled,
    )
    .await;
    let code = match &end {
        End::Exited(code) => *code,
        End::TimedOut | End::Cancelled | End::Failed(_) => -1,
    };
    let note = match &end {
        End::Exited(_) => None,
        End::TimedOut => Some(format!("\n[spawn: killed after {timeout_s} s (timeout)]\n")),
        End::Cancelled => Some("\n[spawn: cancelled]\n".to_owned()),
        End::Failed(reason) => Some(format!("[spawn: could not run the command: {reason}]\n")),
    };
    if let Some(note) = note {
        let _ = out
            .send(NodeToServer::JobOutput {
                job_id: job_id.clone(),
                stream: OutputStream::Stderr,
                bytes: note.into_bytes(),
            })
            .await;
    }
    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let _ = out
        .send(NodeToServer::JobExit {
            job_id: job_id.clone(),
            code,
            duration_ms,
        })
        .await;
    drop(out);
    let delivered = writer.await.unwrap_or(false);
    reader.abort();
    tracing::info!(job = %job_id, code, duration_ms, delivered, "job finished");
}

#[allow(
    clippy::too_many_arguments,
    reason = "one call site; the fields of one Exec message"
)]
async fn run(
    job_id: &JobId,
    shell: Shell,
    command: &str,
    cwd: Option<String>,
    env: &[(String, String)],
    timeout_s: u32,
    out: &mpsc::Sender<NodeToServer>,
    cancelled: &mut mpsc::Receiver<()>,
) -> End {
    let mut cmd = shell_command(shell, command);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .kill_on_drop(true);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    #[cfg(unix)]
    cmd.process_group(0);
    #[cfg(windows)]
    {
        // CREATE_NO_WINDOW: no console window flashes on the user's desktop.
        cmd.creation_flags(0x0800_0000);
    }

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => return End::Failed(err.to_string()),
    };
    let stdout = child.stdout.take().map(|pipe| {
        tokio::spawn(pump(
            job_id.clone(),
            OutputStream::Stdout,
            pipe,
            out.clone(),
        ))
    });
    let stderr = child.stderr.take().map(|pipe| {
        tokio::spawn(pump(
            job_id.clone(),
            OutputStream::Stderr,
            pipe,
            out.clone(),
        ))
    });

    let limit = Duration::from_secs(u64::from(timeout_s.max(1)));
    let end = tokio::select! {
        status = child.wait() => match status {
            Ok(status) => End::Exited(status.code().unwrap_or(-1)),
            Err(err) => End::Failed(err.to_string()),
        },
        () = tokio::time::sleep(limit) => {
            kill_tree(&mut child);
            let _ = child.wait().await;
            End::TimedOut
        }
        _ = cancelled.recv() => {
            kill_tree(&mut child);
            let _ = child.wait().await;
            End::Cancelled
        }
    };
    // Output already produced is still delivered, briefly bounded in case a
    // grandchild keeps a pipe open.
    for pump in [stdout, stderr].into_iter().flatten() {
        let _ = timeout(Duration::from_secs(5), pump).await;
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn exec(shell: Shell, command: &str, timeout_s: u32) -> (String, String, End) {
        let (stdout, stderr, end) = exec_bytes(shell, command, timeout_s).await;
        (
            String::from_utf8_lossy(&stdout).into_owned(),
            String::from_utf8_lossy(&stderr).into_owned(),
            end,
        )
    }

    /// Runs a command and collects what it printed, byte for byte.
    async fn exec_bytes(shell: Shell, command: &str, timeout_s: u32) -> (Vec<u8>, Vec<u8>, End) {
        let (out, mut outbox) = mpsc::channel(256);
        let (_cancel, mut cancelled) = mpsc::channel(1);
        // Read while it runs: a full outbox would hold the command up.
        let collected = tokio::spawn(async move {
            let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
            while let Some(message) = outbox.recv().await {
                if let NodeToServer::JobOutput { stream, bytes, .. } = message {
                    match stream {
                        OutputStream::Stdout => stdout.extend(bytes),
                        OutputStream::Stderr => stderr.extend(bytes),
                    }
                }
            }
            (stdout, stderr)
        });
        let end = run(
            &JobId::from("j_t"),
            shell,
            command,
            None,
            &[("SPAWN_TEST_VAR".into(), "hello-env".into())],
            timeout_s,
            &out,
            &mut cancelled,
        )
        .await;
        drop(out);
        let (stdout, stderr) = collected.await.unwrap();
        (stdout, stderr, end)
    }

    #[cfg(windows)]
    const ECHO_ENV: &str = "Write-Output \"value=$env:SPAWN_TEST_VAR\"; [Console]::Error.WriteLine('to stderr'); exit 3";
    #[cfg(not(windows))]
    const ECHO_ENV: &str = "echo \"value=$SPAWN_TEST_VAR\"; echo 'to stderr' >&2; exit 3";

    #[tokio::test]
    async fn commands_run_with_env_and_report_output_and_exit_code() {
        let (stdout, stderr, end) = exec(Shell::Default, ECHO_ENV, 60).await;
        assert_eq!(stdout.trim(), "value=hello-env");
        assert_eq!(stderr.trim(), "to stderr");
        assert!(matches!(end, End::Exited(3)));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn powershell_gets_the_command_unchanged() {
        // Everything that means something to a command line or a shell.
        let text = r#"a "quoted" \"\\" 'x' C:\dir\ %PATH% & | < > ^ $x `t é 日本 -- - \"#;
        let command = format!("Write-Output '{}'", text.replace('\'', "''"));
        let (stdout, stderr, end) = exec(Shell::Default, &command, 60).await;
        assert_eq!(stdout.trim_end(), text);
        assert_eq!(stderr, "");
        assert!(matches!(end, End::Exited(0)));

        let lines =
            "function twice($x) {\n  $x * 2\n}\n# comment \"here\"\ntwice 21\n@\"\na\nb\n\"@\n";
        let (stdout, _, end) = exec(Shell::Default, lines, 60).await;
        assert_eq!(stdout.lines().collect::<Vec<_>>(), ["42", "a", "b"]);
        assert!(matches!(end, End::Exited(0)));
    }

    /// Errors are read by people: words, not PowerShell's XML.
    #[cfg(windows)]
    #[tokio::test]
    async fn powershell_errors_are_readable() {
        for (command, words, code) in [
            (r"Get-Item C:\spawn-no-such-file", "Cannot find path", 1),
            ("throw 'it broke'", "it broke", 1),
            ("Get-Item (", "expression", 1),
            ("Write-Error 'first'; exit 7", "first", 7),
        ] {
            let (_, stderr, end) = exec(Shell::Default, command, 60).await;
            assert!(stderr.contains(words), "{command}: {stderr}");
            assert!(!stderr.contains("CLIXML"), "{command}: {stderr}");
            assert!(
                matches!(end, End::Exited(found) if found == code),
                "{command}: {end:?}"
            );
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn cmd_lines_pass_through_untouched() {
        let (stdout, _, end) =
            exec(Shell::Cmd, "echo \"quoted\" & echo %SPAWN_TEST_VAR%", 60).await;
        assert!(stdout.contains("\"quoted\""), "{stdout}");
        assert!(stdout.contains("hello-env"), "{stdout}");
        assert!(matches!(end, End::Exited(0)));

        // Exactly what one cmd makes of the line, also of its awkward parts.
        use std::os::windows::process::CommandExt as _;
        for line in [
            r#"echo a^&b ^| "c & d | e" !SPAWN_TEST_VAR! 100%% %SPAWN_TEST_VAR% ^^ ^"x"#,
            r#"(echo one) && echo two || echo three & echo "%%" ! ^! "!"#,
            r#"for %i in (a "b c") do @echo [%~i]"#,
            r#"echo x>nul & ver | findstr /c:"Windows" >nul && echo piped"#,
            r#"set "v=a&b" & call echo [%v%] & exit /b 5"#,
        ] {
            let plain = std::process::Command::new("cmd.exe")
                .raw_arg(format!("/d /s /c \"{line}\""))
                .env("SPAWN_TEST_VAR", "hello-env")
                .stdin(Stdio::null())
                .output()
                .unwrap();
            let (stdout, stderr, end) = exec(Shell::Cmd, line, 60).await;
            assert_eq!(stdout.as_bytes(), plain.stdout, "{line}");
            assert_eq!(stderr.as_bytes(), plain.stderr, "{line}");
            assert!(
                matches!(end, End::Exited(code) if Some(code) == plain.status.code()),
                "{line}: {end:?} {:?}",
                plain.status
            );
        }
    }

    /// Text in any language arrives as UTF-8, whatever the code page, also
    /// from programs the shell starts.
    #[tokio::test]
    async fn non_english_text_arrives_intact() {
        const TEXT: &str = "h\u{e9}llo \u{2713} \u{65e5}\u{672c}\u{8a9e} \u{41f}\u{440}\u{438}\u{432}\u{435}\u{442} \u{11f}";
        #[cfg(windows)]
        let cases = [
            (Shell::Default, format!("Write-Output '{TEXT}'")),
            (Shell::Cmd, format!("echo {TEXT}")),
            (Shell::Default, format!("cmd /c echo {TEXT}")),
            (
                Shell::Cmd,
                format!("powershell -NoProfile -Command \"Write-Output '{TEXT}'\""),
            ),
            (Shell::Default, format!("Write-Error '{TEXT}'")),
        ];
        #[cfg(not(windows))]
        let cases = [
            (Shell::Default, format!("echo '{TEXT}'")),
            (Shell::Default, format!("echo '{TEXT}' >&2")),
        ];
        for (shell, command) in cases {
            let (stdout, stderr, _) = exec(shell, &command, 60).await;
            assert!(
                stdout.contains(TEXT) || stderr.contains(TEXT),
                "{command}: {stdout:?} {stderr:?}"
            );
        }
    }

    /// Bytes that are not text arrive unchanged.
    #[tokio::test]
    async fn binary_output_arrives_unchanged() {
        #[cfg(windows)]
        let command =
            "$o = [Console]::OpenStandardOutput(); $o.Write([byte[]](0..255), 0, 256); $o.Flush()";
        #[cfg(not(windows))]
        let command =
            r#"i=0; while [ $i -lt 256 ]; do printf "\\$(printf %o $i)"; i=$((i+1)); done"#;
        let (stdout, _, end) = exec_bytes(Shell::Default, command, 60).await;
        assert_eq!(stdout, (0..=255).collect::<Vec<u8>>());
        assert!(matches!(end, End::Exited(0)), "{end:?}");
    }

    /// Several megabytes arrive in full and in order.
    #[tokio::test]
    async fn megabytes_of_output_arrive_in_full() {
        const LINES: usize = 5 * 1024;
        #[cfg(windows)]
        let command = format!(
            "$o = [Console]::OpenStandardOutput(); \
             for ($i = 0; $i -lt {LINES}; $i++) {{ \
               $b = [Text.Encoding]::ASCII.GetBytes(('{{0:D8}}' -f $i) + ('x' * 1015) + \"`n\"); \
               $o.Write($b, 0, $b.Length) }}; $o.Flush()"
        );
        #[cfg(not(windows))]
        let command = format!(
            "i=0; while [ $i -lt {LINES} ]; do printf '%08d%01015d\\n' $i 0; i=$((i+1)); done"
        );
        let (stdout, _, end) = exec_bytes(Shell::Default, &command, 120).await;
        assert_eq!(stdout.len(), LINES * 1024);
        for (n, line) in stdout.split(|b| *b == b'\n').take(LINES).enumerate() {
            assert_eq!(&line[..8], format!("{n:08}").as_bytes(), "line {n}");
        }
        assert!(matches!(end, End::Exited(0)), "{end:?}");
    }

    /// A command that asks for input ends at once: nobody can answer it.
    #[tokio::test]
    async fn a_command_asking_for_input_ends_at_once() {
        #[cfg(windows)]
        let cases = [
            (Shell::Default, "Read-Host 'Your name'"),
            (
                Shell::Default,
                "$Host.UI.PromptForChoice('t', 'Go on?', @('&Yes', '&No'), 0)",
            ),
            (Shell::Default, "Get-Credential"),
            (Shell::Cmd, "set /p name=Your name? & echo got [%name%]"),
            (Shell::Cmd, "pause"),
            (Shell::Cmd, "choice /c yn /m \"Go on\""),
            (Shell::Default, "cmd /c pause"),
            (Shell::Default, "timeout /t 30"),
        ];
        #[cfg(not(windows))]
        let cases = [
            (Shell::Default, "read name; echo \"got [$name]\""),
            (Shell::Default, "cat"),
        ];
        for (shell, command) in cases {
            let started = Instant::now();
            let (_, _, end) = exec(shell, command, 60).await;
            assert!(!matches!(end, End::TimedOut), "{command}: {end:?}");
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "{command} took {:?}",
                started.elapsed()
            );
        }
    }

    #[tokio::test]
    async fn a_timeout_kills_the_command() {
        #[cfg(windows)]
        let sleep = "Start-Sleep -Seconds 30";
        #[cfg(not(windows))]
        let sleep = "sleep 30";
        let started = Instant::now();
        let (_, _, end) = exec(Shell::Default, sleep, 1).await;
        assert!(matches!(end, End::TimedOut));
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[tokio::test]
    async fn a_missing_shell_is_reported() {
        let (_, _, end) = exec(Shell::Bash, "true", 5).await;
        // bash may exist (Git for Windows, Linux); either way no hang.
        assert!(matches!(end, End::Exited(_) | End::Failed(_)));
    }
}
