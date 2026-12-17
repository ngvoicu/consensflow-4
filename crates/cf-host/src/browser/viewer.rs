//! Headless Linux authenticated interactive remote browser viewer (`BCU-08`, `m-4556`,
//! `eval-bcu-04b` §Smallest credible headless follow-up).
//!
//! Architecture:
//! - Spawns a private per-session `Xvnc` strictly bound to a `0600` Unix domain socket inside a
//!   `0700` per-viewer directory with `-rfbport -1 -rfbunixpath <sock> -rfbunixmode 0600 -nolisten
//!   tcp -SecurityTypes None -AcceptCutText=0 -SendCutText=0 -NeverShared -DisconnectClients=1`
//!   (zero RFB or X11 TCP listeners, zero clipboard sharing, zero X11 forwarding, preserving SSH
//!   `ClearAllForwardings=yes`/`ForwardX11=no`).
//! - Never silently evicts another `conn_id`'s active viewer (`viewer-busy`).
//! - Implements a pure-Rust RFB 3.8 client over the private Unix domain socket (`SetPixelFormat`
//!   32bpp RGBX, `SetEncodings(Raw)`, `FramebufferUpdateRequest`, `PointerEvent`, `KeyEvent`).
//! - Encodes frames using a pure-Rust PNG encoder (`flate2` + IEEE CRC32) strictly bounded well
//!   within `cf_proto::MAX_FRAME_BYTES` (`1 MiB`), delivering `HostEvent::BrowserViewerFrame`
//!   (`image/png`) strictly to the owning `ViewerOwner.event_tx` (never broadcast globally).
//! - Validates `ViewerOwner.conn_id` on every `BrowserViewerInput` and `BrowserViewerStop` call
//!   to prevent cross-connection viewer hijacking.

use std::path::{Path, PathBuf};

use cf_base::env::Env;
use cf_proto::{BrowserViewerInputEvent, BrowserViewerView};

use super::auth::is_headless_host;
use super::ViewerOwner;

/// Crisp actionable error message returned when `Xvnc` is missing on Linux (`m-4556`).
pub const XVNC_MISSING_MESSAGE: &str = "Interactive remote browser viewer requires Xvnc, which is not installed on this host. Install the minimal package (`sudo apt install tigervnc-standalone-server` on Debian/Ubuntu or `sudo dnf install tigervnc-server-minimal` on Fedora/RHEL) and retry. ConsensFlow never silently redirects remote authentication to your laptop.";

/// Maximum PNG byte size before 2x downsampling so base64 frames always stay well within
/// `cf_proto::MAX_FRAME_BYTES` (1 MiB).
pub const MAX_PNG_BYTES: usize = 512 * 1024;

/// Default interactive viewer dimensions.
pub const DEFAULT_VIEWER_WIDTH: u16 = 1280;
pub const DEFAULT_VIEWER_HEIGHT: u16 = 800;

/// Locates `Xvnc` respecting `CF4_XVNC_BIN` (for deterministic testing) before `PATH`.
pub fn find_xvnc(env: &Env) -> Option<PathBuf> {
    if let Some(custom) = env.path("CF4_XVNC_BIN") {
        if custom.is_file() {
            return Some(custom);
        }
    }
    crate::found::program(env, "Xvnc")
}

/// Whether the interactive remote browser viewer is available on this host:
/// `true` ONLY when `os == "linux"` AND the host is genuinely headless (no `DISPLAY`/
/// `WAYLAND_DISPLAY`) AND `Xvnc` is installed. Never `true` on desktop Linux with a display or
/// headless Linux missing `Xvnc`.
pub fn interactive_viewer_available(os: &str, env: &Env) -> bool {
    os == "linux" && is_headless_host(os, env) && find_xvnc(env).is_some()
}

/// Clamps viewer geometry to safe bounds.
pub fn clamp_dimensions(cols: Option<u16>, rows: Option<u16>) -> (u16, u16) {
    let w = cols.unwrap_or(DEFAULT_VIEWER_WIDTH).clamp(320, 1920);
    let h = rows.unwrap_or(DEFAULT_VIEWER_HEIGHT).clamp(240, 1200);
    (w, h)
}

// ---------------------------------------------------------------------------
// Pure-Rust PNG encoder (using existing `flate2` + IEEE 802.3 CRC32)
// ---------------------------------------------------------------------------

/// Encodes an RGB24 buffer (`width * height * 3` bytes) into a valid PNG image.
/// Automatically downscales 2x if the compressed PNG exceeds `MAX_PNG_BYTES` so wire frames stay
/// strictly bounded well inside `cf_proto::MAX_FRAME_BYTES`.
pub fn encode_bounded_rgb24_png(width: u16, height: u16, rgb: &[u8]) -> (u16, u16, Vec<u8>) {
    let mut cur_w = width.max(1);
    let mut cur_h = height.max(1);
    let mut owned: Option<Vec<u8>> = None;

    for _ in 0..4 {
        let pixels = owned.as_deref().unwrap_or(rgb);
        let png = encode_rgb24_png(cur_w, cur_h, pixels);
        if png.len() <= MAX_PNG_BYTES || cur_w <= 64 || cur_h <= 64 {
            return (cur_w, cur_h, png);
        }
        let (next_w, next_h, scaled) = downsample_2x_rgb24(cur_w, cur_h, pixels);
        cur_w = next_w;
        cur_h = next_h;
        owned = Some(scaled);
    }

    let pixels = owned.as_deref().unwrap_or(rgb);
    let png = encode_rgb24_png(cur_w, cur_h, pixels);
    (cur_w, cur_h, png)
}

