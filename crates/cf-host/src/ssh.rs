//! Single persistent hardened `ssh -T` transport (`RM-03`).
//!
//! Spawns one system `ssh` child process per active remote machine with forwarding disabled,
//! keepalives enabled, strict `--` target separation, and bounded stderr diagnostics. Works
//! uniformly across macOS, Linux, and Windows clients without relying on `ControlMaster`.

use std::io::{self, Read as _, Write as _};
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use cf_process::Program;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _, DuplexStream, ReadBuf};

/// Maximum bytes of SSH stderr retained for diagnostic classification.
const STDERR_CAP_BYTES: usize = 8 * 1024;

/// Typed SSH transport errors surfaced cleanly to UI and CLI callers.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SshError {
    #[error("invalid SSH target {target:?}: {why}")]
    InvalidTarget { target: String, why: String },
    #[error("SSH host key is unknown or changed: {detail}")]
    HostKeyUnknown { detail: String },
    #[error("SSH authentication failed: {detail}")]
    AuthRequired { detail: String },
    #[error("ConsensFlow remote host command is not installed on the target: {detail}")]
    RemoteNotInstalled { detail: String },
    #[error("SSH connection failed: {detail}")]
    NetworkError { detail: String },
    #[error("failed to start ssh ({program}): {detail}")]
    SpawnFailed { program: String, detail: String },
}

impl SshError {
    /// Whether retrying blindly with backoff will never succeed without human action.
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::InvalidTarget { .. } | Self::HostKeyUnknown { .. } | Self::AuthRequired { .. })
    }

    /// Stable wire/UI error code prefix for structured handling in `ShellLink`.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidTarget { .. } => "ssh-invalid-target",
            Self::HostKeyUnknown { .. } => "ssh-host-key-unknown",
            Self::AuthRequired { .. } => "ssh-auth-required",
            Self::RemoteNotInstalled { .. } => "ssh-remote-not-installed",
            Self::NetworkError { .. } => "ssh-network-error",
            Self::SpawnFailed { .. } => "ssh-spawn-failed",
        }
    }
}

/// Validates an SSH target string (`alias` or `user@host`), refusing option injection (`-o...`),
/// whitespace, and control characters (`RM-03`/`RM-15`).
pub fn validate_ssh_target(target: &str) -> Result<(), SshError> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err(SshError::InvalidTarget { target: target.to_owned(), why: "target must not be empty".to_owned() });
    }
    if trimmed != target {
        return Err(SshError::InvalidTarget {
            target: target.to_owned(),
            why: "target must not have leading or trailing whitespace".to_owned(),
        });
    }
    if target.starts_with('-') {
        return Err(SshError::InvalidTarget {
            target: target.to_owned(),
            why: "target must not start with '-' (SSH option injection refused)".to_owned(),
        });
    }
    if target.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(SshError::InvalidTarget {
            target: target.to_owned(),
            why: "target must not contain whitespace or control characters".to_owned(),
        });
    }
    Ok(())
}

/// Classifies captured OpenSSH `stderr` into a structured [`SshError`].
pub fn classify_ssh_stderr(stderr: &str) -> SshError {
    let detail = stderr.trim().to_owned();
    let lower = detail.to_ascii_lowercase();
    if lower.contains("host key verification failed")
        || lower.contains("remote host identification has changed")
        || lower.contains("are you sure you want to continue connecting")
        || lower.contains("the authenticity of host")
    {
        return SshError::HostKeyUnknown { detail };
    }
    if lower.contains("permission denied")
        || lower.contains("authentication failed")
        || lower.contains("no more authentication methods")
        || lower.contains("passphrase")
    {
        return SshError::AuthRequired { detail };
    }
    if lower.contains("command not found")
        || lower.contains("is not recognized as an internal or external command")
        || lower.contains("no such file or directory")
        || lower.contains("cannot find the path specified")
    {
        return SshError::RemoteNotInstalled { detail };
    }
    SshError::NetworkError {
        detail: if detail.is_empty() { "SSH session closed unexpectedly".to_owned() } else { detail },
    }
}

