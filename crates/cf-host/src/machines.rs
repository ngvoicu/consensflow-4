//! Persistent registry of saved remote machines (`~/.consensflow4/machines.json`, `RM-05`/`RM-13`).
//!
//! Machine profiles belong to the local screen/CLI client, independent of any local or remote
//! SQLite board ledger. File permissions are `0o600` on Unix.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// How `cf-host` runs on a remote machine (`RM-10`/`RM-13`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MachineRunMode {
    /// Per-user background service (LaunchAgent, `systemd --user`, Scheduled Task at logon).
    #[default]
    User,
    /// Opt-in unattended boot service (LaunchDaemon, `systemd` linger, Windows Service).
    Boot,
}

/// One saved remote SSH host profile stored in `~/.consensflow4/machines.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MachineProfile {
    /// Stable local machine identifier (slug or UUID; never `"local"`).
    pub id: String,
    /// Display name shown in the machine switcher and accepted by `cf4 --machine <name>`.
    pub label: String,
    /// SSH target (`~/.ssh/config` alias or `user@host`).
    pub ssh_target: String,
    /// Optional remote ConsensFlow home directory (defaults to `~/.consensflow4` on the remote).
    #[serde(default)]
    pub remote_home: Option<String>,
    /// Optional explicit remote `cf4` binary path or relay command override.
    #[serde(default)]
    pub remote_cf4: Option<String>,
    /// Detected remote SSH shell (`"posix"`, `"powershell"`, `"cmd"`).
    #[serde(default)]
    pub remote_shell: Option<String>,
    /// Background service mode on the remote host.
    #[serde(default)]
    pub run_mode: MachineRunMode,
    /// Last seen stable `host_id` returned by `HostResponse::Hello`.
    #[serde(default)]
    pub last_host_id: Option<String>,
    /// Last seen remote OS (`macos`, `linux`, `windows`).
    #[serde(default)]
    pub last_os: Option<String>,
    /// Last seen remote CPU arch (`aarch64`, `x86_64`).
    #[serde(default)]
    pub last_arch: Option<String>,
    /// Unix epoch milliseconds when this machine was last reachable.
    #[serde(default)]
    pub last_seen_ms: Option<i64>,
}

impl MachineProfile {
    /// Fixed remote command passed over `ssh -T` to reach this machine's host relay.
    pub fn relay_command(&self) -> String {
        if let Some(cf4) = &self.remote_cf4 {
            let trimmed = cf4.trim();
            if !trimmed.is_empty() {
                if trimmed.contains(" relay") {
                    return trimmed.to_owned();
                }
                return format!("{trimmed} relay");
            }
        }
        let custom_home = self.remote_home.as_deref().map(str::trim).filter(|s| !s.is_empty());
        match (self.last_os.as_deref(), self.remote_shell.as_deref()) {
            (Some("windows"), Some("cmd")) => match custom_home {
                Some(h) => format!(r#""{h}\current\cf4.exe" --socket "{h}\host.sock" relay"#),
                None => r#""%USERPROFILE%\.consensflow4\current\cf4.exe" relay"#.to_owned(),
            },
            (Some("windows"), _) => match custom_home {
                Some(h) => {
                    let q = h.replace('\'', "''");
                    format!(r#"& '{q}\current\cf4.exe' --socket '{q}\host.sock' relay"#)
                }
                None => r#"& "$env:USERPROFILE\.consensflow4\current\cf4.exe" relay"#.to_owned(),
            },
            _ => match custom_home {
                Some(h) => {
                    let q = h.replace('\'', "'\\''");
                    format!("'{q}/current/cf4' --socket '{q}/host.sock' relay")
                }
                None => r#""$HOME/.consensflow4/current/cf4" relay 2>/dev/null || cf4 relay"#.to_owned(),
            },
        }
    }
}

/// On-disk schema for `machines.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MachineRegistry {
    #[serde(default = "default_registry_version")]
    pub version: u32,
    #[serde(default)]
    pub machines: Vec<MachineProfile>,
}

fn default_registry_version() -> u32 {
    1
}

/// Path to `~/.consensflow4/machines.json`.
pub fn machines_path(cf_home: &Path) -> PathBuf {
    cf_home.join("machines.json")
}

/// Path to the local authenticated CLI proxy socket/pipe name for a remote machine (`RM-05`).
pub fn proxy_socket_path(cf_home: &Path, machine_id: &str) -> PathBuf {
    let safe: String =
        machine_id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    cf_home.join("remotes").join(format!("{safe}.sock"))
}

impl MachineRegistry {
    /// Loads `machines.json` from `cf_home`, returning an empty registry if the file does not exist.
    pub fn load(cf_home: &Path) -> io::Result<Self> {
        let path = machines_path(cf_home);
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, format!("invalid machines.json: {err}"))),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Self { version: 1, machines: Vec::new() }),
            Err(err) => Err(err),
        }
    }

    /// Saves `machines.json` atomically with `0o600` permissions on Unix.
    pub fn save(&self, cf_home: &Path) -> io::Result<()> {
        std::fs::create_dir_all(cf_home)?;
        let path = machines_path(cf_home);
        let tmp = cf_home.join(format!("machines.{}.tmp", std::process::id()));
        let json = serde_json::to_string_pretty(self)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err.to_string()))?;
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).truncate(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        {
            use std::io::Write as _;
            let mut file = opts.open(&tmp)?;
            file.write_all(json.as_bytes())?;
            file.write_all(b"\n")?;
            file.sync_all()?;
        }
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// Finds a machine by exact `id`, case-insensitive `label`, or exact `ssh_target`.
    pub fn find(&self, query: &str) -> Option<&MachineProfile> {
        let q = query.trim();
        self.machines
            .iter()
            .find(|m| m.id == q)
            .or_else(|| self.machines.iter().find(|m| m.label.eq_ignore_ascii_case(q)))
            .or_else(|| self.machines.iter().find(|m| m.ssh_target == q))
    }

    /// Finds a mutable machine by exact `id`.
    pub fn find_mut(&mut self, id: &str) -> Option<&mut MachineProfile> {
        self.machines.iter_mut().find(|m| m.id == id)
    }

    /// Inserts or updates a machine profile by `id`. Refuses reserved id `"local"`.
    pub fn upsert(&mut self, profile: MachineProfile) -> io::Result<()> {
        if profile.id.eq_ignore_ascii_case("local") || profile.id.trim().is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "machine id must be non-empty and not 'local'"));
        }
        crate::ssh::validate_ssh_target(&profile.ssh_target)
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err.to_string()))?;
        if let Some(existing) = self.find_mut(&profile.id) {
            *existing = profile;
        } else {
            self.machines.push(profile);
        }
        Ok(())
    }

    /// Removes a machine by `id`. Returns `true` if one was removed.
    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.machines.len();
        self.machines.retain(|m| m.id != id);
        self.machines.len() != before
    }
}

