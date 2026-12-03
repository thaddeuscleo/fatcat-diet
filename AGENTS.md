# fatcat-diet - AI Agent Guide

Cargo project cleaner. A ratatui TUI, inspired by gdu, that lists Rust projects and deletes rebuildable `target/` directories (and selected cargo cache dirs) after confirmation. Layout and keys are specified in `docs/tui-design.md`. Read that before changing the UI.

## Layout

```
src/main.rs    args, tty check, event loop, key handling
src/model.rs   projects, folder rows, sort, filter, size/age format
src/scan.rs    discover, measure, cargo home, delete checks
src/ui.rs      draw only; it must not mutate scan or delete state
docs/tui-design.md
```

One binary. No clap, tokio, rayon, or walkdir. The only dependency is `ratatui` 0.30, which re-exports crossterm. Parse flags in `main`. Edition 2024.

## Rules

- A row is a directory that directly contains `Cargo.toml`. Do not list intermediate folders that only contain a project. A nested project such as `web/ui` is one row, named `web/ui`.
- Reclaimable size is that project's own `target/` allocated size (`metadata.blocks() * 512`). Do not follow symlinks. A symlinked or unreadable `target` is an error and cannot be deleted.
- Deletes go through `delete_checked`. Allowed paths are exactly `<project>/target`, a direct child of it, or one of the cargo-home dirs in `scan.rs` (`registry/cache`, `registry/src`, `registry/index`, `git/checkouts`, `git/db`). Never delete `bin/`, config, credentials, rustup, or source.
- Do not invoke `cargo clean`. Use `remove_dir_all` only after the path check.
- Folder navigation stays inside the scan roots. `h` skips directories that have no `Cargo.toml`.
- Non-TTY output stays a flat size-sorted table. Do not start the TUI when stdout is not a terminal.
- Out of scope unless the user asks: mouse, themes, config files, JSON export, rustup deletion, archive browsing, and drilling deeper than one level inside `target/`.

## After editing

```
cargo clippy --all-targets -- -D warnings
cargo test
```

New scan, sort, filter, or delete-path logic needs a unit test. Do not add a TUI test that needs a real terminal; `ui` already has a small-terminal draw test.
