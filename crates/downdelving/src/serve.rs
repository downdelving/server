//! `serve`: load the world, open the store, start the world loop, open the
//! door, and reload on SIGHUP.
//!
//! The data directory holds everything the server writes: `live.sqlite` (live
//! state), `use.log` (the door's use log) and `door/world.sock`; and, when the
//! configuration turns them on (`crate::config`), `ledger`, the ledger's
//! first copy (RFD 0006 P32), and `porter/`, the porter's interface's socket
//! and log (RFD 0019 M11). It also holds `allowlist/`, the allowlist
//! snapshot, which the server reads and never writes (M12). It is created
//! owner-only (0700) if missing. One that already exists must not be open to
//! group or others, or the server refuses to start; while it runs, the use
//! log checks it again before every record (see [`crate::uselog`]). Every
//! file in it is mode 0600.
//!
//! A clean stop (SIGTERM or SIGINT): the door stops accepting, each
//! connection stops reading, calls already handed to the world are finished
//! and their outcomes recorded, sessions are closed and recorded closed, and
//! only then does the world loop stop and `stop` go in the log. Connections
//! are given [`DRAIN`] for that; whatever is still open after it is named in
//! the `stop` record. If the world loop stops on its own (a panic), the
//! server does the same and exits non-zero.
//!
//! *The front door* (RFD 0012 W2, W5; `crate::front`; admitted by RFD 0022)
//! is bound only when the configuration says `[mcp] door =
//! true`, on plain `serve` only with RFD 0025 K7's setting on too (RFD 0022
//! S5), and then the milestone's door is not: one run serves one door,
//! so a back-door session never plays a character a front-door session
//! holds (W8; RFD 0011 Z10; plan section 3). Its socket is `mcp/mcp.sock`
//! and its log `door.log`. The policy the configuration names (RFD 0009
//! Y1) is read before anything listens, and one that cannot be read keeps
//! the server shut.
//!
//! *A served world's project accounts* (RFD 0022 S6; RFD 0025 K7, Z17,
//! Z18; `crate::project_passes`). With K7's setting on, plain `serve` reads
//! `<data>/project-passes.toml` before anything is changed, refusing it in
//! its form; then, after the ledger is replayed and before the store is
//! opened or anything listens, it checks every declaration by its own
//! clock, refuses a terms version other than the accounts' own, creates
//! the accounts K7 names that are missing, and settles their passes. With
//! it off, at every start, it revokes every project pass, and does not read
//! the pass file: RFD 0025 K7 says "at that start", which binds over RFD
//! 0022 S6's "every start that opens the ledger" (the S7.3 rulings; server
//! issue #76, B1). So a start with no `[ledger]` on a data directory
//! holding a ledger or a pass file, which could revoke nothing, is refused,
//! naming the off switch that works (`test_instance::K7_OFF_NO_LEDGER`).
//! K7 is refused with the porter's interface and with `--test-instance`
//! (Q4; `crate::config`).
//!
//! *Scratch test instances* (RFD 0023 U2; `crate::test_instance`). Before
//! anything in the data directory, either ledger copy or the store is
//! created or changed, `serve` decides from what it finds. Plain `serve`
//! refuses a marked ledger (configured or not), a marked store and any
//! declared project account. `serve --test-instance` makes a new instance
//! at a path that does not exist, writing its genesis durably before
//! anything else, or reopens a marked one, and refuses everything else by
//! name. On such an instance the MCP front door accepts project passes,
//! issued here at start from the instance's own file, which RFD 0023's
//! change to RFD 0008 I14 says does not make it a back door there (see
//! `crate::front`). The door's row and `doors`'s output are unchanged (J4).
//!
//! *The ledger* is opened and replayed at start when the configuration names
//! its second copy, before the store is opened and before anything listens. If
//! it cannot be shown whole, or its records cannot be read with certainty,
//! the server exits non-zero with nothing listening (A6; server issues #12
//! and #14). When no second copy is configured, a ledger found in the data
//! directory is still read, before anything is changed and without being
//! opened or locked (nothing relies on its being checked under a lock): one
//! that is not whole or holds a kind this server does not know keeps the
//! server shut, and so, for K7's sake (above), does any other. A scratch test instance's marked ledger (RFD 0023 U2),
//! configured or not, keeps plain `serve` shut by name (J1). Only the porter's
//! interface writes to the ledger so far, and the interface needs it. The
//! ledger is one chained file with one writer, held by the run's one
//! `Enrolment` behind one lock
//! ([`interface::SharedEnrolment`]), which the interface holds and a front
//! door will hold too (RFD 0012 W7, W12); when the world loop
//! comes to write P32's other records (deaths, crossings, redactions), either
//! the loop owns the ledger and the interface goes through it, or both take
//! one lock (RFD 0006 A1). That is for the step that adds those records.