/// Configuration for spawning a single persistent hardened `ssh -T` transport (`RM-03`).
#[derive(Debug, Clone)]
pub struct SshConfig {
    /// SSH target (`~/.ssh/config` alias or `user@host`). Must pass [`validate_ssh_target`].
    pub target: String,
    /// Fixed remote command executed over the non-interactive SSH channel (e.g. `cf4 relay`).
    pub remote_command: String,
    /// When `true` (default), passes `-o BatchMode=yes` so SSH never blocks waiting for a TTY prompt.
    pub batch_mode: bool,
    /// Optional explicit SSH binary path (defaults to system `ssh` / Windows OpenSSH).
    pub ssh_program: Option<PathBuf>,
    /// Optional explicit SSH config file passed via `-F <path>` (also honored when supplied in `extra_env` as `CF4_SSH_CONFIG`).
    pub ssh_config: Option<PathBuf>,
    /// Extra environment variables (e.g. `SSH_ASKPASS`, `SSH_ASKPASS_REQUIRE=force`).
    pub extra_env: Vec<(String, String)>,
    /// Connect timeout in seconds (`-o ConnectTimeout=...`).
    pub connect_timeout_secs: u32,
}

impl SshConfig {
    pub fn for_relay(target: impl Into<String>, remote_command: impl Into<String>) -> Self {
        Self {
            target: target.into(),
            remote_command: remote_command.into(),
            batch_mode: true,
            ssh_program: None,
            ssh_config: None,
            extra_env: Vec::new(),
            connect_timeout_secs: 15,
        }
    }

    /// Returns the hardened SSH argument vector (always placing `--` before `target`).
    pub fn build_args(&self) -> Result<Vec<String>, SshError> {
        validate_ssh_target(&self.target)?;
        let mut args = vec![
            "-T".to_owned(),
            "-o".to_owned(),
            "ForwardAgent=no".to_owned(),
            "-o".to_owned(),
            "ForwardX11=no".to_owned(),
            "-o".to_owned(),
            "ClearAllForwardings=yes".to_owned(),
            "-o".to_owned(),
            "PermitLocalCommand=no".to_owned(),
            "-o".to_owned(),
            "Tunnel=no".to_owned(),
            "-o".to_owned(),
            "ServerAliveInterval=15".to_owned(),
            "-o".to_owned(),
            "ServerAliveCountMax=3".to_owned(),
            "-o".to_owned(),
            format!("ConnectTimeout={}", self.connect_timeout_secs.max(1)),
        ];
        if self.batch_mode {
            args.push("-o".to_owned());
            args.push("BatchMode=yes".to_owned());
        }
        let cfg_path = self
            .ssh_config
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .or_else(|| self.extra_env.iter().find(|(k, _)| k == "CF4_SSH_CONFIG").map(|(_, v)| v.clone()));
        if let Some(cfg) = cfg_path {
            let trimmed = cfg.trim();
            if !trimmed.is_empty() {
                args.push("-F".to_owned());
                args.push(trimmed.to_owned());
            }
        }
        args.push("--".to_owned());
        args.push(self.target.clone());
        args.push(self.remote_command.clone());
        Ok(args)
    }

    /// Resolves the system `ssh` binary path.
    pub fn resolve_program(&self) -> PathBuf {
        if let Some(program) = &self.ssh_program {
            return program.clone();
        }
        #[cfg(windows)]
        {
            let win_ssh = PathBuf::from(r"C:\Windows\System32\OpenSSH\ssh.exe");
            if win_ssh.is_file() {
                return win_ssh;
            }
            PathBuf::from("ssh.exe")
        }
        #[cfg(not(windows))]
        {
            PathBuf::from("ssh")
        }
    }
}

/// Bidirectional async byte stream backed by one persistent `ssh -T` child process spawned
/// through [`cf_process::Program::spawn_piped_all`]. Dropping the stream kills the `ssh` child.
pub struct SshStream {
    child: Arc<Mutex<Option<std::process::Child>>>,
    duplex: DuplexStream,
    stderr_buf: Arc<Mutex<String>>,
}

