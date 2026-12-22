use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::Context;
use clap::{Parser, Subcommand};
use dl_core::bot_config::BotConfig;
use serde_json::{json, Value};

const RESET_WAIT: Duration = Duration::from_secs(30);
const RESET_SETTLE: Duration = Duration::from_secs(10);
const POLL_INTERVAL: Duration = Duration::from_secs(1);
const EXIT_RESET_OPEN: u8 = 2;

#[derive(Parser)]
#[command(name = "agent-dash", about = "Dashboard sessions for agents")]
struct Cli {
    #[arg(long)]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Login {
        #[arg(long)]
        target: String,
        #[arg(long)]
        label: String,
    },
    Finish {
        session_id: String,
    },
    Status {
        session_id: String,
    },
    Kill,
}

fn default_config() -> anyhow::Result<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".config")))
        .context("HOME ist nicht gesetzt, bitte --config angeben")?;
    Ok(base.join("deadlock-bots").join("web.toml"))
}

struct Issuer {
    socket: PathBuf,
    timeout: Duration,
}

fn issuer(config: Option<PathBuf>) -> anyhow::Result<Issuer> {
    let path = match config {
        Some(path) => path,
        None => default_config()?,
    };
    let config = BotConfig::load(&path).context("Konfiguration laden")?;
    let access = config.agent_access;
    let socket = access.socket_path.trim();
    anyhow::ensure!(
        !socket.is_empty(),
        "Der Agentenzugang ist nicht eingerichtet."
    );
    Ok(Issuer {
        socket: PathBuf::from(socket),
        timeout: access.request_timeout(),
    })
}

fn send(issuer: &Issuer, request: &Value) -> anyhow::Result<Value> {
    let mut stream =
        UnixStream::connect(&issuer.socket).context("Der Agentenzugang ist nicht erreichbar.")?;
    stream.set_read_timeout(Some(issuer.timeout))?;
    stream.set_write_timeout(Some(issuer.timeout))?;
    stream.write_all(format!("{request}\n").as_bytes())?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    serde_json::from_str(&line).context("Der Agentenzugang hat nicht verständlich geantwortet.")
}

fn succeeded(reply: &Value) -> bool {
    reply["ok"] == Value::Bool(true)
}

fn finish(issuer: &Issuer, session_id: &str) -> anyhow::Result<Value> {
    finish_with(issuer, session_id, RESET_WAIT, RESET_SETTLE, POLL_INTERVAL)
}

fn finish_with(
    issuer: &Issuer,
    session_id: &str,
    reset_wait: Duration,
    reset_settle: Duration,
    poll_interval: Duration,
) -> anyhow::Result<Value> {
    let mut reply = send(issuer, &json!({ "op": "finish", "session_id": session_id }))?;
    let started = Instant::now();
    let mut last_poll_error: Option<anyhow::Error> = None;
    while succeeded(&reply) && started.elapsed() < reset_wait {
        if reply["open"] == json!(0)
            && started.elapsed() >= reset_settle
            && last_poll_error.is_none()
        {
            break;
        }
        std::thread::sleep(poll_interval);
        match send(issuer, &json!({ "op": "status", "session_id": session_id })) {
            Ok(next) => {
                reply = next;
                last_poll_error = None;
            }
            Err(error) => {
                let _ = writeln!(
                    std::io::stderr().lock(),
                    "Status-Abfrage fehlgeschlagen, versuche erneut: {error:#}"
                );
                last_poll_error = Some(error);
            }
        }
    }
    if let Some(error) = last_poll_error {
        return Err(error);
    }
    Ok(reply)
}

fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    let issuer = issuer(cli.config)?;
    let (reply, waits_for_reset) = match cli.command {
        Command::Login { target, label } => (
            send(
                &issuer,
                &json!({ "op": "issue", "label": label, "target": target }),
            )?,
            false,
        ),
        Command::Finish { session_id } => (finish(&issuer, &session_id)?, true),
        Command::Status { session_id } => (
            send(
                &issuer,
                &json!({ "op": "status", "session_id": session_id }),
            )?,
            false,
        ),
        Command::Kill => (send(&issuer, &json!({ "op": "kill" }))?, false),
    };
    let mut out = std::io::stdout().lock();
    writeln!(out, "{reply:#}")?;
    Ok(if !succeeded(&reply) {
        ExitCode::FAILURE
    } else if waits_for_reset && reply["open"] != json!(0) {
        ExitCode::from(EXIT_RESET_OPEN)
    } else {
        ExitCode::SUCCESS
    })
}

fn main() -> ExitCode {
    run(Cli::parse()).unwrap_or_else(|error| {
        let _ = writeln!(std::io::stderr().lock(), "{error:#}");
        ExitCode::FAILURE
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[test]
    fn finish_survives_single_failed_status_poll() {
        let dir = tempfile::tempdir().expect("tempdir");
        let socket_path = dir.path().join("agent.sock");
        let listener = UnixListener::bind(&socket_path).expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_server = stop.clone();
        let server = std::thread::spawn(move || {
            let mut count = 0usize;
            while !stop_server.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let mut line = String::new();
                        let _ = BufReader::new(&stream).read_line(&mut line);
                        let response = match count {
                            0 => Some(
                                r#"{"ok":true,"state":"ended","end_reason":"finished","open":1}"#,
                            ),
                            1 => None, // simulates dropped connection / timeout on first status poll
                            _ => Some(
                                r#"{"ok":true,"state":"ended","end_reason":"finished","open":0}"#,
                            ),
                        };
                        count += 1;
                        if let Some(body) = response {
                            let _ = stream.write_all(format!("{body}\n").as_bytes());
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        let issuer = Issuer {
            socket: socket_path,
            timeout: Duration::from_secs(2),
        };
        let reply = finish_with(
            &issuer,
            "session-1",
            Duration::from_secs(2),
            Duration::from_millis(30),
            Duration::from_millis(15),
        )
        .expect("finish should recover from one failed poll");
        stop.store(true, Ordering::Relaxed);
        let _ = server.join();
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["open"], 0);
    }

    #[test]
    fn finish_errors_when_all_status_polls_fail() {
        let dir = tempfile::tempdir().expect("tempdir");
        let socket_path = dir.path().join("agent.sock");
        let listener = UnixListener::bind(&socket_path).expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_server = stop.clone();
        let server = std::thread::spawn(move || {
            let mut count = 0usize;
            while !stop_server.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let mut line = String::new();
                        let _ = BufReader::new(&stream).read_line(&mut line);
                        if count == 0 {
                            let _ = stream.write_all(
                                b"{\"ok\":true,\"state\":\"ended\",\"end_reason\":\"finished\",\"open\":0}\n",
                            );
                        }
                        count += 1;
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        let issuer = Issuer {
            socket: socket_path,
            timeout: Duration::from_secs(2),
        };
        let err = finish_with(
            &issuer,
            "session-2",
            Duration::from_millis(60),
            Duration::from_millis(20),
            Duration::from_millis(15),
        )
        .expect_err("persistent status failure must not succeed silently");
        stop.store(true, Ordering::Relaxed);
        let _ = server.join();
        assert!(!err.to_string().is_empty());
    }
}
