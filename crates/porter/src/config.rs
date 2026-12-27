//! The porter's configuration, read once at start (`downdelving-porter
//! --config <file>`; RFD 0019 M6).
//!
//! M6 puts the porter's configuration in `server`'s reviewed deployment
//! files (RFD 0008 I18); none exists yet, and the pull request that adds the
//! first adds its path to `.github/CODEOWNERS`, which makes it his to
//! review (RFD 0017 T6).
//!
//! ```toml
//! port = 8790                       # the loopback port (M10); 1024 or above
//! server_data = "/path/to/data"     # the server's data directory: the
//!                                   # allowlist snapshot and the socket
//! porter_data = "/path/to/porter"   # the porter's own: porter.log only (M7)
//! terms = "1"                       # the terms version in force (M13), as
//!                                   # AGENTS.md names it; a reviewer
//!                                   # checks the two agree, and that it is
//!                                   # the server's `porter.terms`
//! ```
//!
//! Every key not shown is an error, and the porter does not start. The two
//! directories must be apart, neither inside the other (M12): each must be
//! absolute with no `.` or `..` part, and when the file is read they are
//! compared again as the system resolves them (each one's deepest existing
//! ancestor made canonical, links followed), so no spelling and no link
//! can make them overlap. There is
//! deliberately no key for the address it listens on (M10: loopback alone),
//! for the PLC directory, or for anything a test changes.

use std::path::{Component, Path, PathBuf};

use toml::{Table, Value};

use crate::snapshot::is_terms_version;

/// What the configuration file says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub port: u16,
    pub server_data: PathBuf,
    pub porter_data: PathBuf,
    pub terms: String,
}

/// Parses a configuration file's text.
pub fn parse(text: &str) -> Result<Config, String> {
    let t: Table = text
        .parse()
        .map_err(|e| format!("the configuration is not TOML: {e}"))?;
    if let Some(k) = t
        .keys()
        .find(|k| !["port", "server_data", "porter_data", "terms"].contains(&k.as_str()))
    {
        return Err(format!("`{k}` is not a setting the porter knows"));
    }
    let port = match t.get("port").and_then(Value::as_integer) {
        Some(p) if (1024..=65535).contains(&p) => p as u16,
        _ => return Err("`port` must be a port from 1024 to 65535".into()),
    };
    let path = |key: &str| -> Result<PathBuf, String> {
        match t.get(key).and_then(Value::as_str) {
            Some(p)
                if Path::new(p).is_absolute()
                    && Path::new(p)
                        .components()
                        .all(|c| matches!(c, Component::RootDir | Component::Normal(_)))
                    && !p.split('/').any(|part| part == "." || part == "..") =>
            {
                Ok(PathBuf::from(p))
            }
            _ => Err(format!(
                "`{key}` must be an absolute path with no `.` or `..` part"
            )),
        }
    };
    let server_data = path("server_data")?;
    let porter_data = path("porter_data")?;
    apart(&server_data, &porter_data)?;
    let terms = match t.get("terms").and_then(Value::as_str) {
        Some(v) if is_terms_version(v) => v.to_string(),
        _ => return Err("`terms` must be a terms version, such as \"1\"".into()),
    };
    Ok(Config {
        port,
        server_data,
        porter_data,
        terms,
    })
}

fn apart(a: &Path, b: &Path) -> Result<(), String> {
    if a.starts_with(b) || b.starts_with(a) {
        return Err("`porter_data` and `server_data` must be apart (RFD 0019 M12)".into());
    }
    Ok(())
}

/// `path` as the system resolves it: its deepest existing ancestor made
/// canonical, and the rest, which does not exist yet, joined on.
fn resolved(path: &Path) -> Result<PathBuf, String> {
    let mut missing = Vec::new();
    let mut at = path;
    loop {
        match std::fs::canonicalize(at) {
            Ok(mut real) => {
                real.extend(missing.iter().rev());
                return Ok(real);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let (Some(parent), Some(name)) = (at.parent(), at.file_name()) else {
                    return Err(format!("cannot resolve {}", path.display()));
                };
                missing.push(name.to_os_string());
                at = parent;
            }
            Err(e) => return Err(format!("cannot resolve {}: {e}", path.display())),
        }
    }
}

/// Reads and parses the configuration file at `path`, and checks the two
/// directories apart as the system resolves them.
pub fn read(path: &Path) -> Result<Config, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read the configuration {}: {e}", path.display()))?;
    let config = parse(&text).map_err(|e| format!("configuration {}: {e}", path.display()))?;
    apart(
        &resolved(&config.server_data)?,
        &resolved(&config.porter_data)?,
    )
    .map_err(|e| format!("configuration {}: {e}", path.display()))?;
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str =
        "port = 8790\nserver_data = \"/d/server\"\nporter_data = \"/d/porter\"\nterms = \"1\"\n";

    #[test]
    fn a_good_configuration() {
        assert_eq!(
            parse(GOOD).unwrap(),
            Config {
                port: 8790,
                server_data: "/d/server".into(),
                porter_data: "/d/porter".into(),
                terms: "1".into(),
            }
        );
    }

    #[test]
    fn no_setting_names_an_address_or_anything_unknown() {
        for extra in [
            "address = \"0.0.0.0\"\n",
            "host = \"0.0.0.0\"\n",
            "listen = \"0.0.0.0:8790\"\n",
            "plc = \"https://example.com\"\n",
        ] {
            let err = parse(&format!("{GOOD}{extra}")).unwrap_err();
            assert!(err.contains("not a setting"), "{err}");
        }
    }

    #[test]
    fn each_setting_is_checked() {
        for bad in [
            GOOD.replace("8790", "80"),
            GOOD.replace("8790", "70000"),
            GOOD.replace("8790", "\"8790\""),
            GOOD.replace("/d/server", "relative"),
            GOOD.replace("/d/porter", "/d/server/porter"),
            GOOD.replace("/d/porter", "/d/x/../server"),
            GOOD.replace("/d/porter", "/d/./server/p"),
            GOOD.replace("/d/porter", "/d/server/.."),
            GOOD.replace("/d/server", "/d/porter/../server"),
            GOOD.replace("\"1\"", "\"one\""),
            GOOD.replace("terms = \"1\"\n", ""),
            "not toml".to_string(),
        ] {
            assert!(parse(&bad).is_err(), "{bad}");
        }
    }

    /// A link that makes one directory the other, or puts one inside the
    /// other, is caught when the file is read.
    #[test]
    fn a_link_cannot_make_the_directories_overlap() {
        let root =
            std::env::temp_dir().join(format!("ddp-config-{}", downdelving_scratch::process_tag()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("server")).unwrap();
        std::os::unix::fs::symlink(root.join("server"), root.join("alias")).unwrap();
        let write = |server: &str, porter: &str| {
            let file = root.join("porter.toml");
            std::fs::write(
                &file,
                format!(
                    "port = 8790\nserver_data = \"{}\"\nporter_data = \"{}\"\nterms = \"1\"\n",
                    root.join(server).display(),
                    root.join(porter).display()
                ),
            )
            .unwrap();
            read(&file)
        };
        assert!(write("server", "porter").is_ok());
        assert!(
            write("server", "alias/porter").is_err(),
            "inside, by a link"
        );
        assert!(write("alias", "server").is_err(), "the same, by a link");
        assert!(write("server/x", "alias").is_err(), "the other way round");
        let _ = std::fs::remove_dir_all(&root);
    }
}