use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use downdelving_content::{Problem, World};
use downdelving_core::WorldHandle;
use downdelving_core::policy::Policy;
use downdelving_store::SqliteStore;
use downdelving_store::enrolment::Enrolment;
use downdelving_store::ledger;
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::watch;
use tokio::task::JoinSet;

use crate::config::Config;
use crate::door;
use crate::doors::{MCP_FRONT_DOOR, MILESTONE_SOCKET_DOOR, PORTER_INTERFACE};
use crate::front::{self, DoorLog, Front};
use crate::host;
use crate::interface::{self, Handler, InterfaceLog, Shared, SharedEnrolment};
use crate::project_passes;
use crate::test_instance;
use crate::uselog::{UseLog, sync_dir, utc_timestamp};

/// The live state store's file name in the data directory.
pub const STORE_FILE: &str = "live.sqlite";

/// The ledger's first copy's file name in the data directory (P32).
pub const LEDGER_FILE: &str = "ledger";

/// The porter's interface, ready to bind: the replayed ledger, shared, and
/// the terms version in force.
struct PorterInterface {
    enrolment: SharedEnrolment,
    terms: String,
}

/// The front door, ready to bind: the shared live-pass table, the terms
/// version in force, and the gate set: the project accounts it may open a
/// session for (RFD 0022 Q4, S6; `crate::project_passes::gate`). Every
/// start that binds the door sets it, plain `serve` from the pass file and
/// `--test-instance` from the instance's own file.
struct FrontDoor {
    enrolment: SharedEnrolment,
    terms: String,
    project_only: Option<project_passes::Gate>,
}

/// How long connections are given, at a stop, to finish the calls already
/// handed to the world and record them.
pub const DRAIN: Duration = Duration::from_secs(5);

fn say(msg: impl AsRef<str>) {
    eprintln!("downdelving: {}", msg.as_ref());
}

fn say_problems(kind: &str, problems: &[Problem]) {
    for p in problems {
        say(format!("{kind}: {p}"));
    }
}

