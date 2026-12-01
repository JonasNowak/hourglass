//! Client adapter for the privileged `hourglass-blocker` Unix socket (§7).
//! Sends `enable` while an Hourglass session is running and blocking is enabled,
//! and `clear` otherwise. Gracefully degrades if the root helper is not running.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use hourglass_core::blocker::{BlockerConfig, BlockerMode};
use serde_json::json;

fn socket_path() -> PathBuf {
    std::env::var_os("HOURGLASS_BLOCKER_SOCKET")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/run/hourglass-blocker.sock"))
}

fn send_raw(payload: &str) -> Result<(), String> {
    let path = socket_path();
    if !path.exists() {
        return Err(format!("blocker helper socket {} not found", path.display()));
    }
    let mut stream = UnixStream::connect(&path).map_err(|e| e.to_string())?;
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    stream.write_all(payload.as_bytes()).map_err(|e| e.to_string())?;
    stream.write_all(b"\n").map_err(|e| e.to_string())?;
    let mut line = String::new();
    let _ = BufReader::new(stream).read_line(&mut line);
    Ok(())
}

/// Synchronize `/etc/hosts` block state with `hourglass-blocker`.
/// Returns the new `applied` flag to remember whether a clear is needed later.
pub fn sync(engine_running_hourglass: bool, cfg: &BlockerConfig, previously_applied: bool) -> bool {
    let want_active = engine_running_hourglass
        && cfg.enabled
        && cfg.mode == BlockerMode::Block
        && !cfg.sites.is_empty();

    if want_active {
        let msg = json!({
            "cmd": "enable",
            "sites": cfg.sites,
        })
        .to_string();
        match send_raw(&msg) {
            Ok(()) => true,
            Err(e) => {
                if !previously_applied {
                    eprintln!("hourglass: web blocker inactive ({e})");
                }
                false
            }
        }
    } else if previously_applied {
        let _ = send_raw(r#"{"cmd":"clear"}"#);
        false
    } else {
        false
    }
}

pub fn clear_best_effort() {
    let _ = send_raw(r#"{"cmd":"clear"}"#);
}
