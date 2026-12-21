use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use oxide_platform::diag;
use oxide_platform::remote::{connect_socket, spawn_detached_daemon};
use oxide_remote::daemon::RemoteDaemon;

fn default_socket_path() -> PathBuf {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    home.join(".oxide").join("remote").join("daemon.sock")
}

fn parse_socket_arg(args: &[String]) -> PathBuf {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--socket"
            && let Some(val) = iter.next()
        {
            return PathBuf::from(val);
        }
    }
    default_socket_path()
}

fn connect_or_spawn_daemon(socket_path: &Path) -> io::Result<oxide_platform::remote::RemoteStream> {
    if let Ok(stream) = connect_socket(socket_path) {
        return Ok(stream);
    }
    let exe = std::env::current_exe()?;
    spawn_detached_daemon(&exe, socket_path)?;
    for _ in 0..50 {
        if let Ok(stream) = connect_socket(socket_path) {
            return Ok(stream);
        }
        thread::sleep(Duration::from_millis(20));
    }
    connect_socket(socket_path)
}

fn run_stdio_bridge(socket_path: &Path) -> io::Result<()> {
    let mut sock_read = connect_or_spawn_daemon(socket_path)?;
    let mut sock_write = sock_read.try_clone()?;

    let to_daemon = thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        let mut buf = [0u8; 16 * 1024];
        loop {
            match stdin.read(&mut buf) {
                Ok(0) | Err(_) => {
                    diag::best_effort("shutdown oxide-remote socket", sock_write.shutdown_both());
                    break;
                }
                Ok(n) => {
                    if sock_write.write_all(&buf[..n]).is_err() || sock_write.flush().is_err() {
                        break;
                    }
                }
            }
        }
    });

    let mut stdout = io::stdout().lock();
    let mut buf = [0u8; 16 * 1024];
    loop {
        match sock_read.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if stdout.write_all(&buf[..n]).is_err() || stdout.flush().is_err() {
                    break;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    if to_daemon.join().is_err() {
        diag::best_effort(
            "join oxide-remote bridge writer",
            Err::<(), _>(io::Error::other("stdio bridge thread panicked")),
        );
    }
    Ok(())
}

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("version") => {
            println!("oxide-remote {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some("daemon") => {
            let socket_path = parse_socket_arg(&args[1..]);
            Arc::new(RemoteDaemon::new()).serve_socket(&socket_path)
        }
        Some("stdio") => {
            let socket_path = parse_socket_arg(&args[1..]);
            run_stdio_bridge(&socket_path)
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "usage: oxide-remote <version|daemon|stdio> [--socket <path>]",
        )),
    }
}
