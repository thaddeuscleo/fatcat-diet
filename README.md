# fatcat-diet

A terminal cleaner for Rust projects. It finds directories with a `Cargo.toml`, shows how much `target/` is using, and deletes only those rebuildable paths after you confirm.

The list works like [gdu](https://github.com/dundee/gdu): size bars, keyboard navigation, and a confirm step before anything is removed. It is not a general disk browser.

## Install

```sh
cargo install --path .
```

Or run it from this repo:

```sh
cargo run -- [DIR]...
```

No arguments scans the current directory. Pass several directories to compare them in one list. Nested arguments are rejected so the same tree is not counted twice.

If stdout is not a terminal, fatcat-diet prints a size-sorted table and exits. It does not start the TUI.

```
TARGET     AGE   PROJECT              PATH
1.8 GiB    2d    acme-api             /Users/cleo/src/acme-api
```

## What you see

A row is a directory that contains its own `Cargo.toml`. Folders that only hold a project are skipped, so `web/ui` shows up as `web/ui`. A trailing `/` means that project contains another project.

The size is that directory's own `target/`, in allocated disk bytes. Missing `target/` is `—`. A symlinked or unreadable `target/` is `!` and cannot be deleted.

The header also shows the size of the cargo cache (`$CARGO_HOME` or `~/.cargo`).

## Keys

| Key | Action |
| --- | --- |
| `j` / `k` | move |
| `enter` | open the selected project, or its `target/` if it has no nested project |
| `h` | back; stops at the scan root |
| `t` | open that project's `target/` |
| `space` | mark the selected project |
| `a` | mark projects in this folder that have a `target/` |
| `d` | delete marked `target/` dirs, or the selected one, after `y` |
| `C` | delete the cargo cache dirs, after `y` |
| `n` / `s` / `m` | sort by name, size, or age |
| `/` | filter |
| `r` | rescan |
| `esc` | stop the scan and keep what was found |
| `?` | help |
| `q` | quit |

`d` deletes `<project>/target` only. It does not delete nested projects' targets, source, `bin/`, cargo config, or credentials. `C` removes `registry/cache`, `registry/src`, `registry/index`, `git/checkouts`, and `git/db`. Crates will be downloaded again.

```sh
fatcat-diet --no-delete ~/src
```

Browse only. `d` and `C` do nothing but say deletion is disabled.

## Build

```sh
cargo clippy --all-targets -- -D warnings
cargo test
```
