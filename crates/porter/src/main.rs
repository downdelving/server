//! `downdelving-porter --config <file>`: the porter (RFD 0019 M6).
//!
//! Reads its configuration once (`downdelving_porter::config`), sets no core
//! dumps (M7), opens its log, starts the sweeper that drops what has
//! expired even while no request comes (M7), and serves its pages on
//! `127.0.0.1:<port>` until it is stopped (M10). It takes no other argument and has no other
//! command.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{SystemTime, UNIX_EPOCH};

use downdelving_porter::fetch::Https;
use downdelving_porter::log::{Event, Log};
use downdelving_porter::oauth::PLC_DIRECTORY;
use downdelving_porter::porter::{Porter, SWEEP_EVERY, Settings, start_sweeper};
use downdelving_porter::{config, harden, serve};

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = match args.as_slice() {
        [flag, path] if flag == "--config" => path.clone(),
        _ => return Err("usage: downdelving-porter --config <file>".into()),
    };
    harden::no_core_dumps()?;
    let config = config::read(std::path::Path::new(&path))?;
    let log = Arc::new(Log::open(&config.porter_data, now())?);
    let fetch = Https::new()?;
    let listener = serve::bind(config.port)
        .map_err(|e| format!("cannot listen on 127.0.0.1:{}: {e}", config.port))?;
    let porter = Arc::new(Porter::new(
        Settings {
            port: config.port,
            server_data: config.server_data,
            terms: config.terms,
            plc: PLC_DIRECTORY.to_string(),
        },
        Box::new(fetch),
        log.clone(),
        Arc::new(now),
    ));
    start_sweeper(&porter, SWEEP_EVERY);
    log.write(now(), Event::Started { port: config.port });
    eprintln!(
        "downdelving-porter: serving http://127.0.0.1:{}/",
        config.port
    );
    serve::serve(listener, porter, Arc::new(AtomicBool::new(false)));
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("downdelving-porter: {e}");
        std::process::exit(1);
    }
}