/// Encodes an exact `(width, height)` RGB24 pixel buffer as a standard PNG (`color_type = 2`).
pub fn encode_rgb24_png(width: u16, height: u16, rgb: &[u8]) -> Vec<u8> {
    use std::io::Write as _;

    use flate2::write::ZlibEncoder;
    use flate2::Compression;

    let w = usize::from(width.max(1));
    let h = usize::from(height.max(1));
    let stride = w * 3;

    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    let zero_row = vec![0u8; stride];
    for y in 0..h {
        let _ = encoder.write_all(&[0u8]); // PNG filter type 0 (None)
        let start = y * stride;
        let end = start + stride;
        if end <= rgb.len() {
            let _ = encoder.write_all(&rgb[start..end]);
        } else {
            let _ = encoder.write_all(&zero_row);
        }
    }
    let idat = encoder.finish().unwrap_or_default();

    let mut out = Vec::with_capacity(64 + idat.len());
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&(w as u32).to_be_bytes());
    ihdr[4..8].copy_from_slice(&(h as u32).to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 2; // truecolor RGB
    ihdr[10] = 0; // deflate compression
    ihdr[11] = 0; // adaptive filter
    ihdr[12] = 0; // non-interlaced
    write_png_chunk(&mut out, b"IHDR", &ihdr);
    write_png_chunk(&mut out, b"IDAT", &idat);
    write_png_chunk(&mut out, b"IEND", &[]);
    out
}

