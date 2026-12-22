use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::Context;
use clap::{Parser, Subcommand};
use dl_core::bot_config::BotConfig;
use serde_json::{json, Value};

const IO_TIMEOUT: Duration = Duration::from_secs(10);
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

fn socket_path(config: Option<PathBuf>) -> anyhow::Result<PathBuf> {
    let path = match config {
        Some(path) => path,
        None => default_config()?,
    };
    let config = BotConfig::load(&path).context("Konfiguration laden")?;
    let socket = config.agent_access.socket_path;
    anyhow::ensure!(
        !socket.trim().is_empty(),
        "Der Agentenzugang ist nicht eingerichtet."
    );
    Ok(PathBuf::from(socket.trim()))
}

fn send(socket: &Path, request: &Value) -> anyhow::Result<Value> {
    let mut stream =
        UnixStream::connect(socket).context("Der Agentenzugang ist nicht erreichbar.")?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    stream.write_all(format!("{request}\n").as_bytes())?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    serde_json::from_str(&line).context("Der Agentenzugang hat nicht verständlich geantwortet.")
}

fn succeeded(reply: &Value) -> bool {
    reply["ok"] == Value::Bool(true)
}

fn finish(socket: &Path, session_id: &str) -> anyhow::Result<Value> {
    let mut reply = send(socket, &json!({ "op": "finish", "session_id": session_id }))?;
    let started = Instant::now();
    while succeeded(&reply) && started.elapsed() < RESET_WAIT {
        if reply["open"] == json!(0) && started.elapsed() >= RESET_SETTLE {
            break;
        }
        std::thread::sleep(POLL_INTERVAL);
        reply = send(socket, &json!({ "op": "status", "session_id": session_id }))?;
    }
    Ok(reply)
}

fn run(cli: Cli) -> anyhow::Result<ExitCode> {
    let socket = socket_path(cli.config)?;
    let (reply, waits_for_reset) = match cli.command {
        Command::Login { target, label } => (
            send(
                &socket,
                &json!({ "op": "issue", "label": label, "target": target }),
            )?,
            false,
        ),
        Command::Finish { session_id } => (finish(&socket, &session_id)?, true),
        Command::Status { session_id } => (
            send(
                &socket,
                &json!({ "op": "status", "session_id": session_id }),
            )?,
            false,
        ),
        Command::Kill => (send(&socket, &json!({ "op": "kill" }))?, false),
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
