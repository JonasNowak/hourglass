//! `hourglass` CLI subcommands (§11.5): controls the running Hourglass daemon
//! over D-Bus (`dev.hourglass.Timer`). Automatically spawns the background
//! daemon if it is not yet running so CLI and widget actions always work.

use std::process::{Command, Stdio};
use std::time::Duration;

use zbus::blocking::Connection;
use zbus::zvariant::ObjectPath;

use crate::app::{DBUS_NAME, DBUS_PATH};

pub fn usage() -> &'static str {
    "\
hourglass — Hourglass focus timer (GUI, daemon, and CLI)

usage:
  hourglass [--background | --headless] [--db <path>]
  hourglass start | pause | stop | toggle | skip | previous | next | reset
  hourglass session [--title <text>] [--tag <name>]
  hourglass duration <minutes> [--phase hourglass|shortBreak|longBreak]
  hourglass open | show | hide | mini | stats
  hourglass status | tags | get-phase | get-time | get-title | get-tag
  hourglass get-all-tags | get-state | get-duration <phase> | get-timer-status
  hourglass today-stats | quote | settings
  hourglass mcp                              (stdio MCP server for AI agents)

Running `hourglass` with no subcommand opens the Hourglass app.
Mutating subcommands print the current status JSON."
}

pub fn is_subcommand(first: &str) -> bool {
    matches!(
        first,
        "start"
            | "pause"
            | "stop"
            | "toggle"
            | "skip"
            | "previous"
            | "next"
            | "reset"
            | "status"
            | "get-timer-status"
            | "tags"
            | "get-all-tags"
            | "get-phase"
            | "get-time"
            | "get-title"
            | "get-tag"
            | "get-state"
            | "open"
            | "show"
            | "hide"
            | "mini"
            | "stats"
            | "today-stats"
            | "quote"
            | "settings"
            | "session"
            | "duration"
            | "get-duration"
            | "help"
    )
}

enum Cmd {
    Simple(&'static str),
    Session { title: Option<String>, tag: Option<String> },
    Duration { minutes: u32, phase: String },
    GetDuration { phase: String },
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == flag {
            return it.next().cloned();
        }
    }
    None
}

fn parse(args: &[String]) -> Result<Cmd, String> {
    let first = args.first().ok_or_else(|| usage().to_string())?;
    match first.as_str() {
        "start" => Ok(Cmd::Simple("Start")),
        "pause" | "stop" => Ok(Cmd::Simple("Pause")),
        "toggle" => Ok(Cmd::Simple("Toggle")),
        "skip" => Ok(Cmd::Simple("Skip")),
        "previous" => Ok(Cmd::Simple("Previous")),
        "next" => Ok(Cmd::Simple("Next")),
        "reset" => Ok(Cmd::Simple("Reset")),
        "status" | "get-timer-status" => Ok(Cmd::Simple("GetTimerStatus")),
        "tags" | "get-all-tags" => Ok(Cmd::Simple("GetAllTags")),
        "get-phase" => Ok(Cmd::Simple("GetPhase")),
        "get-time" => Ok(Cmd::Simple("GetTime")),
        "get-title" => Ok(Cmd::Simple("GetTitle")),
        "get-tag" => Ok(Cmd::Simple("GetTag")),
        "get-state" => Ok(Cmd::Simple("GetState")),
        "open" | "show" => Ok(Cmd::Simple("Show")),
        "hide" => Ok(Cmd::Simple("Hide")),
        "mini" => Ok(Cmd::Simple("ShowMini")),
        "stats" => Ok(Cmd::Simple("ShowStats")),
        "today-stats" => Ok(Cmd::Simple("TodayStats")),
        "quote" => Ok(Cmd::Simple("QuoteOfDay")),
        "settings" => Ok(Cmd::Simple("GetSettings")),
        "session" => {
            let mut title = None;
            let mut tag = None;
            let mut it = args[1..].iter();
            while let Some(flag) = it.next() {
                match flag.as_str() {
                    "--title" => title = Some(it.next().cloned().unwrap_or_default()),
                    "--tag" => tag = Some(it.next().cloned().unwrap_or_default()),
                    other => return Err(format!("session: unknown flag {other}")),
                }
            }
            if title.is_none() && tag.is_none() {
                return Err("session: needs --title and/or --tag".into());
            }
            Ok(Cmd::Session { title, tag })
        }
        "duration" => {
            let minutes: u32 = args
                .get(1)
                .ok_or("duration: missing minutes")?
                .parse()
                .map_err(|_| "duration: minutes must be an integer")?;
            let phase = flag_value(&args[2..], "--phase").unwrap_or_default();
            Ok(Cmd::Duration { minutes, phase })
        }
        "get-duration" => {
            let phase = args.get(1).ok_or("get-duration: missing phase")?.clone();
            Ok(Cmd::GetDuration { phase })
        }
        "help" => Err(usage().to_string()),
        other => Err(format!("unknown command {other}\n\n{}", usage())),
    }
}

