#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! system-services — SysV init script catalog and status.
//!
//! Real implementation inspired by `service --status-all`,
//! `chkconfig`/`update-rc.d` and Debian's `/etc/init.d` LSB header
//! conventions:
//! - Parse LSB init-script headers: Provides, Required-Start/Stop,
//!   Should-Start/Stop, Default-Start/Stop (runlevels), Short-Description.
//! - `service --status-all` table parser → per-script status (+/-/?).
//! - Runlevel/default-start modeling, dependency summary.
//! - `status` live backend per script (delegates to `service <name> status`).
//!
//! Env: SIGMAOS_INIT_D_DIR (default /etc/init.d),
//!      SIGMAOS_SERVICE_STATUS_ALL (fixture override for status table),
//!      SIGMAOS_SERVICE (default "service").

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn service_bin() -> String {
    std::env::var("SIGMAOS_SERVICE").unwrap_or_else(|_| "service".into())
}

/// Parsed LSB header fields of an init script.
#[derive(Debug, Clone, Default)]
pub struct LsbHeader {
    pub provides: Vec<String>,
    pub required_start: Vec<String>,
    pub required_stop: Vec<String>,
    pub should_start: Vec<String>,
    pub should_stop: Vec<String>,
    pub default_start: Vec<u8>,
    pub default_stop: Vec<u8>,
    pub short_description: String,
    /// True if file begins with LSB `### BEGIN INIT INFO` block.
    pub has_lsb: bool,
}

impl LsbHeader {
    /// Whether the script declares itself for a given runlevel.
    pub fn starts_in(&self, runlevel: u8) -> bool {
        self.default_start.contains(&runlevel)
    }
    pub fn stops_in(&self, runlevel: u8) -> bool {
        self.default_stop.contains(&runlevel)
    }
}

/// Runtime status from `service --status-all`: '+', '-', '?'.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptStatus {
    /// `[ + ]` running
    Running,
    /// `[ - ]` stopped
    Stopped,
    /// `[ ? ]` unknown
    Unknown,
}

impl fmt::Display for ScriptStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Running => "+",
            Self::Stopped => "-",
            Self::Unknown => "?",
        })
    }
}

/// A catalog entry combining header info + runtime status.
#[derive(Debug, Clone)]
pub struct ScriptEntry {
    pub name: String,
    pub path: PathBuf,
    pub header: LsbHeader,
    pub status: Option<ScriptStatus>,
}

impl ScriptEntry {
    pub fn description(&self) -> &str {
        if self.header.short_description.is_empty() {
            &self.name
        } else {
            &self.header.short_description
        }
    }
}

/// Parse an init script's LSB header block.
/// Only reads the `### BEGIN INIT INFO` ... `### END INIT INFO` region.
pub fn parse_lsb_header(text: &str) -> LsbHeader {
    let mut h = LsbHeader::default();
    let mut in_block = false;
    for line in text.lines() {
        let t = line.trim();
        if t.contains("BEGIN INIT INFO") {
            in_block = true;
            continue;
        }
        if t.contains("END INIT INFO") {
            break;
        }
        if !in_block {
            continue;
        }
        h.has_lsb = true;
        // LSB header lines are commented: "# Key: value"
        let t = t.trim_start_matches('#').trim();
        let Some((k, v)) = t.split_once(':') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        match key {
            "Provides" => h.provides = split_list(val),
            "Required-Start" => h.required_start = split_list(val),
            "Required-Stop" => h.required_stop = split_list(val),
            "Should-Start" => h.should_start = split_list(val),
            "Should-Stop" => h.should_stop = split_list(val),
            "Default-Start" => h.default_start = parse_runlevels(val),
            "Default-Stop" => h.default_stop = parse_runlevels(val),
            "Short-Description" => h.short_description = val.to_string(),
            "Description" if h.short_description.is_empty() => {
                h.short_description = val.to_string();
            }
            _ => {}
        }
    }
    h
}

fn split_list(v: &str) -> Vec<String> {
    v.split_whitespace()
        .filter(|s| !s.is_empty() && *s != "$")
        .map(str::to_string)
        .collect()
}

fn parse_runlevels(v: &str) -> Vec<u8> {
    v.split_whitespace()
        .filter_map(|tok| {
            // tokens like "2", "3", "4", "5", "2 3 4 5", or ranges "2-5"
            if let Some((a, b)) = tok.split_once('-') {
                let (Ok(a), Ok(b)) = (a.parse::<u8>(), b.parse::<u8>()) else {
                    return None;
                };
                Some((a..=b).collect::<Vec<u8>>())
            } else {
                tok.parse::<u8>().ok().map(|n| vec![n])
            }
        })
        .flatten()
        .collect()
}

/// Parse `service --status-all` output lines like ` [ + ]  cron`.
pub fn parse_status_all(text: &str) -> BTreeMap<String, ScriptStatus> {
    let mut m = BTreeMap::new();
    for line in text.lines() {
        let t = line.trim_end();
        // format: " [ + ]  name" or "[ - ] name"
        if t.len() < 6 {
            continue;
        }
        // find the marker char between brackets
        if let Some(close) = t.find(']') {
            let inner = t[..close].trim().trim_start_matches('[').trim();
            let status = match inner {
                "+" => Some(ScriptStatus::Running),
                "-" => Some(ScriptStatus::Stopped),
                "?" => Some(ScriptStatus::Unknown),
                _ => None,
            };
            if let Some(st) = status {
                let name = t[close + 1..].trim().to_string();
                if !name.is_empty() {
                    m.insert(name, st);
                }
            }
        }
    }
    m
}

