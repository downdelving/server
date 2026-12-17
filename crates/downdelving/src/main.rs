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
//! downdelving pass issue --config <f> --data <d> --pass-dir <p> --label <l> [--hours N]
//! downdelving pass withdraw --config <f> --data <d> --label <l>
//!                                                a served world's project passes (`host`)
//! downdelving recover --config <f> --data <d> --pass-dir <p> --copy-dir <t>
//!                                                after an unclean end (RFD 0040 C2; `host`)
//! downdelving stop [--pid <n>]                   SIGTERM to the server, process 1 by default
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
mod host;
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
                                                 pass in that file (mode 0600)
  downdelving pass issue --config <file> --data <dir> --pass-dir <dir> --label <label> [--hours <n>]
                                                 a new pass for a project account of K7's setting,
                                                 in <pass-dir>/<label>.pass; takes effect at restart
  downdelving pass withdraw --config <file> --data <dir> --label <label>
                                                 withdraw that account's pass; revoked at restart
  downdelving recover --config <file> --data <dir> --pass-dir <dir> --copy-dir <dir>
                                                 after an unclean end: check the ledger opens, run
                                                 integrity_check on a copy of the store, rotate the
                                                 project passes, and let a held server reopen
                                                 (RFD 0040 C2)
  downdelving stop [--pid <n>]                   SIGTERM to the server (process 1 by default, as in
                                                 its container): a clean stop, and the host restarts it";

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
    PassIssue {
        config: PathBuf,
        data: PathBuf,
        pass_dir: PathBuf,
        label: String,
        hours: Option<u64>,
    },
    PassWithdraw {
        config: PathBuf,
        data: PathBuf,
        label: String,
    },
    Recover {
        config: PathBuf,
        data: PathBuf,
        pass_dir: PathBuf,
        copy_dir: PathBuf,
    },
    Stop {
        pid: u32,
    },
    Help,
}

/// A flag's value as text or a number.
fn text(p: PathBuf, flag: &str) -> Result<String, String> {
    p.into_os_string()
        .into_string()
        .map_err(|_| format!("{flag} is not text"))
}

fn number<T: std::str::FromStr>(p: PathBuf, flag: &str) -> Result<T, String> {
    text(p, flag)?
        .parse()
        .map_err(|_| format!("{flag} must be a whole number"))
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
        "pass" => match rest.split_first() {
            Some((mode, rest)) if mode == "issue" => {
                let (r, o) = flags_optional(
                    rest,
                    &["--config", "--data", "--pass-dir", "--label"],
                    &["--hours"],
                )?;
                let mut r = r.into_iter();
                let (config, data, pass_dir) = (
                    r.next().unwrap_or_default(),
                    r.next().unwrap_or_default(),
                    r.next().unwrap_or_default(),
                );
                Ok(Cmd::PassIssue {
                    config,
                    data,
                    pass_dir,
                    label: text(r.next().unwrap_or_default(), "--label")?,
                    hours: o
                        .into_iter()
                        .next()
                        .flatten()
                        .map(|h| number(h, "--hours"))
                        .transpose()?,
                })
            }
            Some((mode, rest)) if mode == "withdraw" => {
                let (r, _) = flags_optional(rest, &["--config", "--data", "--label"], &[])?;
                let mut r = r.into_iter();
                let (config, data) = (r.next().unwrap_or_default(), r.next().unwrap_or_default());
                Ok(Cmd::PassWithdraw {
                    config,
                    data,
                    label: text(r.next().unwrap_or_default(), "--label")?,
                })
            }
            _ => Err("pass takes `issue` or `withdraw`".into()),
        },
        "recover" => {
            let (r, _) = flags_optional(
                rest,
                &["--config", "--data", "--pass-dir", "--copy-dir"],
                &[],
            )?;
            let mut r = r.into_iter();
            Ok(Cmd::Recover {
                config: r.next().unwrap_or_default(),
                data: r.next().unwrap_or_default(),
                pass_dir: r.next().unwrap_or_default(),
                copy_dir: r.next().unwrap_or_default(),
            })
        }
        "stop" => {
            let (_, o) = flags_optional(rest, &[], &["--pid"])?;
            Ok(Cmd::Stop {
                pid: match o.into_iter().next().flatten() {
                    Some(p) => number(p, "--pid")?,
                    None => 1,
                },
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
        Cmd::PassIssue {
            config,
            data,
            pass_dir,
            label,
            hours,
        } => host::pass_issue(&config, &data, &pass_dir, &label, hours).map(|m| println!("{m}")),
        Cmd::PassWithdraw {
            config,
            data,
            label,
        } => host::pass_withdraw(&config, &data, &label).map(|m| println!("{m}")),
        Cmd::Recover {
            config,
            data,
            pass_dir,
            copy_dir,
        } => host::recover(&config, &data, &pass_dir, &copy_dir).map(|m| println!("{m}")),
        Cmd::Stop { pid } => host::stop(pid).map(|m| println!("{m}")),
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
    fn parses_the_unattended_host_s_commands() {
        assert!(matches!(
            parse(&args("pass issue --label a --config c --data d --pass-dir p")),
            Ok(Cmd::PassIssue { label, hours: None, .. }) if label == "a"
        ));
        assert!(matches!(
            parse(&args("pass issue --config c --data d --pass-dir p --label b --hours 3")),
            Ok(Cmd::PassIssue { label, hours: Some(3), .. }) if label == "b"
        ));
        assert!(matches!(
            parse(&args("pass withdraw --config c --data d --label a")),
            Ok(Cmd::PassWithdraw { label, .. }) if label == "a"
        ));
        assert!(matches!(
            parse(&args("recover --config c --data d --pass-dir p --copy-dir t")),
            Ok(Cmd::Recover { copy_dir, .. }) if copy_dir.as_os_str() == "t"
        ));
        assert!(matches!(parse(&args("stop")), Ok(Cmd::Stop { pid: 1 })));
        assert!(matches!(
            parse(&args("stop --pid 42")),
            Ok(Cmd::Stop { pid: 42 })
        ));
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
            "pass",
            "pass issue --config c --data d --pass-dir p",
            "pass issue --config c --data d --pass-dir p --label a --hours x",
            "pass issue --config c --data d --pass-dir p --label a --pass ddpass1_x",
            "pass withdraw --config c --data d",
            "pass rotate --config c --data d --label a",
            "recover --config c --data d --pass-dir p",
            "stop --pid x",
            "stop 1",
        ] {
            assert!(parse(&args(bad)).is_err(), "{bad}");
        }
    }
}