fn is_service_missing(err: &zbus::Error) -> bool {
    let s = err.to_string();
    s.contains("ServiceUnknown")
        || s.contains("NameHasNoOwner")
        || s.contains("not provided by any .service files")
}

fn spawn_background_daemon() {
    let Ok(exe) = std::env::current_exe() else { return };
    let has_display = std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var_os("DISPLAY").is_some();
    let mode_flag = if has_display { "--background" } else { "--headless" };
    let _ = Command::new(exe)
        .arg(mode_flag)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
}

pub(crate) fn ensure_daemon(conn: &Connection) {
    let dbus = zbus::blocking::fdo::DBusProxy::new(conn).ok();
    let owned = dbus
        .as_ref()
        .and_then(|p| p.name_has_owner(DBUS_NAME.try_into().unwrap()).ok())
        .unwrap_or(false);
    if owned {
        return;
    }
    spawn_background_daemon();
    for _ in 0..60 {
        std::thread::sleep(Duration::from_millis(50));
        let now_owned = dbus
            .as_ref()
            .and_then(|p| p.name_has_owner(DBUS_NAME.try_into().unwrap()).ok())
            .unwrap_or(false);
        if now_owned {
            // Give object server registration a brief moment after name acquisition.
            std::thread::sleep(Duration::from_millis(25));
            return;
        }
    }
}

fn map_err(e: zbus::Error) -> String {
    match e {
        zbus::Error::MethodError(_, Some(msg), _) => msg,
        other => other.to_string(),
    }
}

pub(crate) fn call<A>(conn: &Connection, method: &str, args: &A) -> Result<String, String>
where
    A: zbus::zvariant::DynamicType + serde::ser::Serialize,
{
    let path = ObjectPath::try_from(DBUS_PATH).expect("valid path");
    match conn.call_method(Some(DBUS_NAME), path.clone(), Some(DBUS_NAME), method, args) {
        Ok(msg) => msg.body().deserialize::<String>().map_err(|e| e.to_string()),
        Err(e) if is_service_missing(&e) => {
            ensure_daemon(conn);
            let msg = conn
                .call_method(Some(DBUS_NAME), path, Some(DBUS_NAME), method, args)
                .map_err(map_err)?;
            msg.body().deserialize::<String>().map_err(|e| e.to_string())
        }
        Err(e) => Err(map_err(e)),
    }
}

fn call_u32<A>(conn: &Connection, method: &str, args: &A) -> Result<u32, String>
where
    A: zbus::zvariant::DynamicType + serde::ser::Serialize,
{
    let path = ObjectPath::try_from(DBUS_PATH).expect("valid path");
    match conn.call_method(Some(DBUS_NAME), path.clone(), Some(DBUS_NAME), method, args) {
        Ok(msg) => msg.body().deserialize::<u32>().map_err(|e| e.to_string()),
        Err(e) if is_service_missing(&e) => {
            ensure_daemon(conn);
            let msg = conn
                .call_method(Some(DBUS_NAME), path, Some(DBUS_NAME), method, args)
                .map_err(map_err)?;
            msg.body().deserialize::<u32>().map_err(|e| e.to_string())
        }
        Err(e) => Err(map_err(e)),
    }
}

pub fn run(args: &[String]) -> ! {
    let cmd = match parse(args) {
        Ok(c) => c,
        Err(msg) => {
            if args.first().map(|s| s == "help").unwrap_or(false) {
                println!("{msg}");
                std::process::exit(0);
            }
            eprintln!("hourglass: {msg}");
            std::process::exit(1);
        }
    };
    let conn = match Connection::session() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("hourglass: session bus unavailable: {e}");
            std::process::exit(1);
        }
    };
    ensure_daemon(&conn);
    let result = match cmd {
        Cmd::Simple(method) => call(&conn, method, &()),
        Cmd::Session { title, tag } => (|| {
            if let Some(t) = &title {
                call(&conn, "SetTitle", &(t.as_str(),))?;
            }
            if let Some(t) = &tag {
                call(&conn, "SetTag", &(t.as_str(),))?;
            }
            call(&conn, "GetTimerStatus", &())
        })(),
        Cmd::Duration { minutes, phase } => call(&conn, "SetDuration", &(minutes, phase)),
        Cmd::GetDuration { phase } => call_u32(&conn, "GetDuration", &(phase,)).map(|v| v.to_string()),
    };
    match result {
        Ok(out) => {
            println!("{out}");
            std::process::exit(0);
        }
        Err(e) => {
            eprintln!("hourglass: {e}");
            std::process::exit(1);
        }
    }
}
