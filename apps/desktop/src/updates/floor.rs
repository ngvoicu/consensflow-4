//! The OS floor of an update: the running system's version, read without a subprocess, and
//! whether it meets a release's minimum. Every unknown answers "no": a version that cannot be
//! read or parsed never lets an update through.

use cf_host::desktop_feed::parse_os_version;

/// A dotted OS version (`1..=3` parts of `1..=9` ASCII digits), padded to three parts.
/// `None` for anything else, and for a part with a leading zero (`015`, `15.04`): the feed's
/// parser reads those, but no system writes them, so here they fail closed.
pub fn parse_floor(raw: &str) -> Option<[u32; 3]> {
    if raw.split('.').any(|part| part.len() > 1 && part.starts_with('0')) {
        return None;
    }
    let parts = parse_os_version(raw).ok()?;
    match parts.as_slice() {
        [major, minor, patch] => Some([*major, *minor, *patch]),
        _ => None,
    }
}

/// Whether the system version `actual` is at least `floor`. False when `actual` is unknown,
/// empty or malformed, and false when `floor` is malformed.
#[allow(
    dead_code,
    reason = "the feed's own floor is checked in cf_host::desktop_feed; kept for the installers of Phase 4"
)]
pub fn meets_floor(actual: Option<&str>, floor: &str) -> bool {
    let Some(actual) = actual.and_then(parse_floor) else {
        return false;
    };
    let Some(floor) = parse_floor(floor) else {
        return false;
    };
    actual >= floor
}

/// The running system's version, such as `"15.4.1"` on a Mac or `"10.0.26100"` on Windows.
/// `None` where it cannot be read, does not parse, or on any other system.
pub fn current_os_version() -> Option<String> {
    let raw = read_os_version()?;
    parse_floor(&raw)?;
    Some(raw)
}

/// The running Mac's major version (`15` for macOS 15.4.1); `None` elsewhere or when unknown.
#[cfg_attr(not(target_os = "macos"), allow(dead_code, reason = "macOS only; tested on every system"))]
pub fn current_macos_major() -> Option<u32> {
    if cfg!(target_os = "macos") {
        current_os_version().and_then(|v| parse_floor(&v)).map(|[major, _, _]| major)
    } else {
        None
    }
}

/// The longest `kern.osproductversion` accepted, terminating NUL included.
#[cfg(target_os = "macos")]
const MAX_SYSCTL_BYTES: usize = 128;

#[cfg(target_os = "macos")]
fn read_os_version() -> Option<String> {
    let name = c"kern.osproductversion";
    let mut size: libc::size_t = 0;
    // SAFETY: a NUL-terminated name, a null buffer and a valid size pointer ask only for the
    // value's length.
    let rc = unsafe { libc::sysctlbyname(name.as_ptr(), std::ptr::null_mut(), &mut size, std::ptr::null_mut(), 0) };
    if rc != 0 || size == 0 || size > MAX_SYSCTL_BYTES {
        return None;
    }
    let mut buf = [0u8; MAX_SYSCTL_BYTES];
    let mut len: libc::size_t = buf.len();
    // SAFETY: `buf` is writable for `len` bytes, and `len` tells the kernel so.
    let rc = unsafe { libc::sysctlbyname(name.as_ptr(), buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) };
    if rc != 0 || len > buf.len() {
        return None;
    }
    let raw = std::str::from_utf8(buf.get(..len)?).ok()?;
    let trimmed = raw.trim_end_matches(|c: char| c == '\0' || c.is_whitespace());
    Some(trimmed.to_owned())
}

/// `RTL_OSVERSIONINFOW`. `RtlGetVersion` reports the true version, where `GetVersionExW`
/// reports 6.2 to a program whose manifest does not name the newer system.
#[cfg(windows)]
#[repr(C)]
struct OsVersionInfoW {
    dw_os_version_info_size: u32,
    dw_major_version: u32,
    dw_minor_version: u32,
    dw_build_number: u32,
    dw_platform_id: u32,
    sz_csd_version: [u16; 128],
}