impl SshStream {
    /// Spawns a hardened `ssh -T` child process for `config` via `cf-process`.
    pub fn spawn(config: &SshConfig) -> Result<Self, SshError> {
        let args = config.build_args()?;
        let program = config.resolve_program();
        type PipedStdio = (
            std::process::Child,
            Box<dyn std::io::Write + Send>,
            Box<dyn std::io::Read + Send>,
            Option<Box<dyn std::io::Read + Send>>,
        );
        let mut proc = Program::new(&program).args(args);
        for (k, v) in &config.extra_env {
            proc = proc.env(k, v);
        }
        #[cfg(windows)]
        let (child, mut stdin, mut stdout, stderr_opt): PipedStdio = {
            let use_overlapped =
                config.ssh_program.is_none() || program.to_string_lossy().to_ascii_lowercase().contains("openssh");
            if use_overlapped {
                let (child, stdin, stdout, stderr) = proc.spawn_piped_win32_ssh().map_err(|err| {
                    SshError::SpawnFailed { program: program.display().to_string(), detail: err.to_string() }
                })?;
                (child, Box::new(stdin), Box::new(stdout), Some(Box::new(stderr)))
            } else {
                let mut child = proc.spawn_piped_all().map_err(|err| SshError::SpawnFailed {
                    program: program.display().to_string(),
                    detail: err.to_string(),
                })?;
                let Some(stdin) = child.stdin.take() else {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(SshError::SpawnFailed {
                        program: program.display().to_string(),
                        detail: "ssh stdin was not piped".to_owned(),
                    });
                };
                let Some(stdout) = child.stdout.take() else {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(SshError::SpawnFailed {
                        program: program.display().to_string(),
                        detail: "ssh stdout was not piped".to_owned(),
                    });
                };
                let stderr = child.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>);
                (child, Box::new(stdin), Box::new(stdout), stderr)
            }
        };
        #[cfg(not(windows))]
        let (child, mut stdin, mut stdout, stderr_opt): PipedStdio = {
            let mut child = proc.spawn_piped_all().map_err(|err| SshError::SpawnFailed {
                program: program.display().to_string(),
                detail: err.to_string(),
            })?;
            let Some(stdin) = child.stdin.take() else {
                let _ = child.kill();
                let _ = child.wait();
                return Err(SshError::SpawnFailed {
                    program: program.display().to_string(),
                    detail: "ssh stdin was not piped".to_owned(),
                });
            };
            let Some(stdout) = child.stdout.take() else {
                let _ = child.kill();
                let _ = child.wait();
                return Err(SshError::SpawnFailed {
                    program: program.display().to_string(),
                    detail: "ssh stdout was not piped".to_owned(),
                });
            };
            let stderr = child.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>);
            (child, Box::new(stdin), Box::new(stdout), stderr)
        };
        let stderr_buf = Arc::new(Mutex::new(String::new()));
        if let Some(mut stderr) = stderr_opt {
            let capture = Arc::clone(&stderr_buf);
            let _ = std::thread::Builder::new().name("cf-ssh-stderr".into()).spawn(move || {
                let mut chunk = [0u8; 2048];
                while let Ok(n) = stderr.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    let text = String::from_utf8_lossy(&chunk[..n]);
                    if let Ok(mut buf) = capture.lock() {
                        buf.push_str(&text);
                        if buf.len() > STDERR_CAP_BYTES {
                            let trim = buf.len() - STDERR_CAP_BYTES;
                            let cut = buf.ceil_char_boundary(trim);
                            buf.drain(..cut);
                        }
                    }
                }
            });
        }

        let (client_end, bridge_end) = tokio::io::duplex(64 * 1024);
        let (mut bridge_read, mut bridge_write) = tokio::io::split(bridge_end);
        let (in_tx, in_rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(64);
        let (out_tx, mut out_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(64);

        let _ = std::thread::Builder::new().name("cf-ssh-stdin".into()).spawn(move || {
            while let Ok(chunk) = in_rx.recv() {
                if stdin.write_all(&chunk).is_err() || stdin.flush().is_err() {
                    break;
                }
            }
        });
        let _ = std::thread::Builder::new().name("cf-ssh-stdout".into()).spawn(move || {
            let mut buf = vec![0u8; 16 * 1024];
            loop {
                match stdout.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if out_tx.blocking_send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        });

        let child_arc = Arc::new(Mutex::new(Some(child)));
        tokio::spawn(async move {
            let mut buf = vec![0u8; 16 * 1024];
            while let Ok(n) = bridge_read.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                if in_tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        tokio::spawn(async move {
            while let Some(chunk) = out_rx.recv().await {
                if bridge_write.write_all(&chunk).await.is_err() {
                    break;
                }
            }
            let _ = bridge_write.shutdown().await;
        });

        Ok(Self { child: child_arc, duplex: client_end, stderr_buf })
    }

    /// Returns a handle to the captured bounded stderr diagnostics buffer.
    pub fn stderr_handle(&self) -> Arc<Mutex<String>> {
        Arc::clone(&self.stderr_buf)
    }

    /// Returns the currently captured stderr text.
    pub fn stderr_snapshot(&self) -> String {
        self.stderr_buf.lock().map(|b| b.clone()).unwrap_or_default()
    }
}

impl Drop for SshStream {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut child) = guard.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
}

impl AsyncRead for SshStream {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.duplex).poll_read(cx, buf)
    }
}

