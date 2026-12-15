//! Hourglass entry point: dispatches CLI subcommands (§11.5) or starts the
//! single-instance daemon + GTK4/libadwaita GUI (§12).

use hourglass_app::{app, cli, dbus, gui, mcp};

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use app::{cleanup_runtime_files, App, AppUpdate, SharedApp, DBUS_NAME, DBUS_PATH};
use dbus::HourglassService;
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::object_server::SignalEmitter;

#[derive(Debug, thiserror::Error)]
enum RunError {
    #[error("{0}")]
    App(#[from] app::AppError),
    #[error("dbus: {0}")]
    Zbus(#[from] zbus::Error),
}

extern "C" fn on_term_signal(_sig: libc::c_int) {
    cleanup_runtime_files();
    std::process::exit(0);
}

fn install_signal_handlers() {
    unsafe {
        libc::signal(libc::SIGINT, on_term_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_term_signal as *const () as libc::sighandler_t);
    }
}

/// Poll deadlines every 500 ms so session completions fire promptly even if
/// durations or states are modified mid-session.
async fn poll_loop(state: SharedApp) {
    loop {
        {
            let mut app = state.lock().expect("app lock");
            app.poll();
        }
        async_std::task::sleep(std::time::Duration::from_millis(500)).await;
    }
}

/// D-Bus signal pump: every §11.3 event goes out as `Event(name, payload)`,
/// and every state change emits `StatusChanged` with fresh status JSON.
async fn signal_task(
    state: SharedApp,
    sig: SignalEmitter<'static>,
    rx: std::sync::mpsc::Receiver<AppUpdate>,
) {
    loop {
        let first = match rx.recv() {
            Ok(u) => u,
            Err(_) => return,
        };
        let mut batch = vec![first];
        while let Ok(u) = rx.try_recv() {
            batch.push(u);
        }
        let mut status_dirty = false;
        for item in &batch {
            match item {
                AppUpdate::Event(ev) => {
                    let payload = serde_json::to_string(ev).unwrap_or_else(|_| "{}".into());
                    let _ = HourglassService::event(&sig, ev.name(), &payload).await;
                    status_dirty = true;
                }
                AppUpdate::StateChanged => {
                    status_dirty = true;
                }
            }
        }
        if status_dirty {
            let status = state.lock().expect("app lock").status_dto_json();
            let _ = HourglassService::status_changed(&sig, &status).await;
        }
    }
}

async fn acquire_bus(raise_existing: bool) -> Result<Option<zbus::Connection>, zbus::Error> {
    let conn = zbus::Connection::session().await?;
    let name: zbus::names::WellKnownName<'_> =
        TryInto::try_into(DBUS_NAME).expect("valid well-known name");
    let reply = conn
        .request_name_with_flags(name, RequestNameFlags::DoNotQueue.into())
        .await?;
    if reply != RequestNameReply::PrimaryOwner {
        if raise_existing {
            let path: zbus::zvariant::ObjectPath<'_> =
                DBUS_PATH.try_into().expect("valid object path");
            let _: zbus::Result<zbus::message::Message> = conn
                .call_method(Some(DBUS_NAME), path, Some(DBUS_NAME), "Show", &())
                .await;
        }
        return Ok(None);
    }
    Ok(Some(conn))
}

async fn serve(conn: zbus::Connection, state: SharedApp) -> Result<(), RunError> {
    let service = HourglassService::new(state.clone());
    let path: zbus::zvariant::ObjectPath<'_> = DBUS_PATH.try_into().expect("valid object path");
    conn.object_server().at(path.clone(), service).await?;

    let rx = state.lock().expect("app lock").subscribe();
    state.lock().expect("app lock").persist();

    let sig = SignalEmitter::new(&conn, path)?;
    async_std::task::spawn(signal_task(state.clone(), sig, rx));
    async_std::task::spawn(poll_loop(state));

    loop {
        async_std::task::sleep(std::time::Duration::from_secs(3600)).await;
    }
}

fn main() {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(first) = raw_args.first() {
        if first == "-h" || first == "--help" {
            println!("{}", cli::usage());
            return;
        }
        if first == "mcp" {
            mcp::run();
        }
        if cli::is_subcommand(first) {
            cli::run(&raw_args);
        }
    }

    let mut db_path: Option<PathBuf> = None;
    let mut headless = false;
    let mut background = false;
    let mut it = raw_args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--headless" => headless = true,
            "--background" => background = true,
            "--db" => db_path = it.next().map(PathBuf::from),
            other => {
                eprintln!("hourglass: unknown argument {other}\n\n{}", cli::usage());
                std::process::exit(2);
            }
        }
    }

    // Acquire single-instance bus ownership BEFORE opening SQLite so secondary
    // launches simply raise the running instance and exit cleanly.
    let raise_existing = !headless && !background;
    let conn = match async_std::task::block_on(acquire_bus(raise_existing)) {
        Ok(Some(c)) => c,
        Ok(None) => {
            if headless {
                eprintln!("hourglass: another instance already owns {DBUS_NAME}");
                std::process::exit(1);
            }
            return;
        }
        Err(e) => {
            eprintln!("hourglass: dbus error: {e}");
            std::process::exit(1);
        }
    };

    install_signal_handlers();

    let mut app = match App::open(db_path.as_deref()) {
        Ok(app) => app,
        Err(e) => {
            eprintln!("hourglass: {e}");
            std::process::exit(1);
        }
    };

    let gui_rx = if headless { None } else { Some(app.subscribe()) };
    let tray_rx = if headless { None } else { Some(app.subscribe()) };
    let state: SharedApp = Arc::new(Mutex::new(app));

    {
        let state = state.clone();
        std::thread::Builder::new()
            .name("ipc".into())
            .spawn(move || {
                if let Err(e) = async_std::task::block_on(serve(conn, state)) {
                    eprintln!("hourglass: {e}");
                    cleanup_runtime_files();
                    std::process::exit(1);
                }
            })
            .expect("spawn ipc thread");
    }

    if headless {
        loop {
            std::thread::park();
        }
    } else {
        gui::run(
            state,
            gui_rx.expect("gui subscription"),
            tray_rx.expect("tray subscription"),
            background,
        );
    }
}
