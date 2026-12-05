//! `serve`: load the world, open the store, start the world loop, open the
//! door, and reload on SIGHUP.
//!
//! The data directory holds everything the server writes: `live.sqlite` (live
//! state), `use.log` (the door's use log) and `door/world.sock`. It is created
//! owner-only (0700) if missing. One that already exists must not be open to
//! group or others, or the server refuses to start. Every file in it is mode
//! 0600.

use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use downdelving_content::{Problem, World};
use downdelving_core::WorldHandle;
use downdelving_store::SqliteStore;
use tokio::signal::unix::{SignalKind, signal};

use crate::door;
use crate::uselog::{UseLog, utc_timestamp};

/// The live state store's file name in the data directory.
pub const STORE_FILE: &str = "live.sqlite";

fn say(msg: impl AsRef<str>) {
    eprintln!("downdelving: {}", msg.as_ref());
}

fn say_problems(kind: &str, problems: &[Problem]) {
    for p in problems {
        say(format!("{kind}: {p}"));
    }
}

pub fn run(world_dir: PathBuf, data_dir: PathBuf) -> Result<(), String> {
    let (world, findings) = World::load(&world_dir).map_err(|errors| {
        say_problems("error", &errors);
        format!(
            "the world at {} has {} error(s) and cannot load",
            world_dir.display(),
            errors.len()
        )
    })?;
    say_problems("finding", &findings);

    prepare_data_dir(&data_dir)?;

    // The store's lock comes first, so a second server on this data directory
    // stops here, before it touches the use log or the socket.
    let store = SqliteStore::open(&data_dir.join(STORE_FILE)).map_err(|e| e.to_string())?;
    let (handle, world_loop, notes) =
        downdelving_core::start(world, Box::new(store)).map_err(|e| e.to_string())?;
    for note in notes {
        say(note);
    }

    // A new run id for every start, so the use log can tell runs apart.
    let run = format!(
        "{}-{}",
        utc_timestamp(SystemTime::now()),
        std::process::id()
    );
    let log = Arc::new(UseLog::open(&data_dir, &run)?);
    say(format!("run {run}"));

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start the runtime: {e}"))?;
    let result = runtime.block_on(listen(&world_dir, &data_dir, handle, log.clone()));
    // Dropping the runtime's tasks drops every world handle, so the world loop
    // finishes the commands already queued (each logged before it was
    // queued), saves the clock and stops. A reload blocked in the loader is
    // not waited for.
    runtime.shutdown_timeout(Duration::from_secs(1));
    let joined = world_loop.join();
    let _ = log.stop();
    result?;
    joined.map_err(|_| "the world loop panicked".to_string())
}

/// Makes the data directory owner-only if it is missing, and refuses one that
/// is open to group or others.
fn prepare_data_dir(data: &Path) -> Result<(), String> {
    let shown = data.display();
    match fs::metadata(data) {
        Ok(m) if !m.is_dir() => Err(format!("{shown} is not a directory")),
        Ok(m) => {
            let mode = m.permissions().mode() & 0o777;
            if mode & 0o077 != 0 {
                return Err(format!(
                    "the data directory {shown} is open to group or others (mode {mode:04o}); run `chmod 700 {shown}` and start again"
                ));
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(data)
                .map_err(|e| format!("cannot create {shown}: {e}"))?;
            fs::set_permissions(data, fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("cannot set the mode of {shown}: {e}"))
        }
        Err(e) => Err(format!("cannot inspect {shown}: {e}")),
    }
}

async fn listen(
    world_dir: &Path,
    data_dir: &Path,
    world: WorldHandle,
    log: Arc<UseLog>,
) -> Result<(), String> {
    // Signal handlers go in before the socket exists, so that nobody who can
    // reach the door can see a server that SIGHUP would kill.
    let sig = |kind| signal(kind).map_err(|e| format!("cannot handle signals: {e}"));
    let mut hangup = sig(SignalKind::hangup())?;
    let mut terminate = sig(SignalKind::terminate())?;
    let mut interrupt = sig(SignalKind::interrupt())?;

    let listener = door::bind(data_dir)?;
    let socket = door::socket_path(data_dir);
    say(format!(
        "serving {} on {}",
        world_dir.display(),
        socket.display()
    ));

    // Reloads run one at a time in their own task, so the door keeps
    // accepting while a new snapshot is built. Signals that arrive during a
    // reload are coalesced into one more.
    let reloader = {
        let world = world.clone();
        let world_dir = world_dir.to_path_buf();
        tokio::spawn(async move {
            while hangup.recv().await.is_some() {
                reload(&world_dir, &world).await;
            }
        })
    };

    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    tokio::spawn(door::serve_connection(stream, world.clone(), log.clone()));
                }
                Err(e) => say(format!("accept failed: {e}")),
            },
            _ = terminate.recv() => break,
            _ = interrupt.recv() => break,
            // The world loop has stopped on its own: nothing is left to
            // serve, so stop with an error for whatever supervises the server.
            _ = world.closed() => {
                reloader.abort();
                let _ = fs::remove_file(&socket);
                return Err("the world loop stopped; shutting down".to_string());
            }
        }
    }
    reloader.abort();
    let _ = fs::remove_file(&socket);
    say("stopped");
    Ok(())
}

/// Re-reads the world directory and swaps the new snapshot in between two
/// commands (P8). On any error the old snapshot stays and the server keeps
/// serving it.
///
/// This reads whatever the directory holds now. Checking that the new content
/// is a fast-forward of the loaded commit belongs to the courier, which follows
/// `world`'s `main` and is not built yet; it is not done here.
async fn reload(world_dir: &Path, world: &WorldHandle) {
    say(format!("reloading {}", world_dir.display()));
    let dir = world_dir.to_path_buf();
    let loaded = match tokio::task::spawn_blocking(move || World::load(&dir)).await {
        Ok(loaded) => loaded,
        Err(e) => {
            say(format!(
                "reload refused: the loader failed ({e}); still serving the previous world"
            ));
            return;
        }
    };
    match loaded {
        Err(errors) => {
            say_problems("error", &errors);
            say(format!(
                "reload refused: {} error(s); still serving the previous world",
                errors.len()
            ));
        }
        Ok((snapshot, findings)) => {
            say_problems("finding", &findings);
            match world.swap(snapshot).await {
                Ok(notes) => {
                    for note in notes {
                        say(note);
                    }
                    say("reloaded");
                }
                Err(f) => say(format!(
                    "reload refused: {f}; still serving the previous world"
                )),
            }
        }
    }
}
