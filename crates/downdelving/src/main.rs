//! The Downdelving world server, one binary (RFD 0006, P1).
//!
//! ```text
//! downdelving serve --world <dir> --data <dir> [--config <file>] [--test-instance]
//!                                                run the world; with --test-instance, a
//!                                                scratch test instance (branch only, RFD 0023)
//! downdelving check <world-dir>                  validate a world tree
//! downdelving doors                              print every door this build exposes
//! downdelving connect --data <dir>               MCP on stdin/stdout, relayed to the door
//! downdelving connect --data <dir> --pass-file <file>
//!                                                the same, to the MCP front door, the pass
//!                                                read from the file (branch only, RFD 0012 W5)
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
mod project_passes;
mod serve;
mod test_instance;
#[cfg(test)]
mod test_support;
mod uselog;

use std::path::PathBuf;
use std::process::ExitCode;

use downdelving_content::check;

const USAGE: &str = "usage:
  downdelving serve --world <dir> --data <dir> [--config <file>] [--test-instance]
                                                 run the world; SIGHUP reloads the world directory;
                                                 with --test-instance, create or reopen a scratch
                                                 test instance (RFD 0023 U2)
  downdelving check <world-dir>                  validate a world tree; exits 1 on any error
  downdelving doors                              print every door this build exposes
  downdelving connect --data <dir> [--pass-file <file>]
                                                 speak MCP on stdin/stdout, relayed to the server's door;
                                                 with --pass-file, to the MCP front door, presenting the
                                                 pass in that file (mode 0600)";

enum Cmd {
    Serve {
        world: PathBuf,
        data: PathBuf,
        config: Option<PathBuf>,
        /// `--test-instance`: start a scratch test instance, or reopen one
        /// (RFD 0023 U2). Plain `serve` refuses one.
        test_instance: bool,
    },
    Check {
        world: PathBuf,
    },
    Doors,
    Connect {
        data: PathBuf,
        /// The file holding the pass, for the MCP front door (RFD 0012 W5).
        /// The pass itself is never an argument.
        pass_file: Option<PathBuf>,
    },
    Help,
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
            const VALUED: [&str; 3] = ["--world", "--data", "--config"];
            // `--test-instance` is the one flag with no value, which
            // `flags_any` does not take: it is taken out here, once, where
            // it stands as a flag and not as another flag's value.
            let mut test_instance = false;
            let mut valued = Vec::with_capacity(rest.len());
            let mut it = rest.iter();
            while let Some(arg) = it.next() {
                if arg == "--test-instance" {
                    if test_instance {
                        return Err("--test-instance given twice".into());
                    }
                    test_instance = true;
                    continue;
                }
                valued.push(arg.clone());
                if VALUED.contains(&arg.as_str())
                    && let Some(value) = it.next()
                {
                    valued.push(value.clone());
                }
            }
            let (required, optional) = flags_optional(&valued, &VALUED[..2], &VALUED[2..])?;
            let mut v = required.into_iter();
            Ok(Cmd::Serve {
                world: v.next().unwrap_or_default(),
                data: v.next().unwrap_or_default(),
                config: optional.into_iter().next().flatten(),
                test_instance,
            })
        }
        "check" => match rest {
            [world] if !world.starts_with('-') => Ok(Cmd::Check {
                world: PathBuf::from(world),
            }),
            _ => Err("check takes one argument, the world directory".to_string()),
        },
        "doors" if rest.is_empty() => Ok(Cmd::Doors),
        "connect" => {
            let (mut required, optional) = flags_optional(rest, &["--data"], &["--pass-file"])?;
            Ok(Cmd::Connect {
                data: required.remove(0),
                pass_file: optional.into_iter().next().flatten(),
            })
        }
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
            test_instance,
        } => match config.as_deref().map(config::read).transpose() {
            Ok(config) => serve::run(world, data, config.unwrap_or_default(), test_instance),
            Err(e) => Err(e),
        },
        Cmd::Connect { data, pass_file } => connect::run(&data, pass_file.as_deref()),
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
    fn serve_takes_test_instance_once_and_bare() {
        // RFD 0023 U2: `--test-instance` takes no value.
        for given in [
            "serve --world w --data d --test-instance",
            "serve --test-instance --world w --data d",
            "serve --world w --test-instance --data d --config c",
        ] {
            assert!(
                matches!(
                    parse(&args(given)),
                    Ok(Cmd::Serve { world, data, test_instance: true, .. })
                        if world.as_os_str() == "w" && data.as_os_str() == "d"
                ),
                "{given}"
            );
        }
        assert!(matches!(
            parse(&args("serve --world w --data d")),
            Ok(Cmd::Serve {
                test_instance: false,
                ..
            })
        ));
        // A flag's value is a value, even one spelt like the flag.
        assert!(matches!(
            parse(&args("serve --world w --data --test-instance")),
            Ok(Cmd::Serve { data, test_instance: false, .. }) if data.as_os_str() == "--test-instance"
        ));
        for bad in [
            "serve --world w --data d --test-instance --test-instance",
            "serve --world w --data d --test-instance=x",
            "serve --world w --data d --test-instance x",
            "serve --world w --test-instance",
            "connect --data d --test-instance",
            "doors --test-instance",
            "check --test-instance",
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn parses_commands() {
        assert!(matches!(
            parse(&args("serve --data d --world w")),
            Ok(Cmd::Serve { world, data, config: None, test_instance: false }) if world.as_os_str() == "w" && data.as_os_str() == "d"
        ));
        assert!(matches!(
            parse(&args("serve --config c --data d --world w")),
            Ok(Cmd::Serve { config: Some(c), .. }) if c.as_os_str() == "c"
        ));
        assert!(matches!(parse(&args("check w")), Ok(Cmd::Check { .. })));
        assert!(matches!(parse(&args("doors")), Ok(Cmd::Doors)));
        assert!(matches!(
            parse(&args("connect --data d")),
            Ok(Cmd::Connect {
                pass_file: None,
                ..
            })
        ));
        assert!(matches!(
            parse(&args("connect --pass-file p --data d")),
            Ok(Cmd::Connect { data, pass_file: Some(p) }) if data.as_os_str() == "d" && p.as_os_str() == "p"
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
            "connect --pass-file p",
            "connect --data d --pass-file",
            "connect --data d --pass-file p --pass-file q",
            "connect --data d --pass ddpass1_x",
            "listen",
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad}");
        }
    }
}