/// Derives a clean URL-safe machine slug from a label or SSH target.
pub fn slug_for_machine(label_or_target: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = true;
    for ch in label_or_target.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash {
            slug.push('-');
            last_dash = true;
        }
    }
    let slug = slug.trim_matches('-').to_owned();
    if slug.is_empty() || slug == "local" {
        format!("remote-{}", &uuid::Uuid::new_v4().to_string()[..8])
    } else {
        slug
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machine_registry_round_trips_and_finds_by_id_label_or_target() {
        let tmp = tempfile::tempdir().unwrap();
        let mut reg = MachineRegistry::load(tmp.path()).unwrap();
        assert!(reg.machines.is_empty());

        reg.upsert(MachineProfile {
            id: "zeewin2".into(),
            label: "Windows Workstation".into(),
            ssh_target: "gab@zeewin2".into(),
            remote_home: None,
            remote_cf4: None,
            remote_shell: Some("powershell".into()),
            run_mode: MachineRunMode::User,
            last_host_id: Some("host-123".into()),
            last_os: Some("windows".into()),
            last_arch: Some("x86_64".into()),
            last_seen_ms: Some(1_700_000_000_000),
        })
        .unwrap();
        reg.save(tmp.path()).unwrap();

        let loaded = MachineRegistry::load(tmp.path()).unwrap();
        assert_eq!(loaded.machines.len(), 1);
        assert_eq!(loaded.find("zeewin2").unwrap().label, "Windows Workstation");
        assert_eq!(loaded.find("windows workstation").unwrap().id, "zeewin2");
        assert_eq!(loaded.find("gab@zeewin2").unwrap().id, "zeewin2");
        assert!(loaded.find("zeewin2").unwrap().relay_command().contains("cf4.exe\" relay"));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(machines_path(tmp.path())).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn machine_registry_rejects_local_id_and_option_injection_target() {
        let mut reg = MachineRegistry::default();
        let bad_id = MachineProfile {
            id: "local".into(),
            label: "Local".into(),
            ssh_target: "box".into(),
            remote_home: None,
            remote_cf4: None,
            remote_shell: None,
            run_mode: MachineRunMode::User,
            last_host_id: None,
            last_os: None,
            last_arch: None,
            last_seen_ms: None,
        };
        assert!(reg.upsert(bad_id).is_err());

        let bad_target = MachineProfile {
            id: "evil".into(),
            label: "Evil".into(),
            ssh_target: "-oProxyCommand=sh".into(),
            remote_home: None,
            remote_cf4: None,
            remote_shell: None,
            run_mode: MachineRunMode::User,
            last_host_id: None,
            last_os: None,
            last_arch: None,
            last_seen_ms: None,
        };
        assert!(reg.upsert(bad_target).is_err());
    }

    #[test]
    fn relay_command_covers_posix_powershell_and_cmd_with_custom_home() {
        let base = |os: &str, shell: Option<&str>, home: Option<&str>| MachineProfile {
            id: "m".into(),
            label: "M".into(),
            ssh_target: "box".into(),
            remote_home: home.map(str::to_owned),
            remote_cf4: None,
            remote_shell: shell.map(str::to_owned),
            run_mode: MachineRunMode::User,
            last_host_id: None,
            last_os: Some(os.into()),
            last_arch: None,
            last_seen_ms: None,
        };
        assert_eq!(
            base("windows", Some("powershell"), None).relay_command(),
            r#"& "$env:USERPROFILE\.consensflow4\current\cf4.exe" relay"#
        );
        assert_eq!(
            base("windows", Some("powershell"), Some(r"C:\Temp\cf4")).relay_command(),
            r#"& 'C:\Temp\cf4\current\cf4.exe' --socket 'C:\Temp\cf4\host.sock' relay"#
        );
        assert_eq!(
            base("windows", Some("cmd"), Some(r"C:\Temp\cf4")).relay_command(),
            r#""C:\Temp\cf4\current\cf4.exe" --socket "C:\Temp\cf4\host.sock" relay"#
        );
        assert_eq!(
            base("linux", Some("posix"), Some("/tmp/cf4")).relay_command(),
            "'/tmp/cf4/current/cf4' --socket '/tmp/cf4/host.sock' relay"
        );
    }
}
