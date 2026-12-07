//! Embeds Windows PE `VS_VERSION_INFO` metadata strictly into `cf4.exe` (`REL-06`).
//! No-op on non-Windows targets.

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
        .set("FileDescription", "ConsensFlow 4 CLI and Board MCP Server")
        .set("InternalName", "cf4")
        .set("OriginalFilename", "cf4.exe");
    if let Err(err) = res.compile_for(&["cf4"]) {
        panic!("failed to embed Windows version info for cf4.exe: {err}");
    }
}
