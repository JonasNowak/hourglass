//! End-to-end helper test: spawn the built binary with temp socket + hosts
//! paths, drive it over the Unix socket, verify the managed block on disk.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

struct Helper {
    child: Child,
    hosts: PathBuf,
    _dir: tempfile::TempDir,
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start_helper() -> Helper {
    let dir = tempfile::TempDir::new().unwrap();
    let socket = dir.path().join("blocker.sock");
    let hosts = dir.path().join("hosts");
    std::fs::write(&hosts, "127.0.0.1 localhost\n::1 localhost\n").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_hourglass-blocker"))
        .arg("--socket").arg(&socket)
        .arg("--hosts").arg(&hosts)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    // Wait for the socket to appear.
    for _ in 0..50 {
        if socket.exists() {
            return Helper { child, hosts, _dir: dir };
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = child.kill();
    let _ = child.wait();
    panic!("helper did not bind its socket");
}

fn request(socket_dir: &tempfile::TempDir, body: &str) -> String {
    let mut stream = UnixStream::connect(socket_dir.path().join("blocker.sock")).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    stream.write_all(body.as_bytes()).unwrap();
    stream.write_all(b"\n").unwrap();
    BufReader::new(stream).lines().next().unwrap().unwrap()
}

#[test]
fn enable_clear_roundtrip() {
    let helper = start_helper();
    let resp = request(&helper._dir, r#"{"cmd":"enable","sites":["facebook","*https://www.instagram.com"]}"#);
    assert_eq!(resp, r#"{"ok":true}"#);
    let content = std::fs::read_to_string(&helper.hosts).unwrap();
    assert!(content.contains("127.0.0.1 facebook"));
    assert!(content.contains("127.0.0.1 www.instagram.com"));
    assert!(content.starts_with("127.0.0.1 localhost"), "rest of hosts untouched");
    assert!(content.contains("# BEGIN hourglass blocker"));

    // Idempotent re-enable, then clear removes the whole block.
    assert_eq!(request(&helper._dir, r#"{"cmd":"enable","sites":["facebook"]}"#), r#"{"ok":true}"#);
    assert_eq!(request(&helper._dir, r#"{"cmd":"clear"}"#), r#"{"ok":true}"#);
    let content = std::fs::read_to_string(&helper.hosts).unwrap();
    assert!(!content.contains("facebook"));
    assert_eq!(content, "127.0.0.1 localhost\n::1 localhost\n");

    // Malformed request → ok:false, helper stays alive.
    assert!(request(&helper._dir, "not json").starts_with(r#"{"ok":false"#));
    assert_eq!(request(&helper._dir, r#"{"cmd":"clear"}"#), r#"{"ok":true}"#);
}
