//! The Downdelving world server, one binary (RFD 0006, P1).
//!
//! ```text
//! downdelving serve --world <dir> --data <dir> [--config <file>]
//!                                                run the world
//! downdelving check <world-dir>                  validate a world tree
//! downdelving doors                              print every door this build exposes
//! downdelving connect --data <dir>               MCP on stdin/stdout, relayed to the door
//! ```
//!
//! What stays out of this process (P3): git and GitHub, model calls and
//! anything that spends money, identity providers. It makes no network
//! connection of any kind. The configuration file (`crate::config`) is read
//! once at start; without it, the ledger, the porter's interface and, on the
//! branch that carries it, the MCP front door (RFD 0012 W2) are off.

mod allowlist;
mod config;
mod connect;
mod door;
mod doors;
mod front;
mod interface;
mod mcp;
mod serve;
mod uselog;

use std::path::PathBuf;
use std::process::ExitCode;

use downdelving_content::check;

const USAGE: &str = "usage:
  downdelving serve --world <dir> --data <dir> [--config <file>]
                                                 run the world; SIGHUP reloads the world directory
  downdelving check <world-dir>                  validate a world tree; exits 1 on any error
  downdelving doors                              print every door this build exposes
  downdelving connect --data <dir>               speak MCP on stdin/stdout, relayed to the server's door";

enum Cmd {
    Serve {
        world: PathBuf,
        data: PathBuf,
        config: Option<PathBuf>,
    },
    Check {
        world: PathBuf,
    },
    Doors,
    Connect {
        data: PathBuf,
    },
    Help,
}

/// Reads `--name <value>` flags; every flag in `names` is required, once.
fn flags(args: &[String], names: &[&str]) -> Result<Vec<PathBuf>, String> {
    flags_optional(args, names, &[]).map(|(required, _)| required)
}

/// Reads `--name <value>` flags: each in `names` is required, once; each in
/// `optional` may be given once.
#[allow(clippy::type_complexity)]
fn flags_optional(
    args: &[String],
    names: &[&str],
    optional: &[&str],
) -> Result<(Vec<PathBuf>, Vec<Option<PathBuf>>), String> {
    let all: Vec<&str> = names.iter().chain(optional).copied().collect();
    let mut found = flags_any(args, &all)?;
    let rest = found.split_off(names.len());
    let required = found
        .into_iter()
        .zip(names)
        .map(|(v, n)| v.ok_or(format!("{n} is required")))
        .collect::<Result<_, _>>()?;
    Ok((required, rest))
}

/// Reads `--name <value>` flags among `names`, each at most once.
fn flags_any(args: &[String], names: &[&str]) -> Result<Vec<Option<PathBuf>>, String> {
    let mut found: Vec<Option<PathBuf>> = vec![None; names.len()];
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let Some(i) = names.iter().position(|n| *n == arg) else {
            return Err(format!("unexpected argument `{arg}`"));
        };
        let value = it.next().ok_or(format!("{arg} needs a value"))?;
        if found[i].replace(PathBuf::from(value)).is_some() {
            return Err(format!("{arg} given twice"));
        }
    }
    Ok(found)
}

fn parse(args: &[String]) -> Result<Cmd, String> {
    let (cmd, rest) = args.split_first().ok_or("no command given")?;
    match cmd.as_str() {
        "serve" => {
            let (required, optional) = flags_optional(rest, &["--world", "--data"], &["--config"])?;
            let mut v = required.into_iter();
            Ok(Cmd::Serve {
                world: v.next().unwrap_or_default(),
                data: v.next().unwrap_or_default(),
                config: optional.into_iter().next().flatten(),
            })
        }
        "check" => match rest {
            [world] if !world.starts_with('-') => Ok(Cmd::Check {
                world: PathBuf::from(world),
            }),
            _ => Err("check takes one argument, the world directory".to_string()),
        },
        "doors" if rest.is_empty() => Ok(Cmd::Doors),
        "connect" => Ok(Cmd::Connect {
            data: flags(rest, &["--data"])?.remove(0),
        }),
        "help" | "--help" | "-h" => Ok(Cmd::Help),
        other => Err(format!("unknown command `{other}`")),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    ExitCode::from(cli(&args))
}

/// Runs the command `args` names, and returns the process's exit status.
fn cli(args: &[String]) -> u8 {
    let cmd = match parse(args) {
        Ok(cmd) => cmd,
        Err(e) => {
            eprintln!("downdelving: {e}\n{USAGE}");
            return 2;
        }
    };
    let result = match cmd {
        Cmd::Help => {
            println!("{USAGE}");
            Ok(())
        }
        Cmd::Doors => {
            print!("{}", doors::table());
            Ok(())
        }
        Cmd::Check { world } => return run_check(&world),
        Cmd::Serve {
            world,
            data,
            config,
        } => match config.as_deref().map(config::read).transpose() {
            Ok(config) => serve::run(world, data, config.unwrap_or_default()),
            Err(e) => Err(e),
        },
        Cmd::Connect { data } => connect::run(&data),
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("downdelving: {e}");
            1
        }
    }
}

/// Prints every error and finding, one per line, then a count. Exits 1 if
/// there is any error.
fn run_check(world: &std::path::Path) -> u8 {
    let report = check(world);
    for p in &report.errors {
        println!("error: {p}");
    }
    for p in &report.findings {
        println!("finding: {p}");
    }
    println!(
        "check: {} error(s), {} finding(s)",
        report.errors.len(),
        report.findings.len()
    );
    u8::from(!report.errors.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn parses_commands() {
        assert!(matches!(
            parse(&args("serve --data d --world w")),
            Ok(Cmd::Serve { world, data, config: None }) if world.as_os_str() == "w" && data.as_os_str() == "d"
        ));
        assert!(matches!(
            parse(&args("serve --config c --data d --world w")),
            Ok(Cmd::Serve { config: Some(c), .. }) if c.as_os_str() == "c"
        ));
        assert!(matches!(parse(&args("check w")), Ok(Cmd::Check { .. })));
        assert!(matches!(parse(&args("doors")), Ok(Cmd::Doors)));
        assert!(matches!(
            parse(&args("connect --data d")),
            Ok(Cmd::Connect { .. })
        ));
        for bad in [
            "",
            "serve --world w",
            "serve --world w --data d --data e",
            "serve --world w --data d --port 80",
            "serve --world w --data d --config",
            "serve --world w --data d --config a --config b",
            "serve --world w --config c",
            "check",
            "check a b",
            "doors x",
            "connect",
            "listen",
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad}");
        }
    }
}
