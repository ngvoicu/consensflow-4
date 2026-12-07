# Third-Party Notices

ConsensFlow 4 itself is licensed under the [MIT License](LICENSE). It bundles or packages the following third-party components under their own open-source licenses:

- **Mermaid (`apps/ui/src/vendor/mermaid.js`, v11.0.0)** — Licensed under the MIT License (`https://github.com/mermaid-js/mermaid`, Copyright © Knut Sveidqvist). Bundled for offline diagram rendering in the built-in Specs viewer.
- **Microsoft Windows Console ConPTY (`conpty.dll`, `OpenConsole.exe`, Windows packages only)** — Downloaded with pinned SHA-256 verification from Microsoft's `Microsoft.Windows.Console.ConPTY` package (`crates/cf-conpty`) and shipped beside its `OpenConsole-LICENSE.txt` (MIT License, Copyright © Microsoft Corporation).
- **WebView2 Loader (`WebView2Loader.dll`, Windows packages only)** — Redistributed Microsoft Edge WebView2 SDK loader library, never modified or submitted as project-authored code.

Rust and JavaScript library dependencies are pinned in `Cargo.lock`, `apps/desktop/Cargo.lock`, and `apps/ui/pnpm-lock.yaml`.