fn downsample_2x_rgb24(width: u16, height: u16, rgb: &[u8]) -> (u16, u16, Vec<u8>) {
    let new_w = (width / 2).max(1);
    let new_h = (height / 2).max(1);
    let src_stride = usize::from(width) * 3;
    let mut out = vec![0u8; usize::from(new_w) * usize::from(new_h) * 3];
    for y in 0..usize::from(new_h) {
        let sy = (y * 2).min(usize::from(height).saturating_sub(1));
        for x in 0..usize::from(new_w) {
            let sx = (x * 2).min(usize::from(width).saturating_sub(1));
            let src_idx = sy * src_stride + sx * 3;
            let dst_idx = (y * usize::from(new_w) + x) * 3;
            if src_idx + 3 <= rgb.len() {
                out[dst_idx..dst_idx + 3].copy_from_slice(&rgb[src_idx..src_idx + 3]);
            }
        }
    }
    (new_w, new_h, out)
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let crc = crc32_ieee(chunk_type, data);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32_ieee(prefix: &[u8], data: &[u8]) -> u32 {
    let mut crc: u32 = 0xffff_ffff;
    for &b in prefix.iter().chain(data.iter()) {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

// ---------------------------------------------------------------------------
// X11 Keysym mapping (used by RFB `KeyEvent`)
// ---------------------------------------------------------------------------

#[cfg(unix)]
fn map_key_to_x11_keysym(key: &str) -> Option<u32> {
    let sym = match key {
        "Enter" | "Return" => 0xff0d,
        "Tab" => 0xff09,
        "Backspace" => 0xff08,
        "Escape" | "Esc" => 0xff1b,
        "Delete" => 0xffff,
        "Insert" => 0xff63,
        "Home" => 0xff50,
        "End" => 0xff57,
        "PageUp" => 0xff55,
        "PageDown" => 0xff56,
        "ArrowLeft" | "Left" => 0xff51,
        "ArrowUp" | "Up" => 0xff52,
        "ArrowRight" | "Right" => 0xff53,
        "ArrowDown" | "Down" => 0xff54,
        "Shift" | "ShiftLeft" => 0xffe1,
        "ShiftRight" => 0xffe2,
        "Control" | "ControlLeft" => 0xffe3,
        "ControlRight" => 0xffe4,
        "Alt" | "AltLeft" => 0xffe9,
        "AltRight" => 0xffea,
        "Meta" | "MetaLeft" | "Super" => 0xffeb,
        "Space" | " " => 0x0020,
        "F1" => 0xffbe,
        "F2" => 0xffbf,
        "F3" => 0xffc0,
        "F4" => 0xffc1,
        "F5" => 0xffc2,
        "F6" => 0xffc3,
        "F7" => 0xffc4,
        "F8" => 0xffc5,
        "F9" => 0xffc6,
        "F10" => 0xffc7,
        "F11" => 0xffc8,
        "F12" => 0xffc9,
        other => {
            let mut chars = other.chars();
            let ch = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            char_to_x11_keysym(ch)
        }
    };
    Some(sym)
}

#[cfg(unix)]
fn char_to_x11_keysym(ch: char) -> u32 {
    let cp = ch as u32;
    if (0x20..=0x7e).contains(&cp) || (0xa0..=0xff).contains(&cp) {
        cp
    } else if ch == '\n' || ch == '\r' {
        0xff0d
    } else if ch == '\t' {
        0xff09
    } else {
        0x0100_0000 | cp
    }
}

// ---------------------------------------------------------------------------
// Unix Xvnc + RFB 3.8 Manager
// ---------------------------------------------------------------------------

#[cfg(unix)]
mod unix_impl {
    use std::collections::HashMap;
    use std::ffi::OsString;
    use std::io::{Read as _, Write as _};
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;
    use cf_proto::HostEvent;

    use super::*;
    use crate::browser::process::{
        ensure_private_dir, remove_owned_temp_dir, spawn_tracked, stop_tracked_child, OwnedProcessKind, SpawnStdio,
        TrackedChild, TrackedSpawn,
    };
    use crate::browser::BrowserShutdownState;

    const XVNC_READY_TIMEOUT: Duration = Duration::from_secs(5);
    const XVNC_STOP_DEADLINE_MS: u64 = 3_000;
    const RFB_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
    const RFB_POLL_TIMEOUT: Duration = Duration::from_millis(120);
    const MAX_RAW_RECT_BYTES: usize = 16 * 1024 * 1024;
    const MAX_SERVER_NAME_BYTES: usize = 64 * 1024;

    struct ProjectDisplay {
        display_num: u16,
        display_env: String,
        sock_path: PathBuf,
        tracked: TrackedChild,
    }

    struct ActiveViewer {
        viewer_id: String,
        project_slug: String,
        owner_conn_id: u64,
        width: u16,
        height: u16,
        stop: Arc<AtomicBool>,
        write_stream: Arc<Mutex<UnixStream>>,
        button_mask: Mutex<u8>,
        held_modifiers: Mutex<u8>,
        reader_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
    }

    impl ActiveViewer {
        fn shutdown(&self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Ok(stream) = self.write_stream.lock() {
                let _ = stream.shutdown(Shutdown::Both);
            }
            if let Some(handle) = self.reader_thread.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take() {
                let _ = handle.join();
            }
        }
    }

    #[derive(Default)]
    pub struct ViewerManager {
        /// Serializes viewer start transitions so concurrent starts from two windows cannot race.
        start_lock: Mutex<()>,
        displays: Mutex<HashMap<String, ProjectDisplay>>,
        viewers: Mutex<HashMap<String, Arc<ActiveViewer>>>,
        /// Unclosed `Xvnc` child handles whose `stop_tracked_child` returned `CleanupPending`,
        /// retained so subsequent `stop_project` / `stop_all` / `drain_pending_cleanup` retries
        /// without prematurely deleting the socket directory!
        pending_cleanup: Mutex<HashMap<String, Vec<TrackedChild>>>,
    }

    impl ViewerManager {
        /// Stops one `Xvnc` child via `stop_tracked_child` (which owns temp-dir deletion strictly
        /// when `identity_gone && tree_confirmed`). Retains the handle in `pending_cleanup` on
        /// `CleanupPending`.
        fn stop_or_retain_display(&self, project_slug: &str, mut tracked: TrackedChild) -> Option<String> {
            match stop_tracked_child(&mut tracked, false, XVNC_STOP_DEADLINE_MS) {
                BrowserShutdownState::Closed | BrowserShutdownState::AlreadyClosed => None,
                BrowserShutdownState::CleanupPending { detail } => {
                    self.pending_cleanup
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .entry(project_slug.to_owned())
                        .or_default()
                        .push(tracked);
                    Some(detail)
                }
            }
        }

        /// Retries closing any `CleanupPending` `Xvnc` child handles retained for `project_slug`.
        pub fn drain_pending_cleanup(&self, project_slug: &str) -> Option<String> {
            let pending = {
                let mut guard = self.pending_cleanup.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.remove(project_slug).unwrap_or_default()
            };
            if pending.is_empty() {
                return None;
            }
            let mut still_pending = Vec::new();
            let mut detail_out = None;
            for mut tracked in pending {
                if let BrowserShutdownState::CleanupPending { detail } =
                    stop_tracked_child(&mut tracked, false, XVNC_STOP_DEADLINE_MS)
                {
                    detail_out.get_or_insert(detail);
                    still_pending.push(tracked);
                }
            }
            if !still_pending.is_empty() {
                self.pending_cleanup
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .entry(project_slug.to_owned())
                    .or_default()
                    .extend(still_pending);
            }
            detail_out
        }

        /// Returns `true` if `project_slug` retains any `CleanupPending` `Xvnc` child handle.
        pub fn has_pending_cleanup(&self, project_slug: &str) -> bool {
            self.pending_cleanup
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(project_slug)
                .is_some_and(|v| !v.is_empty())
        }

        /// Returns the active `DISPLAY` string (e.g. `":90"`) if `project_slug` already has a
        /// live private `Xvnc` display.
        pub fn active_display_for_project(&self, project_slug: &str) -> Option<String> {
            let stale = {
                let mut guard = self.displays.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let alive = guard.get_mut(project_slug).is_some_and(|d| matches!(d.tracked.child.try_wait(), Ok(None)));
                if alive {
                    return guard.get(project_slug).map(|d| d.display_env.clone());
                }
                guard.remove(project_slug)
            };
            if let Some(stale) = stale {
                let _ = self.stop_or_retain_display(project_slug, stale.tracked);
            }
            None
        }

        /// Returns whether `project_slug` currently has an active interactive viewer session.
        pub fn has_active_viewer_for_project(&self, project_slug: &str) -> bool {
            self.viewers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .values()
                .any(|v| v.project_slug == project_slug && !v.stop.load(Ordering::SeqCst))
        }

        /// Ensures a private per-project `Xvnc` virtual display is running and returns its
        /// `(display_env, sock_path)`. Disables BOTH X11 TCP (`-nolisten tcp`) AND RFB TCP
        /// (`-rfbport -1`), exposing strictly a `0600` owner-only Unix domain socket.
        pub fn ensure_project_display(
            &self,
            project_slug: &str,
            width: u16,
            height: u16,
            browser_root: &Path,
            env: &Env,
        ) -> Result<(String, PathBuf), (String, String)> {
            if let Some(detail) = self.drain_pending_cleanup(project_slug) {
                return Err((
                    "browser-cleanup-pending".to_owned(),
                    format!("previous Xvnc viewer display is still stopping: {detail}"),
                ));
            }
            let stale = {
                let mut guard = self.displays.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(existing) = guard.get_mut(project_slug) {
                    if matches!(existing.tracked.child.try_wait(), Ok(None)) && existing.sock_path.exists() {
                        return Ok((existing.display_env.clone(), existing.sock_path.clone()));
                    }
                    guard.remove(project_slug)
                } else {
                    None
                }
            };
            if let Some(stale) = stale {
                if let Some(detail) = self.stop_or_retain_display(project_slug, stale.tracked) {
                    return Err((
                        "browser-cleanup-pending".to_owned(),
                        format!("stale Xvnc viewer display did not exit cleanly: {detail}"),
                    ));
                }
            }

            let Some(xvnc_bin) = find_xvnc(env) else {
                return Err(("viewer-unavailable".to_owned(), XVNC_MISSING_MESSAGE.to_owned()));
            };

            let display_num = self.pick_free_display_num();
            let display_env = format!(":{display_num}");
            let (viewer_dir, sock_path) = create_viewer_socket_dir(browser_root)
                .map_err(|e| ("viewer-start-failed".to_owned(), format!("failed to prepare viewer socket dir: {e}")))?;

            let args: Vec<OsString> = vec![
                OsString::from(&display_env),
                OsString::from("-geometry"),
                OsString::from(format!("{width}x{height}")),
                OsString::from("-depth"),
                OsString::from("24"),
                // Disable RFB TCP listener (`5900+N`) completely: Unix domain socket ONLY!
                OsString::from("-rfbport"),
                OsString::from("-1"),
                OsString::from("-rfbunixpath"),
                sock_path.as_os_str().to_os_string(),
                OsString::from("-rfbunixmode"),
                OsString::from("0600"),
                OsString::from("-nolisten"),
                OsString::from("tcp"),
                OsString::from("-SecurityTypes"),
                OsString::from("None"),
                OsString::from("-AcceptCutText=0"),
                OsString::from("-SendCutText=0"),
                OsString::from("-NeverShared"),
                OsString::from("-DisconnectClients=1"),
            ];

            let mut child_env: Vec<(OsString, OsString)> = Vec::new();
            child_env.push((OsString::from("PATH"), crate::found::programs_path(env)));
            if let Some(home) = env.user_home() {
                child_env.push((OsString::from("HOME"), home.into_os_string()));
            }
            child_env.push((OsString::from("TMPDIR"), viewer_dir.as_os_str().to_os_string()));

            let mut tracked = spawn_tracked(TrackedSpawn {
                kind: OwnedProcessKind::ViewerXvnc,
                program: xvnc_bin,
                args,
                cwd: Some(viewer_dir.clone()),
                env: child_env,
                clear_env: true,
                stdio: SpawnStdio::NullAll,
                hide_window: true,
                browser_root: browser_root.to_path_buf(),
                owned_temp_root: Some(viewer_dir.clone()),
            })
            .map_err(|e| {
                let _ = remove_owned_temp_dir(browser_root, &viewer_dir);
                ("viewer-start-failed".to_owned(), format!("failed to spawn Xvnc: {e}"))
            })?;

            // Wait for the private Unix socket to appear, failing early if Xvnc exits.
            let deadline = Instant::now() + XVNC_READY_TIMEOUT;
            let mut ready = false;
            while Instant::now() < deadline {
                if sock_path.exists() {
                    ready = true;
                    break;
                }
                if let Ok(Some(status)) = tracked.child.try_wait() {
                    let _ = self.stop_or_retain_display(project_slug, tracked);
                    return Err((
                        "viewer-start-failed".to_owned(),
                        format!("Xvnc exited before binding its private socket (status: {status})"),
                    ));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            if !ready {
                let _ = self.stop_or_retain_display(project_slug, tracked);
                return Err((
                    "viewer-start-failed".to_owned(),
                    "timed out waiting for private Xvnc Unix socket".to_owned(),
                ));
            }

            {
                use std::os::unix::fs::PermissionsExt as _;
                let _ = std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600));
            }

            let mut guard = self.displays.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.insert(
                project_slug.to_owned(),
                ProjectDisplay { display_num, display_env: display_env.clone(), sock_path: sock_path.clone(), tracked },
            );
            Ok((display_env, sock_path))
        }

        /// Starts an authenticated RFB 3.8 viewer for `project_slug`, streaming `image/png`
        /// frames strictly to `owner.event_tx`.
        ///
        /// NEVER silently evicts another `conn_id`'s active viewer (`viewer-busy`); only the SAME
        /// `conn_id` restarting its own viewer may replace it.
        pub fn start_viewer(
            &self,
            project_slug: &str,
            cols: Option<u16>,
            rows: Option<u16>,
            browser_root: &Path,
            env: &Env,
            owner: ViewerOwner,
        ) -> Result<(BrowserViewerView, Vec<String>), (String, String)> {
            let _start_guard = self.start_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);

            // Check whether another connection already owns an active viewer for this project!
            {
                let guard = self.viewers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if guard.values().any(|v| {
                    v.project_slug == project_slug && !v.stop.load(Ordering::SeqCst) && v.owner_conn_id != owner.conn_id
                }) {
                    return Err((
                        "viewer-busy".to_owned(),
                        "another window already holds the active remote viewer for this project; stop it first"
                            .to_owned(),
                    ));
                }
            }

            let (req_w, req_h) = clamp_dimensions(cols, rows);
            let (_display, sock_path) = self.ensure_project_display(project_slug, req_w, req_h, browser_root, env)?;

            // Replace only any prior viewer belonging to the SAME `owner.conn_id` (or already stopped).
            let replaced_ids = self.detach_viewers_for_project(project_slug);

            let stream = connect_rfb_socket(&sock_path).map_err(|e| {
                ("viewer-connect-failed".to_owned(), format!("failed to connect to private Xvnc RFB socket: {e}"))
            })?;
            let (read_stream, fb_w, fb_h) = rfb_handshake(stream)
                .map_err(|e| ("viewer-handshake-failed".to_owned(), format!("RFB 3.8 handshake failed: {e}")))?;

            let write_stream = read_stream
                .try_clone()
                .map_err(|e| ("viewer-connect-failed".to_owned(), format!("failed to clone RFB stream: {e}")))?;
            let _ = read_stream.set_read_timeout(Some(RFB_POLL_TIMEOUT));
            let _ = write_stream.set_write_timeout(Some(RFB_HANDSHAKE_TIMEOUT));

            let viewer_id = format!("v-{}", uuid::Uuid::new_v4().simple());
            let stop = Arc::new(AtomicBool::new(false));
            let write_arc = Arc::new(Mutex::new(write_stream));

            {
                let mut w = write_arc.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let _ = send_fb_update_request(&mut w, false, 0, 0, fb_w, fb_h);
            }

            let reader_handle = spawn_rfb_reader(
                viewer_id.clone(),
                read_stream,
                Arc::clone(&write_arc),
                fb_w,
                fb_h,
                Arc::clone(&stop),
                owner.event_tx,
            );

            let active = Arc::new(ActiveViewer {
                viewer_id: viewer_id.clone(),
                project_slug: project_slug.to_owned(),
                owner_conn_id: owner.conn_id,
                width: fb_w,
                height: fb_h,
                stop,
                write_stream: write_arc,
                button_mask: Mutex::new(0),
                held_modifiers: Mutex::new(0),
                reader_thread: Mutex::new(Some(reader_handle)),
            });

            self.viewers.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(viewer_id.clone(), active);

            Ok((
                BrowserViewerView {
                    viewer_id,
                    project_slug: project_slug.to_owned(),
                    active: true,
                    width: fb_w,
                    height: fb_h,
                },
                replaced_ids,
            ))
        }

        /// Forwards one owner input event to an active viewer after validating `owner_conn_id`.
        pub fn handle_input(
            &self,
            viewer_id: &str,
            owner_conn_id: u64,
            event: &BrowserViewerInputEvent,
        ) -> Result<(), (String, String)> {
            let viewer = {
                let guard = self.viewers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.get(viewer_id).cloned()
            }
            .ok_or_else(|| ("viewer-not-found".to_owned(), format!("unknown browser viewer {viewer_id}")))?;

            if viewer.owner_conn_id != owner_conn_id {
                return Err((
                    "not-allowed".to_owned(),
                    "browser viewer belongs to a different client connection".to_owned(),
                ));
            }
            if viewer.stop.load(Ordering::SeqCst) {
                return Err(("viewer-closed".to_owned(), "browser viewer is no longer active".to_owned()));
            }

            let clamp_xy = |x: u16, y: u16| -> (u16, u16) {
                (x.min(viewer.width.saturating_sub(1)), y.min(viewer.height.saturating_sub(1)))
            };
            let mut w = viewer.write_stream.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let res = match event {
                BrowserViewerInputEvent::MouseMove { x, y } => {
                    let (cx, cy) = clamp_xy(*x, *y);
                    let mask = *viewer.button_mask.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    send_pointer_event(&mut w, mask, cx, cy)
                }
                BrowserViewerInputEvent::MouseButton { x, y, button, pressed } => {
                    let (cx, cy) = clamp_xy(*x, *y);
                    let bit = 1u8 << (*button).min(7);
                    let mask = {
                        let mut m = viewer.button_mask.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        if *pressed {
                            *m |= bit;
                        } else {
                            *m &= !bit;
                        }
                        *m
                    };
                    send_pointer_event(&mut w, mask, cx, cy)
                }
                BrowserViewerInputEvent::Wheel { x, y, dx, dy } => {
                    let (cx, cy) = clamp_xy(*x, *y);
                    let base_mask = *viewer.button_mask.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    let mut wheel_bit = 0u8;
                    if *dy < 0 {
                        wheel_bit |= 1 << 3;
                    } else if *dy > 0 {
                        wheel_bit |= 1 << 4;
                    }
                    if *dx < 0 {
                        wheel_bit |= 1 << 5;
                    } else if *dx > 0 {
                        wheel_bit |= 1 << 6;
                    }
                    if wheel_bit != 0 {
                        send_pointer_event(&mut w, base_mask | wheel_bit, cx, cy)
                            .and_then(|()| send_pointer_event(&mut w, base_mask, cx, cy))
                    } else {
                        Ok(())
                    }
                }
                BrowserViewerInputEvent::Key { key, pressed, modifiers } => {
                    let mut held = viewer.held_modifiers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    let mut r = Ok(());
                    if *pressed {
                        let to_release = *held & !*modifiers;
                        let to_press = *modifiers & !*held;
                        if to_release != 0 {
                            r = send_modifier_keys(&mut w, to_release, false);
                        }
                        if r.is_ok() && to_press != 0 {
                            r = send_modifier_keys(&mut w, to_press, true);
                        }
                        if r.is_ok() {
                            *held = *modifiers;
                            if let Some(sym) = map_key_to_x11_keysym(key) {
                                r = send_key_event(&mut w, true, sym);
                            }
                        }
                    } else {
                        if let Some(sym) = map_key_to_x11_keysym(key) {
                            r = send_key_event(&mut w, false, sym);
                        }
                        let to_release = *held | *modifiers;
                        if r.is_ok() && to_release != 0 {
                            r = send_modifier_keys(&mut w, to_release, false);
                        }
                        *held = 0;
                    }
                    r
                }
                BrowserViewerInputEvent::Text { text } => {
                    let mut r = Ok(());
                    for ch in text.chars().take(512) {
                        let sym = char_to_x11_keysym(ch);
                        r = send_key_event(&mut w, true, sym).and_then(|()| send_key_event(&mut w, false, sym));
                        if r.is_err() {
                            break;
                        }
                    }
                    r
                }
                BrowserViewerInputEvent::Resize { width, height } => {
                    let (w_clamped, h_clamped) = clamp_dimensions(Some(*width), Some(*height));
                    send_fb_update_request(
                        &mut w,
                        false,
                        0,
                        0,
                        w_clamped.min(viewer.width),
                        h_clamped.min(viewer.height),
                    )
                }
            };

            if res.is_ok() {
                let _ = send_fb_update_request(&mut w, true, 0, 0, viewer.width, viewer.height);
            }
            res.map_err(|e| ("viewer-input-failed".to_owned(), format!("failed to forward viewer input: {e}")))
        }

        /// Stops one viewer by ID after validating that `owner_conn_id` matches the viewer's owner,
        /// tearing down its RFB reader, `Xvnc` process tree, and private socket directory.
        pub fn stop_viewer_for_owner(&self, viewer_id: &str, owner_conn_id: u64) -> Result<(), (String, String)> {
            let active = {
                let mut guard = self.viewers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let Some(existing) = guard.get(viewer_id) else {
                    return Err(("viewer-not-found".to_owned(), format!("unknown browser viewer {viewer_id}")));
                };
                if existing.owner_conn_id != owner_conn_id {
                    return Err((
                        "not-allowed".to_owned(),
                        "browser viewer belongs to a different client connection".to_owned(),
                    ));
                }
                guard.remove(viewer_id)
            };

            if let Some(v) = active {
                v.shutdown();
                let _ = self.stop_display_for_project(&v.project_slug);
            }
            Ok(())
        }

        /// Immediately tears down all viewers and the `Xvnc` display for `project_slug` (retrying
        /// any previously retained `CleanupPending` `Xvnc` child handles as well). Returns
        /// `(stopped_viewer_ids, pending_cleanup_detail)`.
        pub fn stop_project(&self, project_slug: &str) -> (Vec<String>, Option<String>) {
            let removed = self.detach_viewers_for_project(project_slug);
            let mut pending = self.drain_pending_cleanup(project_slug);
            if let Some(detail) = self.stop_display_for_project(project_slug) {
                pending.get_or_insert(detail);
            }
            (removed, pending)
        }

        /// Tears down all viewers (and their displays) owned by `conn_id` on client disconnect.
        /// Returns `(stopped_viewer_ids, affected_project_slugs)` so the caller can also tear down
        /// the project's headless manual browser session.
        pub fn stop_for_conn(&self, conn_id: u64) -> (Vec<String>, Vec<String>) {
            let matched: Vec<Arc<ActiveViewer>> = {
                let mut guard = self.viewers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let ids: Vec<String> =
                    guard.iter().filter(|(_, v)| v.owner_conn_id == conn_id).map(|(id, _)| id.clone()).collect();
                ids.into_iter().filter_map(|id| guard.remove(&id)).collect()
            };
            let mut stopped_ids = Vec::with_capacity(matched.len());
            let mut affected_projects = Vec::new();
            for v in matched {
                stopped_ids.push(v.viewer_id.clone());
                if !affected_projects.contains(&v.project_slug) {
                    affected_projects.push(v.project_slug.clone());
                }
                v.shutdown();
                let _ = self.stop_display_for_project(&v.project_slug);
            }
            (stopped_ids, affected_projects)
        }

        /// Tears down every active viewer and every `Xvnc` display (called on host shutdown),
        /// retaining any `CleanupPending` handles rather than prematurely deleting socket dirs.
        pub fn stop_all(&self) -> usize {
            let viewers: Vec<Arc<ActiveViewer>> = {
                let mut guard = self.viewers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.drain().map(|(_, v)| v).collect()
            };
            let viewer_count = viewers.len();
            for v in viewers {
                v.shutdown();
            }
            let pending_slugs: Vec<String> = {
                let guard = self.pending_cleanup.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.keys().cloned().collect()
            };
            for slug in pending_slugs {
                let _ = self.drain_pending_cleanup(&slug);
            }
            let displays: Vec<(String, ProjectDisplay)> = {
                let mut guard = self.displays.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.drain().collect()
            };
            let display_count = displays.len();
            for (slug, d) in displays {
                let _ = self.stop_or_retain_display(&slug, d.tracked);
            }
            viewer_count.max(display_count)
        }

        fn detach_viewers_for_project(&self, project_slug: &str) -> Vec<String> {
            let matched: Vec<Arc<ActiveViewer>> = {
                let mut guard = self.viewers.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let ids: Vec<String> =
                    guard.iter().filter(|(_, v)| v.project_slug == project_slug).map(|(id, _)| id.clone()).collect();
                ids.into_iter().filter_map(|id| guard.remove(&id)).collect()
            };
            let mut ids = Vec::with_capacity(matched.len());
            for v in matched {
                ids.push(v.viewer_id.clone());
                v.shutdown();
            }
            ids
        }

        fn stop_display_for_project(&self, project_slug: &str) -> Option<String> {
            let display = {
                let mut guard = self.displays.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                guard.remove(project_slug)
            };
            match display {
                Some(d) => self.stop_or_retain_display(project_slug, d.tracked),
                None => None,
            }
        }

        fn pick_free_display_num(&self) -> u16 {
            let in_use: Vec<u16> = self
                .displays
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .values()
                .map(|d| d.display_num)
                .collect();
            for n in 90u16..=199u16 {
                if in_use.contains(&n) {
                    continue;
                }
                let lock = PathBuf::from(format!("/tmp/.X{n}-lock"));
                let sock = PathBuf::from(format!("/tmp/.X11-unix/X{n}"));
                if !lock.exists() && !sock.exists() {
                    return n;
                }
            }
            99
        }
    }

    impl Drop for ViewerManager {
        fn drop(&mut self) {
            let _ = self.stop_all();
        }
    }

    fn create_viewer_socket_dir(browser_root: &Path) -> std::io::Result<(PathBuf, PathBuf)> {
        let short = &uuid::Uuid::new_v4().simple().to_string()[..8];
        let preferred_dir = browser_root.join("viewers").join(format!("v-{short}"));
        let preferred_sock = preferred_dir.join("r.sock");
        // Keep Unix domain socket path strictly <= 96 bytes (macOS `sun_path` limit is 104 bytes).
        if preferred_sock.as_os_str().len() <= 96 {
            ensure_private_dir(&preferred_dir)?;
            return Ok((preferred_dir, preferred_sock));
        }
        let fallback_dir = std::env::temp_dir().join(format!("cf4v-{short}"));
        let fallback_sock = fallback_dir.join("r.sock");
        if fallback_sock.as_os_str().len() <= 96 {
            ensure_private_dir(&fallback_dir)?;
            return Ok((fallback_dir, fallback_sock));
        }
        let short_dir = PathBuf::from("/tmp").join(format!("cf4v-{short}"));
        let short_sock = short_dir.join("r.sock");
        ensure_private_dir(&short_dir)?;
        Ok((short_dir, short_sock))
    }

    fn connect_rfb_socket(sock_path: &Path) -> std::io::Result<UnixStream> {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            match UnixStream::connect(sock_path) {
                Ok(stream) => {
                    let _ = stream.set_read_timeout(Some(RFB_HANDSHAKE_TIMEOUT));
                    let _ = stream.set_write_timeout(Some(RFB_HANDSHAKE_TIMEOUT));
                    return Ok(stream);
                }
                Err(err) if Instant::now() < deadline => {
                    if matches!(err.kind(), std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound) {
                        std::thread::sleep(Duration::from_millis(25));
                        continue;
                    }
                    return Err(err);
                }
                Err(err) => return Err(err),
            }
        }
    }

    /// Completes RFB 3.8 handshake, sets 32bpp little-endian RGBX pixel format and Raw encoding.
    fn rfb_handshake(mut stream: UnixStream) -> std::io::Result<(UnixStream, u16, u16)> {
        let mut srv_ver = [0u8; 12];
        stream.read_exact(&mut srv_ver)?;
        if !srv_ver.starts_with(b"RFB ") {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid RFB server banner"));
        }
        stream.write_all(b"RFB 003.008\n")?;
        stream.flush()?;

        let mut count_buf = [0u8; 1];
        stream.read_exact(&mut count_buf)?;
        let count = usize::from(count_buf[0]);
        if count == 0 {
            let reason = read_rfb_string(&mut stream, 512)?;
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("RFB server rejected connection: {reason}"),
            ));
        }
        let mut types = vec![0u8; count];
        stream.read_exact(&mut types)?;
        if !types.contains(&1u8) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "RFB server does not offer SecurityType None over private Unix socket",
            ));
        }
        stream.write_all(&[1u8])?;
        stream.flush()?;

        let mut sec_result = [0u8; 4];
        stream.read_exact(&mut sec_result)?;
        if u32::from_be_bytes(sec_result) != 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "RFB security handshake failed"));
        }

        stream.write_all(&[0u8])?;
        stream.flush()?;

        let mut init_hdr = [0u8; 24];
        stream.read_exact(&mut init_hdr)?;
        let width = u16::from_be_bytes([init_hdr[0], init_hdr[1]]).clamp(1, 3840);
        let height = u16::from_be_bytes([init_hdr[2], init_hdr[3]]).clamp(1, 2160);
        let name_len = usize::try_from(u32::from_be_bytes([init_hdr[20], init_hdr[21], init_hdr[22], init_hdr[23]]))
            .unwrap_or(0)
            .min(MAX_SERVER_NAME_BYTES);
        if name_len > 0 {
            let mut skip = vec![0u8; name_len];
            stream.read_exact(&mut skip)?;
        }

        let set_pf: [u8; 20] = [
            0, 0, 0, 0, // message type 0 + 3 padding
            32, 24, 0, 1, // bpp=32, depth=24, big_endian=0, true_colour=1
            0, 255, // red_max=255
            0, 255, // green_max=255
            0, 255, // blue_max=255
            0, 8, 16, // red_shift=0, green_shift=8, blue_shift=16
            0, 0, 0, // padding
        ];
        stream.write_all(&set_pf)?;

        let set_enc: [u8; 8] = [2, 0, 0, 1, 0, 0, 0, 0];
        stream.write_all(&set_enc)?;
        stream.flush()?;

        Ok((stream, width, height))
    }

    fn read_rfb_string(stream: &mut UnixStream, cap: usize) -> std::io::Result<String> {
        let mut len_buf = [0u8; 4];
        stream.read_exact(&mut len_buf)?;
        let len = usize::try_from(u32::from_be_bytes(len_buf)).unwrap_or(0).min(cap);
        let mut bytes = vec![0u8; len];
        if len > 0 {
            stream.read_exact(&mut bytes)?;
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn send_fb_update_request(
        stream: &mut UnixStream,
        incremental: bool,
        x: u16,
        y: u16,
        width: u16,
        height: u16,
    ) -> std::io::Result<()> {
        let mut msg = [0u8; 10];
        msg[0] = 3;
        msg[1] = u8::from(incremental);
        msg[2..4].copy_from_slice(&x.to_be_bytes());
        msg[4..6].copy_from_slice(&y.to_be_bytes());
        msg[6..8].copy_from_slice(&width.to_be_bytes());
        msg[8..10].copy_from_slice(&height.to_be_bytes());
        stream.write_all(&msg)?;
        stream.flush()
    }

    fn send_pointer_event(stream: &mut UnixStream, button_mask: u8, x: u16, y: u16) -> std::io::Result<()> {
        let mut msg = [0u8; 6];
        msg[0] = 5;
        msg[1] = button_mask;
        msg[2..4].copy_from_slice(&x.to_be_bytes());
        msg[4..6].copy_from_slice(&y.to_be_bytes());
        stream.write_all(&msg)?;
        stream.flush()
    }

    fn send_key_event(stream: &mut UnixStream, down: bool, keysym: u32) -> std::io::Result<()> {
        let mut msg = [0u8; 8];
        msg[0] = 4;
        msg[1] = u8::from(down);
        msg[4..8].copy_from_slice(&keysym.to_be_bytes());
        stream.write_all(&msg)?;
        stream.flush()
    }

    fn send_modifier_keys(stream: &mut UnixStream, modifiers: u8, down: bool) -> std::io::Result<()> {
        let pairs = [(1u8 << 0, 0xffe1u32), (1u8 << 1, 0xffe3), (1u8 << 2, 0xffe9), (1u8 << 3, 0xffeb)];
        for (bit, sym) in pairs {
            if modifiers & bit != 0 {
                send_key_event(stream, down, sym)?;
            }
        }
        Ok(())
    }

    fn spawn_rfb_reader(
        viewer_id: String,
        mut read_stream: UnixStream,
        write_stream: Arc<Mutex<UnixStream>>,
        fb_w: u16,
        fb_h: u16,
        stop: Arc<AtomicBool>,
        event_tx: tokio::sync::mpsc::Sender<HostEvent>,
    ) -> std::thread::JoinHandle<()> {
        std::thread::Builder::new()
            .name("cf-browser-rfb".to_owned())
            .spawn(move || {
                let mut rgb24 = vec![0u8; usize::from(fb_w) * usize::from(fb_h) * 3];
                let mut seq: u64 = 0;
                let mut last_req = Instant::now();
                let mut msg_type = [0u8; 1];

                while !stop.load(Ordering::SeqCst) {
                    match read_stream.read_exact(&mut msg_type) {
                        Ok(()) => {}
                        Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                            if last_req.elapsed() >= Duration::from_millis(150) {
                                if let Ok(mut w) = write_stream.lock() {
                                    let _ = send_fb_update_request(&mut w, true, 0, 0, fb_w, fb_h);
                                }
                                last_req = Instant::now();
                            }
                            continue;
                        }
                        Err(_) => break,
                    }

                    match msg_type[0] {
                        0 => {
                            let mut hdr = [0u8; 3];
                            if read_stream.read_exact(&mut hdr).is_err() {
                                break;
                            }
                            let num_rects = u16::from_be_bytes([hdr[1], hdr[2]]);
                            let mut updated = false;
                            let mut failed = false;
                            for _ in 0..num_rects {
                                let mut rh = [0u8; 12];
                                if read_stream.read_exact(&mut rh).is_err() {
                                    failed = true;
                                    break;
                                }
                                let rx = usize::from(u16::from_be_bytes([rh[0], rh[1]]));
                                let ry = usize::from(u16::from_be_bytes([rh[2], rh[3]]));
                                let rw = usize::from(u16::from_be_bytes([rh[4], rh[5]]));
                                let rh_px = usize::from(u16::from_be_bytes([rh[6], rh[7]]));
                                let encoding = i32::from_be_bytes([rh[8], rh[9], rh[10], rh[11]]);

                                if encoding != 0 {
                                    failed = true;
                                    break;
                                }
                                let raw_bytes = rw.saturating_mul(rh_px).saturating_mul(4);
                                if raw_bytes > MAX_RAW_RECT_BYTES {
                                    failed = true;
                                    break;
                                }
                                let mut buf = vec![0u8; raw_bytes];
                                if raw_bytes > 0 && read_stream.read_exact(&mut buf).is_err() {
                                    failed = true;
                                    break;
                                }

                                let fb_w_usize = usize::from(fb_w);
                                let fb_h_usize = usize::from(fb_h);
                                for py in 0..rh_px {
                                    let dy = ry + py;
                                    if dy >= fb_h_usize {
                                        continue;
                                    }
                                    for px in 0..rw {
                                        let dx = rx + px;
                                        if dx >= fb_w_usize {
                                            continue;
                                        }
                                        let si = (py * rw + px) * 4;
                                        let di = (dy * fb_w_usize + dx) * 3;
                                        rgb24[di] = buf[si];
                                        rgb24[di + 1] = buf[si + 1];
                                        rgb24[di + 2] = buf[si + 2];
                                    }
                                }
                                updated = true;
                            }
                            if failed {
                                break;
                            }
                            if updated {
                                let (out_w, out_h, png) = encode_bounded_rgb24_png(fb_w, fb_h, &rgb24);
                                seq = seq.saturating_add(1);
                                let ev = HostEvent::BrowserViewerFrame {
                                    viewer_id: viewer_id.clone(),
                                    seq,
                                    width: out_w,
                                    height: out_h,
                                    mime: "image/png".to_owned(),
                                    data_base64: STANDARD.encode(png),
                                };
                                match event_tx.try_send(ev) {
                                    Ok(()) => {}
                                    Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {}
                                    Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => break,
                                }
                            }
                            if !stop.load(Ordering::SeqCst) {
                                if let Ok(mut w) = write_stream.lock() {
                                    let _ = send_fb_update_request(&mut w, true, 0, 0, fb_w, fb_h);
                                }
                                last_req = Instant::now();
                            }
                        }
                        1 => {
                            let mut hdr = [0u8; 5];
                            if read_stream.read_exact(&mut hdr).is_err() {
                                break;
                            }
                            let count = usize::from(u16::from_be_bytes([hdr[3], hdr[4]]));
                            let mut skip = vec![0u8; count * 6];
                            if read_stream.read_exact(&mut skip).is_err() {
                                break;
                            }
                        }
                        2 => {}
                        3 => {
                            let mut hdr = [0u8; 7];
                            if read_stream.read_exact(&mut hdr).is_err() {
                                break;
                            }
                            let len = usize::try_from(u32::from_be_bytes([hdr[3], hdr[4], hdr[5], hdr[6]]))
                                .unwrap_or(0)
                                .min(1024 * 1024);
                            let mut skip = vec![0u8; len];
                            if len > 0 && read_stream.read_exact(&mut skip).is_err() {
                                break;
                            }
                        }
                        _ => break,
                    }
                }
                stop.store(true, Ordering::SeqCst);
            })
            .unwrap_or_else(|_| std::thread::spawn(|| {}))
    }
}