pub fn run(
    world_dir: PathBuf,
    data_dir: PathBuf,
    config: Config,
    test_instance: bool,
) -> Result<(), String> {
    // A scratch-instance profile (`[test_instance] profile = true`, RFD
    // 0023 U8) is never plain `serve`'s, whatever the data directory holds:
    // refused first, before anything is read, made or bound (J1).
    if config.test_instance_only && !test_instance {
        return Err(test_instance::PROFILE_PLAIN.into());
    }
    let (world, findings) = World::load(&world_dir).map_err(|errors| {
        say_problems("error", &errors);
        format!(
            "the world at {} has {} error(s) and cannot load",
            world_dir.display(),
            errors.len()
        )
    })?;
    say_problems("finding", &findings);

    // The policy (RFD 0009 Y1), read once, before anything is opened or
    // listens: one that cannot be read would allow nothing (Y17 item 4), so
    // the server stays shut.
    let policy = match &config.policy {
        None => None,
        Some(path) => Some(
            Policy::load(path)
                .map_err(|e| format!("{e}; the server stays shut (RFD 0009 Y1, Y17)"))?,
        ),
    };

    // RFD 0040 C2: on a host that restarts the server by itself, a start
    // after an unclean end holds, opening and binding nothing, until a
    // session has run `downdelving recover` (`crate::host`). Before
    // `decide`, so the pass file read below is the one `recover` rotated.
    if config.unattended
        && let Some(end) = host::unclean_end(&data_dir)?
        && !host::is_recovered(&data_dir, &end)?
        && !host::hold(&data_dir, &end)?
    {
        return Ok(());
    }

    // Decided before anything is created or changed: whether this start
    // may go on, plain or as a scratch test instance (RFD 0023 U2; see
    // `crate::test_instance`). With no `[ledger]`, a ledger left in the
    // data directory is still checked, changing nothing: a marked one, or
    // any this server cannot read with certainty, keeps the server shut
    // (J1; A6). With `[ledger]`, both copies are looked at and held, and
    // opened only below. The server's own clock (RFD 0019 M14) is read
    // first, for a test instance's records and a served world's declared
    // passes, whose `not_after` `decide` checks before anything is made.
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "the clock is before 1970; the server stays shut".to_string())?
        .as_secs();
    let start = test_instance::decide(&data_dir, &config, test_instance, now)?;

    // A new test instance makes its own data directory, refusing one that
    // appeared since `decide` looked (`test_instance::begin`).
    if !matches!(start, test_instance::Start::New { .. }) {
        prepare_data_dir(&data_dir)?;
    }

    // The ledger, if configured, before the store and before anything
    // listens (A6). It comes first so that a ledger that keeps the server
    // shut leaves the data directory as it was found: it was looked at
    // above, and `ledger::open` changes nothing until it knows the ledger
    // opens. Its copies' locks stop a second server here, before it
    // touches the store. A test instance's store is opened with it.
    let (enrolment, store, gate) = match start {
        test_instance::Start::Plain { looked, declared } => {
            let opened = match (looked, &config.ledger_second) {
                (Some(looked), _) => Some((*looked).open()),
                (None, Some(second)) => Some(ledger::open(&data_dir.join(LEDGER_FILE), second)),
                (None, None) => None,
            };
            let enrolment = match opened {
                None => None,
                Some(opened) => {
                    let opened = opened.map_err(|e| {
                        format!("the ledger cannot be opened, so the server stays shut: {e}")
                    })?;
                    for note in &opened.notes {
                        say(format!("ledger: {note}"));
                    }
                    let entries = opened.entries.len();
                    let enrolment =
                        Enrolment::start(opened.ledger, &opened.entries, now).map_err(|e| {
                            format!("the ledger cannot be replayed, so the server stays shut: {e}")
                        })?;
                    // Looked at above already; replay says it again.
                    if enrolment.instance().is_some() {
                        return Err(test_instance::MARKED_PLAIN.into());
                    }
                    say(format!("ledger: {entries} entries replayed"));
                    Some(enrolment)
                }
            };
            // RFD 0025 K7, before the store is opened and before anything
            // listens: on, the project accounts are made and their passes
            // settled from the pass file; off, every project pass is
            // revoked, whatever the pass file says (RFD 0022 S6). One or
            // the other runs at every start that opens a ledger, and
            // `decide` refuses a start that opens none where a ledger or
            // a pass file is (RFD 0025 K7; the S7.3 rulings).
            let mut enrolment = enrolment;
            let gate = match (&mut enrolment, &config.project_accounts, declared) {
                (Some(enrolment), Some(k7), Some(declared)) => {
                    // The configuration refuses K7 without the terms.
                    let terms = config
                        .terms
                        .as_deref()
                        .ok_or("RFD 0025 K7's setting needs `porter.terms`")?;
                    let (gate, line) = project_passes::start(enrolment, now, k7, &declared, terms)?;
                    say(line);
                    Some(gate)
                }
                // The configuration refuses K7 without the ledger.
                (None, Some(_), _) => return Err("RFD 0025 K7's setting needs the ledger".into()),
                (_, Some(_), None) => {
                    return Err("RFD 0025 K7's setting is on and the pass file was not read".into());
                }
                (Some(enrolment), None, _) => {
                    say(project_passes::revoke_all(enrolment, now)?);
                    None
                }
                // No ledger, and none in the data directory, nor a pass
                // file: `decide` refuses this start otherwise (K7).
                (None, None, _) => None,
            };
            // The store's lock comes before the use log and the socket, so
            // a second server on this data directory stops here if the
            // ledger did not stop it.
            let store = SqliteStore::open(&data_dir.join(STORE_FILE)).map_err(|e| e.to_string())?;
            (enrolment, store, gate)
        }
        test_instance::Start::New { root } => {
            let (enrolment, store, instance) = test_instance::begin(&data_dir, &root, now)?;
            say(format!(
                "a new scratch test instance, {instance}, is marked (RFD 0023 U2); it has no project accounts until its own file declares them"
            ));
            // No project account yet: the door opens no session.
            (Some(enrolment), store, Some(project_passes::Gate::new()))
        }
        test_instance::Start::Reopen(r) => {
            let (enrolment, store, line, gate) = test_instance::reopen(*r, &data_dir, now, say)?;
            say(line);
            (Some(enrolment), store, Some(gate))
        }
    };
    let store: Box<dyn downdelving_store::Store> = Box::new(store);
    #[cfg(test)]
    let store = tests::wrap_store(store);
    // One table, for the interface and the front door alike (M14).
    let enrolment = enrolment.map(interface::share);
    let porter = match (config.porter, &enrolment) {
        (Some(p), Some(enrolment)) => Some(PorterInterface {
            enrolment: enrolment.clone(),
            terms: p.terms,
        }),
        // The configuration refuses the interface without the ledger.
        (Some(_), None) => return Err("the porter's interface needs the ledger".into()),
        (None, _) => None,
    };
    let front = match (config.mcp, enrolment) {
        (Some(_), Some(_)) if gate.is_none() => {
            // `decide` refuses the door on plain `serve` without K7.
            return Err("the MCP front door needs RFD 0025 K7's setting on plain `serve`".into());
        }
        (Some(m), Some(enrolment)) => Some(FrontDoor {
            enrolment,
            terms: m.terms,
            project_only: gate,
        }),
        // The configuration refuses the front door without the ledger.
        (Some(_), None) => return Err("the MCP front door needs the ledger".into()),
        (None, _) => None,
    };
    // RFD 0036 BD8: the boards' switch, read once at start.
    let settings = downdelving_core::Settings {
        boards: config.boards,
    };
    if settings.boards {
        say("the boards are on ([boards] on = true)");
    }
    let (handle, world_loop, notes) =
        downdelving_core::start_configured(world, store, policy, settings)
            .map_err(|e| e.to_string())?;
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
    let result = runtime.block_on(listen(
        &world_dir,
        &data_dir,
        handle,
        log.clone(),
        porter,
        front,
    ));
    // Connections have finished, or been given up on after DRAIN. Dropping
    // the runtime's tasks drops every world handle, so the world loop
    // finishes any command still queued (each logged before it was queued),
    // saves the clock and stops. A reload blocked in the loader is not
    // waited for.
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
                .map_err(|e| format!("cannot set the mode of {shown}: {e}"))?;
            // The new directory's own entry must survive a crash, or the use
            // log in it could vanish with it.
            match data.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => sync_dir(parent),
                _ => sync_dir(Path::new(".")),
            }
            .map_err(|e| format!("cannot sync the directory holding {shown}: {e}"))
        }
        Err(e) => Err(format!("cannot inspect {shown}: {e}")),
    }
}

