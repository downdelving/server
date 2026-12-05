//! `serve`: load the world, open the store, start the world loop, open the
//! door, and reload on SIGHUP.
//!
//! The data directory holds everything the server writes: `live.sqlite` (live
//! state), `use.log` (the door's use log) and `door/world.sock`. It is created
//! if missing, owner-only.

use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use downdelving_content::{Problem, World};
use downdelving_core::WorldHandle;
use downdelving_store::SqliteStore;
use tokio::signal::unix::{SignalKind, signal};

use crate::door;
use crate::uselog::UseLog;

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

    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&data_dir)
        .map_err(|e| format!("cannot create {}: {e}", data_dir.display()))?;

    let store = SqliteStore::open(&data_dir.join(STORE_FILE)).map_err(|e| e.to_string())?;
    let (handle, world_loop, notes) =
        downdelving_core::start(world, Box::new(store)).map_err(|e| e.to_string())?;
    for note in notes {
        say(note);
    }

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start the runtime: {e}"))?;
    let result = runtime.block_on(listen(&world_dir, &data_dir, handle));
    // Every handle is gone once `listen` returns and the runtime's tasks are
    // dropped, so the world loop finishes the command it is on and stops.
    drop(runtime);
    let _ = world_loop.join();
    result
}

async fn listen(world_dir: &Path, data_dir: &Path, world: WorldHandle) -> Result<(), String> {
    // Signal handlers go in before the socket exists, so that nobody who can
    // reach the door can see a server that SIGHUP would kill.
    let sig = |kind| signal(kind).map_err(|e| format!("cannot handle signals: {e}"));
    let mut hangup = sig(SignalKind::hangup())?;
    let mut terminate = sig(SignalKind::terminate())?;
    let mut interrupt = sig(SignalKind::interrupt())?;

    let log =
        Arc::new(UseLog::open(data_dir).map_err(|e| format!("cannot open the use log: {e}"))?);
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