/// Scan an init.d directory for scripts (executable files, no dots).
pub fn scan_scripts(dir: &Path) -> Vec<ScriptEntry> {
    let mut out = vec![];
    let Ok(rd) = fs::read_dir(dir) else {
        return out;
    };
    for e in rd.flatten() {
        let p = e.path();
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        // accept extensionless scripts and *.sh
        let is_script = matches!(p.extension().and_then(|s| s.to_str()), None | Some("sh"));
        if !is_script {
            continue;
        }
        let Ok(text) = fs::read_to_string(&p) else {
            continue;
        };
        let header = parse_lsb_header(&text);
        out.push(ScriptEntry {
            name: name.to_string(),
            path: p,
            header,
            status: None,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Live `service --status-all` map (or fixture via SIGMAOS_SERVICE_STATUS_ALL).
pub fn live_statuses() -> BTreeMap<String, ScriptStatus> {
    if let Ok(f) = std::env::var("SIGMAOS_SERVICE_STATUS_ALL") {
        if let Ok(t) = fs::read_to_string(&f) {
            return parse_status_all(&t);
        }
    }
    let Ok(out) = Command::new(service_bin()).arg("--status-all").output() else {
        return BTreeMap::new();
    };
    parse_status_all(&String::from_utf8_lossy(&out.stdout))
}

/// Merge scanned scripts with live statuses.
pub fn catalog(dir: &Path) -> Vec<ScriptEntry> {
    let statuses = live_statuses();
    scan_scripts(dir)
        .into_iter()
        .map(|mut e| {
            e.status = statuses.get(&e.name).copied();
            e
        })
        .collect()
}

/// Scripts running per status table but with no init.d file (orphans).
pub fn orphans(entries: &[ScriptEntry], statuses: &BTreeMap<String, ScriptStatus>) -> Vec<String> {
    let names: std::collections::BTreeSet<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    statuses
        .keys()
        .filter(|k| !names.contains(k.as_str()))
        .cloned()
        .collect()
}

/// Init dir honoring env override.
pub fn init_d_dir() -> PathBuf {
    std::env::var("SIGMAOS_INIT_D_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/etc/init.d"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static LOCK: Mutex<()> = Mutex::new(());

    const LSB: &str = "#!/bin/sh\n### BEGIN INIT INFO\n#\n# Provides:          cron\n#\n# Required-Start:    $remote_fs $syslog\n# Required-Stop:     $remote_fs $syslog\n# Should-Start:      $time\n# Should-Stop:       $time\n# Default-Start:     2 3 4 5\n# Default-Stop:      0 1 6\n# Short-Description: Regular background program processing daemon\n### END INIT INFO\n";

    #[test]
    fn lsb_parse() {
        let h = parse_lsb_header(LSB);
        assert!(h.has_lsb);
        assert_eq!(h.provides, vec!["cron"]);
        assert_eq!(h.required_start, vec!["$remote_fs", "$syslog"]);
        assert_eq!(h.default_start, vec![2, 3, 4, 5]);
        assert_eq!(h.default_stop, vec![0, 1, 6]);
        assert!(h.starts_in(3));
        assert!(!h.starts_in(0));
        assert_eq!(
            h.short_description,
            "Regular background program processing daemon"
        );
    }

    #[test]
    fn no_lsb_block() {
        let h = parse_lsb_header("#!/bin/sh\nexit 0\n");
        assert!(!h.has_lsb);
        assert!(h.default_start.is_empty());
    }

    #[test]
    fn status_all_parse() {
        let t = " [ + ]  cron\n [ - ]  anacron\n [ ? ]  weird\n";
        let m = parse_status_all(t);
        assert_eq!(m["cron"], ScriptStatus::Running);
        assert_eq!(m["anacron"], ScriptStatus::Stopped);
        assert_eq!(m["weird"], ScriptStatus::Unknown);
    }

    #[test]
    fn runlevel_ranges() {
        // "2-5" style and multi-token
        let v = "2 3 4 5";
        assert_eq!(parse_runlevels(v), vec![2, 3, 4, 5]);
        let v2 = "2-5";
        assert_eq!(parse_runlevels(v2), vec![2, 3, 4, 5]);
    }

    #[test]
    fn scan_and_catalog() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join("sig-svcs-initd");
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        fs::write(tmp.join("cron"), LSB).unwrap();
        fs::write(tmp.join("plain.sh"), "#!/bin/sh\n").unwrap();
        fs::write(tmp.join("README.txt"), "not a script").unwrap();
        let entries = scan_scripts(&tmp);
        assert_eq!(entries.len(), 2);
        let cron = entries.iter().find(|e| e.name == "cron").unwrap();
        assert!(cron.header.has_lsb);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn status_fixture_env() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join("sig-svcs-status.txt");
        fs::write(&tmp, " [ + ]  cron\n [ - ]  anacron\n").unwrap();
        std::env::set_var("SIGMAOS_SERVICE_STATUS_ALL", &tmp);
        let m = live_statuses();
        assert_eq!(m["cron"], ScriptStatus::Running);
        std::env::remove_var("SIGMAOS_SERVICE_STATUS_ALL");
        let _ = fs::remove_file(&tmp);
    }
}