impl AsyncWrite for SshStream {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.duplex).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.duplex).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.duplex).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_target_validation_rejects_option_injection_and_whitespace() {
        assert!(validate_ssh_target("zeewin2").is_ok());
        assert!(validate_ssh_target("alice@10.0.0.5").is_ok());
        assert!(validate_ssh_target("dev-box.example.com").is_ok());
        assert!(matches!(validate_ssh_target("-oProxyCommand=evil"), Err(SshError::InvalidTarget { .. })));
        assert!(matches!(validate_ssh_target("--help"), Err(SshError::InvalidTarget { .. })));
        assert!(matches!(validate_ssh_target(""), Err(SshError::InvalidTarget { .. })));
        assert!(matches!(validate_ssh_target("host name"), Err(SshError::InvalidTarget { .. })));
        assert!(matches!(validate_ssh_target("host\nfoo"), Err(SshError::InvalidTarget { .. })));
    }

    #[test]
    fn ssh_args_include_all_hardening_flags_and_double_dash() {
        let cfg = SshConfig::for_relay("zeewin2", "cf4 relay");
        let args = cfg.build_args().unwrap();
        assert_eq!(args[0], "-T");
        assert!(args.contains(&"ForwardAgent=no".to_owned()));
        assert!(args.contains(&"ForwardX11=no".to_owned()));
        assert!(args.contains(&"ClearAllForwardings=yes".to_owned()));
        assert!(args.contains(&"PermitLocalCommand=no".to_owned()));
        assert!(args.contains(&"Tunnel=no".to_owned()));
        assert!(args.contains(&"ServerAliveInterval=15".to_owned()));
        assert!(args.contains(&"ServerAliveCountMax=3".to_owned()));
        assert!(args.contains(&"BatchMode=yes".to_owned()));
        let sep = args.iter().position(|a| a == "--").unwrap();
        assert_eq!(args[sep + 1], "zeewin2");
        assert_eq!(args[sep + 2], "cf4 relay");
    }

    #[test]
    fn stderr_classification_identifies_terminal_and_install_errors() {
        let hk = classify_ssh_stderr("Host key verification failed.\n");
        assert!(matches!(hk, SshError::HostKeyUnknown { .. }) && hk.is_terminal());
        let auth = classify_ssh_stderr("Permission denied (publickey).");
        assert!(matches!(auth, SshError::AuthRequired { .. }) && auth.is_terminal());
        let missing = classify_ssh_stderr("bash: line 1: cf4: command not found");
        assert!(matches!(missing, SshError::RemoteNotInstalled { .. }) && !missing.is_terminal());
        let net = classify_ssh_stderr("ssh: connect to host 10.0.0.9 port 22: Connection refused");
        assert!(matches!(net, SshError::NetworkError { .. }) && !net.is_terminal());
    }
}
