# Removing `cf3-import` (ConsensFlow 3 Migration Support)

`cf3-import` is intentionally isolated so it can be deleted cleanly once ConsensFlow 3 migration is no longer needed.

## 4-Step Removal

1. **Delete the crate and workspace member:**
   - Delete `crates/cf3-import/`.
   - Remove `"crates/cf3-import"` from `[workspace].members` and `cf3-import` from `[workspace.dependencies]` in root `Cargo.toml`.

2. **Remove the feature flag from `cf-host` and `cf4`:**
   - Remove `cf3-migration` from `[features]` and the optional `cf3-import` dependency from `crates/cf-host/Cargo.toml` and `crates/cf4/Cargo.toml`.
   - Remove the `#[cfg(feature = "cf3-migration")]` capability line and handler branch in `crates/cf-host/src/server.rs` (leaving the clean unsupported-error reply until the next protocol bump, or removing the RPC arms together in Step 4).

3. **Remove the UI dialog and CLI subcommand:**
   - Delete `apps/ui/src/app/dialogs/ImportCf3Dialog.tsx` and `apps/ui/src/app/importCf3.test.tsx`.
   - Remove the capability-gated `"Import from CF3…"` button and dialog branch in `apps/ui/src/app/App.tsx`.
   - Remove `cf4 migrate cf3` handling from `crates/cf4/src/`.

4. **(Optional, on next protocol version bump) Remove wire types:**
   - Remove `MigrationPreviewCf3`, `MigrationImportCf3`, `Cf3ProjectPreview`, `Cf3MemberPreview`, `Cf3ImportedProject`, and `Cf3SkippedProject` from `crates/cf-proto/src/host.rs` and `crates/cf-proto/src/lib.rs`, then regenerate `apps/ui/src/bindings/`.

> **Instant build-time strip (0 code edits):** Build with `--no-default-features` on `cf-host` / `cf4` (`cargo check -p cf-host -p cf4 --no-default-features`). The host stops compiling `cf3-import` and stops advertising the `"cf3-import"` capability, which automatically hides the UI import button.
