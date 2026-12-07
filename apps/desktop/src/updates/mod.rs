//! The window's own updates: how it was installed, and so whether it looks for an update and
//! may install one itself; the person's channel; and the [`manager::UpdateManager`] that checks the signed
//! feed, downloads a verified file, and hands it to the installer.

pub mod floor;
pub mod install_kind;
pub mod manager;
pub mod prefs;