#[cfg(not(unix))]
mod non_unix_impl {
    use super::*;

    #[derive(Default)]
    pub struct ViewerManager;

    impl ViewerManager {
        pub fn active_display_for_project(&self, _project_slug: &str) -> Option<String> {
            None
        }

        pub fn has_active_viewer_for_project(&self, _project_slug: &str) -> bool {
            false
        }

        pub fn ensure_project_display(
            &self,
            _project_slug: &str,
            _width: u16,
            _height: u16,
            _browser_root: &Path,
            _env: &Env,
        ) -> Result<(String, PathBuf), (String, String)> {
            Err(("viewer-unavailable".to_owned(), XVNC_MISSING_MESSAGE.to_owned()))
        }

        pub fn start_viewer(
            &self,
            _project_slug: &str,
            _cols: Option<u16>,
            _rows: Option<u16>,
            _browser_root: &Path,
            _env: &Env,
            _owner: ViewerOwner,
        ) -> Result<(BrowserViewerView, Vec<String>), (String, String)> {
            Err((
                "viewer-unavailable".to_owned(),
                "Interactive Xvnc browser viewer is only required on headless Linux hosts; use the native desktop browser window on this OS.".to_owned(),
            ))
        }

        pub fn handle_input(
            &self,
            _viewer_id: &str,
            _owner_conn_id: u64,
            _event: &BrowserViewerInputEvent,
        ) -> Result<(), (String, String)> {
            Err(("viewer-not-found".to_owned(), "no active interactive browser viewer on this host".to_owned()))
        }

        pub fn stop_viewer_for_owner(&self, _viewer_id: &str, _owner_conn_id: u64) -> Result<(), (String, String)> {
            Err(("viewer-not-found".to_owned(), "no active interactive browser viewer on this host".to_owned()))
        }

        pub fn has_pending_cleanup(&self, _project_slug: &str) -> bool {
            false
        }

        pub fn stop_project(&self, _project_slug: &str) -> (Vec<String>, Option<String>) {
            (Vec::new(), None)
        }

        pub fn stop_for_conn(&self, _conn_id: u64) -> (Vec<String>, Vec<String>) {
            (Vec::new(), Vec::new())
        }

        pub fn stop_all(&self) -> usize {
            0
        }
    }
}

#[cfg(not(unix))]
pub use non_unix_impl::ViewerManager;
#[cfg(unix)]
pub use unix_impl::ViewerManager;
