//! Embeds Windows PE `VS_VERSION_INFO` metadata strictly into `cf-host.exe` (via `compile_for`
//! so downstream binary crates linking `cf-host` as a library, such as `cf-desktop`, never receive
//! a duplicate `.res` resource). No-op on non-Windows targets (`REL-06`).

#[allow(
    clippy::disallowed_methods,
    clippy::print_stdout,
    reason = "Cargo build-script target metadata and rerun-if-changed protocol"
)]
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let version = env!("CARGO_PKG_VERSION");
    let mut res = tauri_winres::WindowsResource::new();
    res.set("ProductName", "ConsensFlow 4")
        .set("ProductVersion", version)
        .set("FileVersion", version)
        .set("CompanyName", "Gabriel Voicu")
        .set("LegalCopyright", "Copyright (c) 2026 Gabriel Voicu (MIT)")
        .set("FileDescription", "ConsensFlow 4 Host Daemon")
        .set("InternalName", "cf-host")
        .set("OriginalFilename", "cf-host.exe");
    if let Err(err) = res.compile_for(&["cf-host"]) {
        panic!("failed to embed Windows version info for cf-host.exe: {err}");
    }
}
