//! The door's use log (RFD 0006, P30; registry entry `milestone-socket-door`).
//!
//! Every tool call through the door is appended to `<data>/use.log` before its
//! reply is sent: one JSON object per line, with `time` (UTC, from the
//! machine's clock, for people reading the log; world time never reads it),
//! `session`, `tool`, `arguments`, `outcome` (`done`, `refused`, `failed` or
//! `invalid`) and, unless the outcome is `done`, `detail`. Calls that never
//! reach the world, such as one naming a tool that does not exist, are logged
//! too. The file is only ever appended to, and created owner-only.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

/// The use log's file name in the data directory.
pub const USE_LOG: &str = "use.log";

pub struct UseLog {
    file: Mutex<File>,
}

impl UseLog {
    pub fn open(data: &Path) -> io::Result<UseLog> {
        let file = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(0o600)
            .open(data.join(USE_LOG))?;
        Ok(UseLog {
            file: Mutex::new(file),
        })
    }

    /// Appends one entry and flushes it to disk.
    pub fn append(
        &self,
        session: u64,
        tool: &Value,
        arguments: &Value,
        outcome: &str,
        detail: Option<&str>,
    ) -> io::Result<()> {
        let mut entry = json!({
            "time": utc_timestamp(SystemTime::now()),
            "session": session,
            "tool": tool,
            "arguments": arguments,
            "outcome": outcome,
        });
        if let Some(detail) = detail {
            entry["detail"] = json!(detail);
        }
        let mut line = entry.to_string();
        line.push('\n');
        let mut file = self.file.lock().unwrap_or_else(|p| p.into_inner());
        file.write_all(line.as_bytes())?;
        file.sync_data()
    }
}

/// `t` as an RFC 3339 UTC timestamp with milliseconds.
pub fn utc_timestamp(t: SystemTime) -> String {
    let since = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = since.as_secs();
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60,
        since.subsec_millis()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn timestamps() {
        let at = |s: u64, ms: u64| {
            utc_timestamp(UNIX_EPOCH + Duration::from_secs(s) + Duration::from_millis(ms))
        };
        assert_eq!(at(0, 0), "1970-01-01T00:00:00.000Z");
        assert_eq!(at(1_700_000_000, 5), "2023-11-14T22:13:20.005Z");
        assert_eq!(at(951_782_400, 0), "2000-02-29T00:00:00.000Z");
        assert_eq!(at(1_796_169_599, 999), "2026-12-01T23:59:59.999Z");
    }
}
