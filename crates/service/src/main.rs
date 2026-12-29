//! The `tradinx` program: the service, and the commands that talk to it.

mod args;
mod setup_cmd;

use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::process::ExitCode;
use std::time::Duration;

use tokio::runtime::Runtime;
use tokio::signal::unix::{signal, SignalKind};
use tokio_util::sync::CancellationToken;
use tradinx::clock::Clock;
use tradinx::config::{control_socket, variable, Config};
use tradinx::{logs, serve};

use args::{parse, Command, HELP};

/// The health check waits no longer than this.
const HEALTH_LIMIT: Duration = Duration::from_secs(3);

/// 0 only when it worked, and 2 when the command was not understood.
fn main() -> ExitCode {
    let runtime = match Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("The program cannot start: {error}.");
            return ExitCode::FAILURE;
        }
    };
    let code = runtime.block_on(run());
    // A question for an address on the network can hang long after the stop.
    runtime.shutdown_background();
    code
}

async fn run() -> ExitCode {
    // One that is no text fits to nothing, and is refused like any other.
    let args = std::env::args_os().skip(1);
    let args = args.map(|arg| arg.to_string_lossy().into_owned());
    let done = match parse(args) {
        Ok(Command::Serve) => serve().await,
        Ok(Command::Health) => is_healthy(),
        Ok(Command::Help) => {
            println!("{HELP}");
            Ok(())
        }
        Ok(Command::Ask { user, what }) => {
            setup_cmd::run(&control_socket(variable), user, what).await
        }
        Err(why) => {
            eprintln!("{why} `tradinx help` shows all commands.");
            return ExitCode::from(2);
        }
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("{why}");
            ExitCode::FAILURE
        }
    }
}

async fn serve() -> Result<(), String> {
    let config = Config::from_env().map_err(|error| error.to_string())?;
    logs::start(&config);
    let stop = CancellationToken::new();
    stop_at_a_signal(&stop).map_err(|error| format!("No signals can be heard: {error}."))?;
    let served = serve::serve(config, Clock::real(), stop).await;
    served.map_err(|error| error.to_string())
}

/// SIGTERM comes from Docker, and SIGINT is Ctrl-C.
fn stop_at_a_signal(stop: &CancellationToken) -> io::Result<()> {
    for kind in [SignalKind::terminate(), SignalKind::interrupt()] {
        let (mut signals, stop) = (signal(kind)?, stop.clone());
        tokio::spawn(async move {
            signals.recv().await;
            stop.cancel();
        });
    }
    Ok(())
}

/// Asks the service on this machine. It needs only the address, so that it works
/// without the other settings.
fn is_healthy() -> Result<(), String> {
    let listen = tradinx::config::listen(variable).map_err(|error| error.to_string())?;
    match ask_health(listen) {
        Ok(status) if status == "200" => Ok(()),
        Ok(status) => Err(format!("The service does not work now: {status}.")),
        Err(error) => Err(format!("The service does not answer at {listen}: {error}.")),
    }
}

/// The status of the answer.
fn ask_health(listen: SocketAddr) -> io::Result<String> {
    let address = match listen.ip() {
        // It listens on all addresses, so on this one too.
        ip if ip.is_unspecified() && ip.is_ipv4() => IpAddr::from([127, 0, 0, 1]),
        ip if ip.is_unspecified() => IpAddr::from([0, 0, 0, 0, 0, 0, 0, 1]),
        ip => ip,
    };
    let address = SocketAddr::new(address, listen.port());
    let mut stream = TcpStream::connect_timeout(&address, HEALTH_LIMIT)?;
    stream.set_read_timeout(Some(HEALTH_LIMIT))?;
    stream.write_all(b"GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
    let mut answer = String::new();
    stream.take(1024).read_to_string(&mut answer)?;
    let status = answer.split_whitespace().nth(1);
    Ok(status.unwrap_or("no answer").to_string())
}
