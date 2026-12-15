//! Blocker host helper (§7): a tiny root service that manages the hourglass
//! block in `/etc/hosts` on demand. The engine (user session) emits
//! `blockerEnabled(bool)`; this process is the privileged enforcement adapter
//! the spec requires ("the core never blocks anything itself").
//!
//! Protocol: newline-delimited JSON over a Unix socket.
//!   request:  {"cmd":"enable","sites":["facebook","*https://www.x.com"]} | {"cmd":"clear"}
//!   response: {"ok":true} | {"ok":false,"error":"..."}
//!
//! Deploy as root (see `deploy/hourglass-blocker.service`):
//!   hourglass-blocker --socket /run/hourglass-blocker.sock --hosts /etc/hosts

mod hosts;

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Deserialize)]
#[serde(tag = "cmd", rename_all = "camelCase")]
enum Request {
    Enable { sites: Vec<String> },
    Clear,
}

#[derive(Debug, Serialize)]
struct Response {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

struct Options {
    socket: PathBuf,
    hosts_file: PathBuf,
}

fn parse_args() -> Options {
    let mut opts = Options {
        socket: PathBuf::from("/run/hourglass-blocker.sock"),
        hosts_file: PathBuf::from("/etc/hosts"),
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => opts.socket = args.next().map(PathBuf::from).unwrap_or(opts.socket),
            "--hosts" => opts.hosts_file = args.next().map(PathBuf::from).unwrap_or(opts.hosts_file),
            "-h" | "--help" => {
                eprintln!("usage: hourglass-blocker [--socket <path>] [--hosts <path>]");
                std::process::exit(0);
            }
            other => {
                eprintln!("hourglass-blocker: unknown argument {other}");
                std::process::exit(2);
            }
        }
    }
    opts
}

/// Best-effort DNS cache flush; a missing resolver is not an error.
fn flush_caches() {
    let _ = std::process::Command::new("resolvectl").args(["flush-caches"]).status();
    let _ = std::process::Command::new("nscd").args(["-i", "hosts"]).status();
}

fn handle(req: &Request, hosts_file: &std::path::Path) -> Result<(), String> {
    let content = std::fs::read_to_string(hosts_file).map_err(|e| e.to_string())?;
    let updated = match req {
        Request::Enable { sites } => hosts::apply(&content, &hosts::rule_hosts(sites))
            .map_err(|e| e.to_string())?,
        Request::Clear => hosts::clear(&content).map_err(|e| e.to_string())?,
    };
    if updated != content {
        hosts::write_file(hosts_file, &updated).map_err(|e| e.to_string())?;
        if hosts_file == std::path::Path::new("/etc/hosts") {
            flush_caches();
        }
    }
    Ok(())
}

fn serve_conn(mut stream: UnixStream, hosts_file: &std::path::Path) {
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(5)));
    let reader = BufReader::new(match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    });
    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => return,
        };
        let reply = match serde_json::from_str::<Request>(&line) {
            Ok(req) => match handle(&req, hosts_file) {
                Ok(()) => Response { ok: true, error: None },
                Err(e) => Response { ok: false, error: Some(e) },
            },
            Err(e) => Response { ok: false, error: Some(e.to_string()) },
        };
        let body = serde_json::to_string(&reply).unwrap_or_else(|_| "{\"ok\":false}".into());
        if stream.write_all(body.as_bytes()).and_then(|_| stream.write_all(b"\n")).is_err() {
            return;
        }
    }
}

fn main() {
    let opts = parse_args();
    if let Some(dir) = opts.socket.parent() {
        if std::fs::create_dir_all(dir).is_err() {
            eprintln!("hourglass-blocker: cannot create socket directory {}", dir.display());
            std::process::exit(1);
        }
    }
    let _ = std::fs::remove_file(&opts.socket);
    let listener = match UnixListener::bind(&opts.socket) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("hourglass-blocker: cannot bind {}: {e}", opts.socket.display());
            std::process::exit(1);
        }
    };
    // Allow non-root user sessions to send enable/clear requests over the socket.
    let _ = std::fs::set_permissions(&opts.socket, std::fs::Permissions::from_mode(0o666));
    eprintln!("hourglass-blocker: serving {}", opts.socket.display());
    for conn in listener.incoming() {
        match conn {
            Ok(stream) => serve_conn(stream, &opts.hosts_file),
            Err(e) => eprintln!("hourglass-blocker: connection error: {e}"),
        }
    }
}
