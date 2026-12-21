# Third-Party Notices

ConsensFlow 4 itself is licensed under the [MIT License](LICENSE). It bundles or packages the following third-party components under their own open-source licenses:

- **Mermaid (`apps/ui/src/vendor/mermaid.js`, v11.0.0)** — Licensed under the MIT License (`https://github.com/mermaid-js/mermaid`, Copyright © Knut Sveidqvist). Bundled for offline diagram rendering in the built-in Specs viewer.
- **Microsoft Windows Console ConPTY (`conpty.dll`, `OpenConsole.exe`, Windows packages only)** — Downloaded with pinned SHA-256 verification from Microsoft's `Microsoft.Windows.Console.ConPTY` package (`crates/cf-conpty`) and shipped beside its `OpenConsole-LICENSE.txt` (MIT License, Copyright © Microsoft Corporation).
- **WebView2 Loader (`WebView2Loader.dll`, Windows packages only)** — Redistributed Microsoft Edge WebView2 SDK loader library, never modified or submitted as project-authored code.
- **Vercel Labs `agent-desktop` (`agent-desktop`, v1.4.1, commit `e00ed7ab4b53e5dbbe2a01600783b33ca97fbd29`, macOS `.app`, Windows installers, portable packages and Store MSIX, and macOS and Windows remote host archives)** — Licensed under the Apache License, Version 2.0 (`https://github.com/vercel-labs/agent-desktop`, Copyright © Vercel, Inc. and contributors).
  - **Apache-2.0 Section 4(b) Modification Notice (CF4 patch revision 4):** ConsensFlow 4 builds `agent-desktop` v1.4.1 from its pinned upstream source archive (with `Cargo.lock` unchanged and zero added crate dependencies) using `scripts/patches/agent-desktop-v1.4.1.patch`, which carries a prominent Section 4(b) modification notice in every modified or added source file (the JSON contract fixture, which cannot hold comments, is listed here instead):
    1. **Legacy command-host sweep removal** (`src/main.rs`, `crates/macos/src/system/process/legacy_host.rs`, `crates/macos/src/system/process/process_arguments.rs`, `src/tests/command_host_absent.rs`): Removed the macOS startup call to `agent_desktop_macos::stop_legacy_command_hosts()`, turned `stop_legacy_command_hosts()` into a no-op so normal CLI invocations never scan user PIDs or issue `SIGKILL` to external processes, and removed the sweep's now-unused `PROC_UID_ONLY` constant; the upstream marked-process test now asserts that no call stops another process.
    2. **Capability self-reporting** (`crates/core/src/commands/version.rs`, `crates/core/src/commands/tests/inventory/system.rs`, `tests/fixtures/contract/inventory-version_reports_package_version_target_and_os.json`). The `version` JSON output reports `cf4PatchRevision: 4` and platform-specific `cf4Features`. macOS and Windows report `["safe-find-stdin", "target-verify", "contained-screenshot", "guarded-input"]`.
    3. **Safe `find` (`safe-find-stdin`)** (`src/cli_args/mod.rs`, `src/cli_args/stdin.rs`, `src/cli_args/stdin_tests.rs`, `src/mcp/catalog.rs`, `src/mcp/catalog_tests.rs`, `crates/core/src/lib.rs`, `crates/core/src/cf4.rs`, `crates/core/src/cf4_tests.rs`, `crates/core/src/commands/find.rs`, `crates/core/src/commands/find_live.rs`, `crates/core/src/commands/snapshot.rs`, `crates/core/src/locator/live_locator/mod.rs`, `crates/core/src/locator/live_locator/observed_tree.rs`, `crates/core/src/locator/live_locator/evaluate.rs`, `crates/core/src/locator/live_locator/resolve.rs`, `crates/core/src/locator/live_locator/safe_find.rs`, `crates/core/src/locator/live_locator/safe_find_tests.rs`, `crates/core/src/locator/live_locator/test_support.rs`): Added CLI-only `find --name-stdin` (excluded from the helper's MCP catalog), bounded to 256 UTF-8 bytes and rejecting empty or control-character names without echoing input. Targeted snapshots refuse nodes with unread role or state evidence before projecting labels or descendants. Under CF4 targeting, `snapshot` and `find` read only the window or its menu bar, and `find` accepts only role and name selectors with a limit, reads names, excludes before selecting matches every hidden, secure or unread-state node (with its descendants) and every menu item that opens a submenu, on the menu bar matches only verified leaf items (single menu-bar root → non-Apple menu title → its one menu → a menu item with no children, every role read; the Apple menu is the first menu title whatever its label; titles, non-menu branches, ambiguous or unread role paths and items with unread children never match), omits raw values and paths, and marks each match `cf4_safe: true` and each menu bar match also `cf4_menu_leaf: true`; rooted `find` and `snapshot` must start from a ref recorded in the expected window.
       Targeted rooted reads in `crates/core/src/refs/ref_root_read.rs` require safe ancestry in the same whole-window observation. In `crates/macos/src/tree/query/node_read.rs`, targeted reads exclude labels inferred from other elements.
    4. **Contained, shadowless, bounded exact-window screenshot (`contained-screenshot`)** (`crates/core/src/adapter/system.rs`, `crates/core/src/commands/screenshot.rs`, `crates/macos/src/system/adapter.rs`, `crates/macos/src/system/process/mod.rs`, `crates/macos/src/system/process/process_tests.rs`, `crates/macos/src/system/screenshot.rs`, `crates/macos/src/system/screenshot_image.rs`, `crates/macos/src/system/capture_scan.rs`, `crates/macos/src/system/capture_scan_tests.rs`): Added `CF4_DESKTOP_SCOPED_SCREENSHOT=1` exact-window capture that requires the CF4 expected target and verifies it before and after capture, including a known non-none sharing state and a bounded, deadline-checked role/subrole/children scan of exactly the verified window's accessibility tree that refuses any secure text field, focused or not, and any unresolved, ambiguous, unreadable or over-limit traversal, omits window shadows (`-o`), keeps `/usr/sbin/screencapture` in the worker's own process group with direct-PID timeout cleanup, validates `<= 8 MiB` / `<= 16 MP` sources and that captured pixels equal the window frame at its proven display scale, downscales and re-encodes via macOS ImageIO + CoreGraphics, rewrites the PNG to keep only IHDR/PLTE/IDAT/IEND and the sRGB/gAMA/cHRM/pHYs colour-space chunks (dropping eXIf, text and all other metadata; refusing animated, malformed or unexpected-critical-chunk output), budgets it to `<= 320 KiB`, and returns verified logical `window_bounds`. A test barrier (`CF4_DESKTOP_TEST_PAUSE_CAPTURE=1`) stops the capture child right after spawn and writes its PID to `$TMPDIR/capture-paused`.
    5. **Same-process target verification (`target-verify`)** (`crates/core/src/response/error_code.rs`, `crates/core/src/response/adapter_error.rs`, `crates/ffi/src/error.rs`, `crates/core/src/system/display_info.rs`, `crates/core/src/system/display_info_tests.rs`, `crates/core/src/commands/list_windows.rs`, `crates/core/src/commands/list_windows_tests.rs`, `crates/macos/src/system/window/cg_window_stack.rs`, `crates/macos/src/system/target_verify.rs`, `crates/macos/src/system/target_verify_tests.rs`, `crates/macos/src/actions/adapter.rs`, `crates/macos/src/actions/window_click.rs`, `crates/macos/src/actions/window_click_tests.rs`, `crates/macos/src/system/adapter.rs`, `crates/macos/src/system/key_dispatch.rs`, `crates/macos/src/input/mouse/mouse_move.rs`, `crates/macos/src/input/mouse/mouse_scroll.rs`, `crates/macos/src/lib.rs`, `src/dispatch/mod.rs`): Added `CF4_DESKTOP_EXPECTED_TARGET` (pid, `processInstance`, window, bounds, `scaleFactor`, optional points) checked before dispatch, after every `snapshot` and `find`, and again immediately before every pointer, keyboard, semantic element, window focus and capture effect: unlocked console session, live process instance, window ownership and visibility, `2.0` pt bounds, proven display scale, foreground and key window when required, points inside and uncovered by any window above (same-process windows included), safe keyboard focus inside the window, the actual resolved element's owner and window, and no secure input or protected content; any mismatch fails closed with `STALE_TARGET` (`not_delivered`), and unverified commands are refused. A headed CF4 window click is visible: it skips the accessibility press, moves the cursor to the verified point with no button held, and rechecks the target before arming and posting the PID-targeted down. Added macOS-only `CF4_DESKTOP_WINDOW_GEOMETRY=1` `list-windows` enrichment with `scale_factor` from the same display inventory and rule as capture, omitting unproven scales.
    6. **Independent release-only held-input guard (`guarded-input`)** (`crates/macos/src/system/release_guard.rs`, `crates/macos/src/system/release_guard_tests.rs`, `crates/macos/src/system/mod.rs`, `crates/macos/src/lib.rs`, `crates/macos/src/actions/window_click.rs`, `crates/macos/src/input/mouse/window_click_pid.rs`, `crates/macos/src/input/mouse/mod.rs`, `crates/macos/src/input/mouse/mouse_drag.rs`, `crates/macos/src/actions/background_keyboard.rs`, `crates/macos/src/actions/physical_keyboard.rs`, `crates/macos/src/actions/echo_typing.rs`, `crates/macos/src/input/keyboard/mod.rs`, `crates/macos/src/input/keyboard/held_keys.rs`, `crates/macos/src/input/keyboard/keyboard_event.rs`, `src/main.rs`): Added hidden env-gated `CF4_DESKTOP_RELEASE_GUARD=1` guard mode. Field-directed keyboard input compares the focused AX element with the intended field after each guard acknowledgment. Every PID-routed mouse or key down requires an armed guard, a fresh target check and a final live acknowledgment channel. Targeted Return and Escape bypass semantic retargeting as covered in `crates/macos/src/system/key_dispatch_tests.rs`. The guard supports the `CF4_DESKTOP_TEST_PAUSE_AFTER_ARM` test barrier. The guard clears each entry only after the input reads released. On worker or host EOF the guard waits for the emitter to exit and releases pending entries in reverse order through the original PID route only, after proving the process instance and window ownership and the absence of concurrent physical input; any doubt reports `cleared:false` without posting. Global (HID-routed) button and key downs, including drag, are refused under CF4 guarded input. Includes the guard-gated `CF4_DESKTOP_TEST_HOLD_AFTER_DOWN_MS` test barrier.
    7. **Windows target checks and window capture** (`crates/windows/src/lib.rs`, `actions/{adapter,focus}.rs`, `tree/name_evidence.rs`, `system/{mod,adapter,target_verify,capture_scan}.rs`, `system/window/{desktop_attach,window_enum}.rs`, `system/capture/{mod,capture_modern,capture_window,scoped_screenshot}.rs`, and `src/dispatch/mod.rs`). Targeted calls verify the session, process instance, visible frame, scale and control ownership, and exclude external label references. Capture checks foreground, coverage, display affinity and UI Automation password fields before and after a window-only Windows Graphics Capture or cropped PrintWindow frame. WIC resizes the image. Windows and macOS share PNG metadata filtering and size limits in `crates/core/src/cf4_png.rs`.
    8. **Guarded Windows keyboard input** (`src/main.rs`, `crates/windows/src/lib.rs`, `system/{mod,key_dispatch,target_verify,release_guard}.rs`, `actions/physical_keyboard.rs`, `input/keyboard/{mod,keyboard_map,keyboard_event,keyboard_text}.rs` `input/{mouse/mod,drag}.rs` and `system/shell/shell_surface_raise.rs`). A separate release guard monitors the worker through inherited anonymous pipes. Keyboard delivery verifies the foreground window, keyboard focus, integrity and password status. A pending key is recorded before each down event. On interruption the guard checks for worker exit and releases held keys in reverse order. Targeted mouse injection and global key commands are disabled.
    Full Apache License 2.0 text follows below.

Rust and JavaScript library dependencies are pinned in `Cargo.lock`, `apps/desktop/Cargo.lock`, and `apps/ui/pnpm-lock.yaml`.

---

## Apache License, Version 2.0 (`vercel-labs/agent-desktop`)

```text
                                 Apache License
                           Version 2.0, January 2004
                        http://www.apache.org/licenses/

   TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION

   1. Definitions.

      "License" shall mean the terms and conditions for use, reproduction,
      and distribution as defined by Sections 1 through 9 of this document.

      "Licensor" shall mean the copyright owner or entity authorized by
      the copyright owner that is granting the License.

      "Legal Entity" shall mean the union of the acting entity and all
      other entities that control, are controlled by, or are under common
      control with that entity. For the purposes of this definition,
      "control" means (i) the power, direct or indirect, to cause the
      direction or management of such entity, whether by contract or
      otherwise, or (ii) ownership of fifty percent (50%) or more of the
      outstanding shares, or (iii) beneficial ownership of such entity.

      "You" (or "Your") shall mean an individual or Legal Entity
      exercising permissions granted by this License.

      "Source" form shall mean the preferred form for making modifications,
      including but not limited to software source code, documentation
      source, and configuration files.

      "Object" form shall mean any form resulting from mechanical
      transformation or translation of a Source form, including but
      not limited to compiled object code, generated documentation,
      and conversions to other media types.

      "Work" shall mean the work of authorship, whether in Source or
      Object form, made available under the License, as indicated by a
      copyright notice that is included in or attached to the work
      (an example is provided in the Appendix below).

      "Derivative Works" shall mean any work, whether in Source or Object
      form, that is based on (or derived from) the Work and for which the
      editorial revisions, annotations, elaborations, or other modifications
      represent, as a whole, an original work of authorship. For the purposes
      of this License, Derivative Works shall not include works that remain
      separable from, or merely link (or bind by name) to the interfaces of,
      the Work and Derivative Works thereof.

      "Contribution" shall mean any work of authorship, including
      the original version of the Work and any modifications or additions
      to that Work or Derivative Works thereof, that is intentionally
      submitted to Licensor for inclusion in the Work by the copyright owner
      or by an individual or Legal Entity authorized to submit on behalf of
      the copyright owner. For the purposes of this definition, "submitted"
      means any form of electronic, verbal, or written communication sent
      to the Licensor or its representatives, including but not limited to
      communication on electronic mailing lists, source code control systems,
      and issue tracking systems that are managed by, or on behalf of, the
      Licensor for the purpose of discussing and improving the Work, but
      excluding communication that is conspicuously marked or otherwise
      designated in writing by the copyright owner as "Not a Contribution."

      "Contributor" shall mean Licensor and any individual or Legal Entity
      on behalf of whom a Contribution has been received by Licensor and
      subsequently incorporated within the Work.

   2. Grant of Copyright License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      copyright license to reproduce, prepare Derivative Works of,
      publicly display, publicly perform, sublicense, and distribute the
      Work and such Derivative Works in Source or Object form.

   3. Grant of Patent License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      (except as stated in this section) patent license to make, have made,
      use, offer to sell, sell, import, and otherwise transfer the Work,
      where such license applies only to those patent claims licensable
      by such Contributor that are necessarily infringed by their
      Contribution(s) alone or by combination of their Contribution(s)
      with the Work to which such Contribution(s) was submitted. If You
      institute patent litigation against any entity (including a
      cross-claim or counterclaim in a lawsuit) alleging that the Work
      or a Contribution incorporated within the Work constitutes direct
      or contributory patent infringement, then any patent licenses
      granted to You under this License for that Work shall terminate
      as of the date such litigation is filed.

   4. Redistribution. You may reproduce and distribute copies of the
      Work or Derivative Works thereof in any medium, with or without
      modifications, and in Source or Object form, provided that You
      meet the following conditions:

      (a) You must give any other recipients of the Work or
          Derivative Works a copy of this License; and

      (b) You must cause any modified files to carry prominent notices
          stating that You changed the files; and

      (c) You must retain, in the Source form of any Derivative Works
          that You distribute, all copyright, patent, trademark, and
          attribution notices from the Source form of the Work,
          excluding those notices that do not pertain to any part of
          the Derivative Works; and

      (d) If the Work includes a "NOTICE" text file as part of its
          distribution, then any Derivative Works that You distribute must
          include a readable copy of the attribution notices contained
          within such NOTICE file, excluding those notices that do not
          pertain to any part of the Derivative Works, in at least one
          of the following places: within a NOTICE text file distributed
          as part of the Derivative Works; within the Source form or
          documentation, if provided along with the Derivative Works; or,
          within a display generated by the Derivative Works, if and
          wherever such third-party notices normally appear. The contents
          of the NOTICE file are for informational purposes only and
          do not modify the License. You may add Your own attribution
          notices within Derivative Works that You distribute, alongside
          or as an addendum to the NOTICE text from the Work, provided
          that such additional attribution notices cannot be construed
          as modifying the License.

      You may add Your own copyright statement to Your modifications and
      may provide additional or different license terms and conditions
      for use, reproduction, or distribution of Your modifications, or
      for any such Derivative Works as a whole, provided Your use,
      reproduction, and distribution of the Work otherwise complies with
      the conditions stated in this License.

   5. Submission of Contributions. Unless You explicitly state otherwise,
      any Contribution intentionally submitted for inclusion in the Work
      by You to the Licensor shall be under the terms and conditions of
      this License, without any additional terms or conditions.
      Notwithstanding the above, nothing herein shall supersede or modify
      the terms of any separate license agreement you may have executed
      with Licensor regarding such Contributions.

   6. Trademarks. This License does not grant permission to use the trade
      names, trademarks, service marks, or product names of the Licensor,
      except as required for reasonable and customary use in describing the
      origin of the Work and reproducing the content of the NOTICE file.

   7. Disclaimer of Warranty. Unless required by applicable law or
      agreed to in writing, Licensor provides the Work (and each
      Contributor provides its Contributions) on an "AS IS" BASIS,
      WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or
      implied, including, without limitation, any warranties or conditions
      of TITLE, NON-INFRINGEMENT, MERCHANTABILITY, or FITNESS FOR A
      PARTICULAR PURPOSE. You are solely responsible for determining the
      appropriateness of using or redistributing the Work and assume any
      risks associated with Your exercise of permissions under this License.

   8. Limitation of Liability. In no event and under no legal theory,
      whether in tort (including negligence), contract, or otherwise,
      unless required by applicable law (such as deliberate and grossly
      negligent acts) or agreed to in writing, shall any Contributor be
      liable to You for damages, including any direct, indirect, special,
      incidental, or consequential damages of any character arising as a
      result of this License or out of the use or inability to use the
      Work (including but not limited to damages for loss of goodwill,
      work stoppage, computer failure or malfunction, or any and all
      other commercial damages or losses), even if such Contributor
      has been advised of the possibility of such damages.

   9. Accepting Warranty or Additional Liability. While redistributing
      the Work or Derivative Works thereof, You may choose to offer,
      and charge a fee for, acceptance of support, warranty, indemnity,
      or other liability obligations and/or rights consistent with this
      License. However, in accepting such obligations, You may act only
      on Your own behalf and on Your sole responsibility, not on behalf
      of any other Contributor, and only if You agree to indemnify,
      defend, and hold each Contributor harmless for any liability
      incurred by, or claims asserted against, such Contributor by reason
      of your accepting any such warranty or additional liability.

   END OF TERMS AND CONDITIONS
```