async fn listen(
    world_dir: &Path,
    data_dir: &Path,
    world: WorldHandle,
    log: Arc<UseLog>,
    porter: Option<PorterInterface>,
    front: Option<FrontDoor>,
) -> Result<(), String> {
    // Signal handlers go in before the socket exists, so that nobody who can
    // reach the door can see a server that SIGHUP would kill.
    let sig = |kind| signal(kind).map_err(|e| format!("cannot handle signals: {e}"));
    let mut hangup = sig(SignalKind::hangup())?;
    let mut terminate = sig(SignalKind::terminate())?;
    let mut interrupt = sig(SignalKind::interrupt())?;

    // The porter's interface, only when the setting turned it on (M11).
    // Bound before the door, so that once the door answers, the interface,
    // if on, is listening with its modes set.
    let porter = match porter {
        None => {
            say("the porter's interface is off");
            None
        }
        Some(p) => {
            let listener = door::bind_interface(data_dir, &PORTER_INTERFACE)?;
            let path = PORTER_INTERFACE.socket_path(data_dir);
            // The socket was made by this process, so its owner is the
            // server's own user, which std gives no other way to read.
            let own_uid = fs::metadata(&path)
                .map(|m| std::os::unix::fs::MetadataExt::uid(&m))
                .map_err(|e| format!("cannot inspect {}: {e}", path.display()))?;
            let shared = Arc::new(Shared::new(
                Handler::new(p.enrolment, data_dir, &p.terms),
                InterfaceLog::open(data_dir)?,
                own_uid,
            ));
            say(format!(
                "the porter's interface is on, at {}, terms version {}",
                path.display(),
                p.terms
            ));
            Some((listener, shared, path))
        }
    };

    // Each door is bound from its row in the table `doors` prints. One run
    // binds the milestone's door or the front door, never both (RFD 0012
    // W2; plan section 3): the milestone's door is not bound in a run that
    // turns the front door on.
    let (milestone, front) = match front {
        None => {
            let row = &MILESTONE_SOCKET_DOOR;
            let listener = door::bind(data_dir, row)?;
            let socket = row.socket_path(data_dir);
            say(format!(
                "serving {} on {}",
                world_dir.display(),
                socket.display()
            ));
            (Some((listener, socket)), None)
        }
        Some(f) => {
            let row = &MCP_FRONT_DOOR;
            let listener = door::bind(data_dir, row)?;
            let socket = row.socket_path(data_dir);
            let own_uid = fs::metadata(&socket)
                .map(|m| std::os::unix::fs::MetadataExt::uid(&m))
                .map_err(|e| format!("cannot inspect {}: {e}", socket.display()))?;
            let shared = Arc::new(Front::new(
                f.enrolment,
                DoorLog::open(data_dir)?,
                own_uid,
                &f.terms,
                front::Limits::default(),
                f.project_only,
            ));
            say(format!(
                "serving {} on {}, the MCP front door, for project accounts only ({} holding a declared pass), terms version {}; the milestone's door is not bound in this run",
                world_dir.display(),
                socket.display(),
                shared
                    .project_only
                    .as_ref()
                    .map_or(0, project_passes::Gate::len),
                shared.terms
            ));
            (None, Some((listener, shared, socket)))
        }
    };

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

    let (stop, stopping) = watch::channel(false);
    let mut connections = JoinSet::new();
    let died = loop {
        tokio::select! {
            accepted = async {
                match &milestone {
                    Some((l, _)) => l.accept().await,
                    None => std::future::pending().await,
                }
            } => match accepted {
                Ok((stream, _)) => {
                    connections.spawn(door::serve_connection(
                        &MILESTONE_SOCKET_DOOR,
                        stream,
                        world.clone(),
                        log.clone(),
                        stopping.clone(),
                    ));
                }
                Err(e) => say(format!("accept failed: {e}")),
            },
            accepted = async {
                match &front {
                    Some((l, _, _)) => l.accept().await,
                    None => std::future::pending().await,
                }
            } => match (accepted, &front) {
                (Ok((stream, _)), Some((_, shared, _))) => {
                    connections.spawn(front::serve_connection(
                        stream,
                        shared.clone(),
                        world.clone(),
                        stopping.clone(),
                    ));
                }
                (Err(e), _) => say(format!("the front door: accept failed: {e}")),
                (Ok(_), None) => {}
            },
            accepted = async {
                match &porter {
                    Some((l, _, _)) => l.accept().await,
                    None => std::future::pending().await,
                }
            } => match (accepted, &porter) {
                (Ok((stream, _)), Some((_, shared, _))) => {
                    connections.spawn(interface::serve_connection(
                        stream,
                        shared.clone(),
                        stopping.clone(),
                    ));
                }
                (Err(e), _) => say(format!("the porter's interface: accept failed: {e}")),
                (Ok(_), None) => {}
            },
            // Reap connections that have ended.
            Some(_) = connections.join_next(), if !connections.is_empty() => {}
            _ = terminate.recv() => break false,
            _ = interrupt.recv() => break false,
            // The world loop has stopped on its own: nothing is left to
            // serve, so stop with an error for whatever supervises the server.
            () = world.closed() => break true,
        }
    };
    reloader.abort();
    if let Some((l, socket)) = milestone {
        drop(l);
        let _ = fs::remove_file(socket);
    }
    if let Some((l, _, socket)) = front {
        drop(l);
        let _ = fs::remove_file(socket);
    }
    if let Some((l, _, path)) = porter {
        drop(l);
        let _ = fs::remove_file(path);
    }

    // Let every connection finish what the world has been handed, record it,
    // and close its session.
    let _ = stop.send(true);
    let drained = tokio::time::timeout(DRAIN, async {
        while connections.join_next().await.is_some() {}
    })
    .await
    .is_ok();
    if !drained {
        say(format!(
            "{} connection(s) did not finish within {}s of the stop; the use log's stop record names what they left open",
            connections.len(),
            DRAIN.as_secs()
        ));
    }
    if died {
        return Err("the world loop stopped; shutting down".to_string());
    }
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

#[cfg(test)]
mod tests {
    //! The server exiting non-zero when the world loop dies (issue 4). No
    //! input is known to make the real loop panic, so a test makes the store
    //! panic, through [`wrap_store`], which exists only in tests. The real
    //! binary is not built with it; instead this test binary runs itself as
    //! a child that calls the same entry point `main` does, and the parent
    //! drives it over the real socket.

    use super::*;
    use downdelving_store::{Change, LiveState, Store, StoreError};
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// In the child: the store panics on this commit (counting from 1), or
    /// never if 0.
    static PANIC_ON_COMMIT: AtomicUsize = AtomicUsize::new(0);

    struct Panicking {
        inner: Box<dyn Store>,
        commits: usize,
    }

    impl Store for Panicking {
        fn load(&mut self) -> Result<LiveState, StoreError> {
            self.inner.load()
        }
        fn commit(&mut self, change: &Change) -> Result<(), StoreError> {
            self.commits += 1;
            if self.commits == PANIC_ON_COMMIT.load(Ordering::SeqCst) {
                panic!("a test store panics on commit {}", self.commits);
            }
            self.inner.commit(change)
        }
    }

    pub fn wrap_store(inner: Box<dyn Store>) -> Box<dyn Store> {
        Box::new(Panicking { inner, commits: 0 })
    }

    const CHILD: &str = "DD_SERVE_CHILD";

    /// The child's part: runs `serve` as `main` would, and exits with its
    /// status. Does nothing in an ordinary test run.
    #[test]
    fn child_serve() {
        let Ok(args) = std::env::var(CHILD) else {
            return;
        };
        // The first commit is the one at start; the second is the first
        // `look`.
        PANIC_ON_COMMIT.store(2, Ordering::SeqCst);
        let args: Vec<String> = args.split('\n').map(String::from).collect();
        std::process::exit(i32::from(crate::cli(&args)));
    }

    #[test]
    fn the_server_exits_non_zero_when_the_world_loop_dies() {
        let root =
            std::env::temp_dir().join(format!("dd-dies-{}", downdelving_scratch::process_tag()));
        let _ = fs::remove_dir_all(&root);
        let world = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixture/world");
        let data = root.join("data");
        let args = format!(
            "serve\n--world\n{}\n--data\n{}",
            world.display(),
            data.display()
        );
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["serve::tests::child_serve", "--exact", "--nocapture"])
            .env(CHILD, args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let socket = door::socket_path(&data);
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        let mut stream = loop {
            if let Ok(s) = std::os::unix::net::UnixStream::connect(&socket) {
                break s;
            }
            assert!(std::time::Instant::now() < deadline, "no door");
            assert!(
                child.try_wait().unwrap().is_none(),
                "the child exited early"
            );
            std::thread::sleep(Duration::from_millis(50));
        };
        stream
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"look\"}}\n")
            .unwrap();
        let mut reply = String::new();
        let _ = BufReader::new(&stream).read_line(&mut reply);

        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if std::time::Instant::now() > deadline {
                let _ = child.kill();
                panic!("the server did not exit after its world loop died");
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut stderr = String::new();
        let _ = std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut stderr);
        let _ = fs::remove_dir_all(&root);
        assert_eq!(status.code(), Some(1), "{stderr}");
        assert!(stderr.contains("the world loop stopped"), "{stderr}");
        assert!(reply.contains("nothing changed"), "{reply}");
    }
}