#[cfg(windows)]
#[link(name = "ntdll")]
unsafe extern "system" {
    fn RtlGetVersion(info: *mut OsVersionInfoW) -> i32;
}

#[cfg(windows)]
fn read_os_version() -> Option<String> {
    let mut info = OsVersionInfoW {
        dw_os_version_info_size: std::mem::size_of::<OsVersionInfoW>() as u32,
        dw_major_version: 0,
        dw_minor_version: 0,
        dw_build_number: 0,
        dw_platform_id: 0,
        sz_csd_version: [0; 128],
    };
    // SAFETY: `info` is a properly sized, writable RTL_OSVERSIONINFOW with its size field set.
    let status = unsafe { RtlGetVersion(&mut info) };
    if status != 0 {
        return None;
    }
    Some(format!("{}.{}.{}", info.dw_major_version, info.dw_minor_version, info.dw_build_number))
}

#[cfg(not(any(target_os = "macos", windows)))]
fn read_os_version() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_two_and_three_part_versions_parse_padded() {
        assert_eq!(parse_floor("15"), Some([15, 0, 0]));
        assert_eq!(parse_floor("15.4"), Some([15, 4, 0]));
        assert_eq!(parse_floor("10.0.26100"), Some([10, 0, 26100]));
        assert_eq!(parse_floor("999999999.0.1"), Some([999_999_999, 0, 1]));
    }

    #[test]
    fn malformed_versions_are_refused() {
        for raw in
            ["", "1234567890", "1.2.3.4", "-1", "15.-4", "15a", "v15", "15.", ".15", "15..1", " 15", "15 ", "١٥", "+15"]
        {
            assert_eq!(parse_floor(raw), None, "{raw:?}");
        }
    }

    #[test]
    fn leading_zeros_are_refused_but_a_lone_zero_is_not() {
        for raw in ["015", "15.04", "10.0.0261", "00"] {
            assert_eq!(parse_floor(raw), None, "{raw:?}");
        }
        assert_eq!(parse_floor("0"), Some([0, 0, 0]));
        assert_eq!(parse_floor("10.0.0"), Some([10, 0, 0]));
        assert!(!meets_floor(Some("015"), "1"));
        assert!(!meets_floor(Some("15"), "015"));
    }

    #[test]
    fn floors_compare_part_by_part() {
        assert!(meets_floor(Some("15.4.1"), "15"));
        assert!(meets_floor(Some("15"), "15.0.0"));
        assert!(meets_floor(Some("10.0.26100"), "10.0.17763"));
        assert!(meets_floor(Some("15.10"), "15.9"));
        assert!(!meets_floor(Some("14.7.9"), "15"));
        assert!(!meets_floor(Some("10.0.17762"), "10.0.17763"));
    }

    #[test]
    fn an_unknown_or_malformed_version_never_meets_a_floor() {
        assert!(!meets_floor(None, "1"));
        assert!(!meets_floor(Some(""), "1"));
        assert!(!meets_floor(Some("fifteen"), "1"));
        assert!(!meets_floor(Some("15.4.1.2"), "1"));
        assert!(!meets_floor(Some("15.4.1"), ""));
        assert!(!meets_floor(Some("15.4.1"), "15.x"));
        assert!(!meets_floor(Some("15.4.1"), "1.2.3.4"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn this_mac_reports_its_version() {
        let version = current_os_version().expect("kern.osproductversion");
        assert!(parse_floor(&version).is_some(), "{version:?}");
        assert!(current_macos_major().unwrap() >= 11);
        assert!(meets_floor(Some(&version), "11"));
    }

    #[cfg(windows)]
    #[test]
    fn this_windows_reports_its_version() {
        let version = current_os_version().expect("RtlGetVersion");
        assert!(parse_floor(&version).unwrap()[0] >= 10);
        assert_eq!(current_macos_major(), None);
    }

    #[cfg(not(any(target_os = "macos", windows)))]
    #[test]
    fn other_systems_report_no_version() {
        assert_eq!(current_os_version(), None);
        assert_eq!(current_macos_major(), None);
    }
}
