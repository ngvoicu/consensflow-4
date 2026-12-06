//! Opens a checked web link (`http:` or `https:`) in the person's default browser.
//!
//! Used by terminal panes (Cmd+click on macOS, Ctrl+click elsewhere, for both OSC 8 and plain
//! visible web addresses) and UI document links (`History`, `TaskDrawer`, `Inbox`), since Tauri's
//! webview does not follow `target="_blank"` links on its own. Any non-HTTP(S) scheme (`file:`,
//! `javascript:`, `data:`, custom schemes), control character, or oversized URL is refused here
//! regardless of what the page checked.

use tauri::Url;

/// Maximum allowed URL length in Unicode scalar values.
const MAX_CHARS: usize = 2048;

/// Validates `address` and returns the canonical parsed `http:` / `https:` URL.
///
/// Control characters are rejected before parsing because `url::Url::parse` silently strips
/// ASCII tabs and line breaks inside a URL string.
pub(crate) fn checked(address: &str) -> Result<Url, String> {
    if address.chars().count() > MAX_CHARS {
        return Err(format!("The address is longer than {MAX_CHARS} characters."));
    }
    if address.chars().any(char::is_control) {
        return Err("The address contains a control character.".to_owned());
    }
    let url = Url::parse(address).map_err(|_| "That is not a valid web address.".to_owned())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(format!("Only http and https addresses can be opened, not {}:", url.scheme()));
    }
    if !url.has_host() {
        return Err("That web address has no host.".to_owned());
    }
    Ok(url)
}

/// Validates `address` and passes its canonical representation to `opener`.
pub(crate) fn open_with(opener: impl FnOnce(&str) -> Result<(), String>, address: &str) -> Result<(), String> {
    opener(checked(address)?.as_str())
}

#[cfg(target_os = "macos")]
#[cfg_attr(test, allow(dead_code))]
#[allow(clippy::disallowed_methods, reason = "opens a validated URL via the OS browser launcher with no shell")]
fn system_open(address: &str) -> Result<(), String> {
    let status = std::process::Command::new("/usr/bin/open")
        .arg(address)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|why| format!("Could not start macOS open: {why}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!(
            "Could not open web address (exit {}).",
            status.code().map_or_else(|| "signal".to_owned(), |c| c.to_string())
        ))
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
#[cfg_attr(test, allow(dead_code))]
#[allow(clippy::disallowed_methods, reason = "opens a validated URL via the OS browser launcher with no shell")]
fn system_open(address: &str) -> Result<(), String> {
    std::process::Command::new("xdg-open")
        .arg(address)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|why| format!("Could not start xdg-open: {why}"))
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
fn system_open(address: &str) -> Result<(), String> {
    // Use `ShellExecuteW` directly with verb `open` and null parameters so Windows never parses
    // commas or `=` as explorer.exe command-line switches.
    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            hwnd: *mut std::ffi::c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }
    const SW_SHOWNORMAL: i32 = 1;
    let verb: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
    let file: Vec<u16> = address.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `verb` and `file` are NUL-terminated UTF-16 buffers alive across the call; optional
    // window/parameter/directory pointers are null per Win32 `ShellExecuteW` contract.
    let code = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if code > 32 {
        Ok(())
    } else {
        Err(format!("Windows could not open the web address (code {code})."))
    }
}

/// Tauri command: opens a validated `http:` / `https:` URL in the system browser.
#[tauri::command]
pub(crate) async fn open_link(url: String) -> Result<(), String> {
    #[cfg(test)]
    {
        checked(&url).map(|_| ())
    }
    #[cfg(not(test))]
    {
        tauri::async_runtime::spawn_blocking(move || open_with(system_open, &url))
            .await
            .map_err(|why| format!("open_link failed: {why}"))?
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn allows_http_and_https_preserving_query_and_fragment() {
        let mut seen = Vec::new();
        let addr = "https://example.com/path?a=1&b=hello%20world#sec-2";
        open_with(
            |u| {
                seen.push(u.to_owned());
                Ok(())
            },
            addr,
        )
        .unwrap();
        assert_eq!(seen, vec![addr]);

        let local = checked("http://localhost:5173/board").unwrap();
        assert_eq!(local.as_str(), "http://localhost:5173/board");
    }

    #[test]
    fn rejects_non_http_schemes_control_chars_and_oversized_urls() {
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/html,<h1>hi</h1>",
            "mailto:user@example.com",
            "ssh://host/path",
            "https://example.com/a\nb",
            "https://example.com/a\tb",
            "https://example.com/a\0b",
            "not a url",
            "http://",
        ] {
            assert!(checked(bad).is_err(), "expected refusal for {bad:?}");
        }
        let too_long = format!("https://example.com/{}", "a".repeat(MAX_CHARS));
        assert!(checked(&too_long).is_err());
    }
}
