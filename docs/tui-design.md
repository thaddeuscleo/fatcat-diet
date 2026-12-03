# fatcat-diet TUI

Cargo project cleaner. Finds Rust projects and shows where `target/` (and the cargo cache) is eating disk, then deletes only those rebuildable paths after confirmation.

Inspired by [gdu](https://github.com/dundee/gdu): one full-screen list, size bars, keyboard-first, a footer of keys, modals only for help and destructive confirm. Not a general disk browser.

## Out of scope

No mouse, themes, config file, JSON export, `cargo clean` subprocess, rustup/toolchain deletion, archive browsing, or drilling deeper than one level inside `target/`. Do not add those.

## CLI

```
fatcat-diet [DIR]...
fatcat-diet --no-delete [DIR]...
```

- No args: scan `.`
- Several dirs: one combined list. Show absolute paths. Reject a dir that is nested inside another given dir (it would be counted twice).
- `--no-delete`: scan and browse work; `d` and `C` only set the status line to `deletion disabled`.
- Unknown flag or `--help`: usage on stdout for `--help` / `-h`, stderr + exit 2 otherwise.
- Not a TTY (or stdout piped): do not start the TUI. Print the plain table below and exit 0. Scan errors go to stderr and do not change the exit code.
- No `clap`. Parse args in a few lines.

Plain table, size-descending, human binary units:

```
TARGET     AGE   PROJECT              PATH
1.8 GiB    2d    acme-api             /Users/cleo/src/acme-api
640 MiB    1h    fatcat-diet          /Users/cleo/src/fatcat-diet
—          —     empty-crate          /Users/cleo/src/empty-crate
```

## What a row is

A project is a directory that directly contains `Cargo.toml`. Name is the directory name, not the package name.

Walk each root with `std::fs::read_dir`. Skip directories named `target`, `.git`, and `node_modules`. Do not follow symlinks. Unreadable directories are counted, not fatal. Nested `Cargo.toml` files are separate projects (workspace members show up; their `target/` is usually empty and sorts last).

Reclaimable size is the allocated size of that project's `target/` only: sum `metadata.blocks() * 512` over the walk (`std::os::unix::fs::MetadataExt`). Include each file and directory's own blocks. Do not follow symlinks. If `target` is missing, size is 0. If `target` is a symlink or cannot be read, size is 0 and the row is flagged `!` and cannot be deleted.

Age is the newest mtime seen during that walk, shown relative to now: `12s`, `5m`, `3h`, `2d`, `1y`. Missing target: `—`.

Cargo home (`$CARGO_HOME` or `~/.cargo`) is not a project row. Measure these directories only, in the same scan thread, after projects:

- `registry/cache`
- `registry/src`
- `registry/index`
- `git/checkouts`
- `git/db`

Show the sum in the header. Never measure or delete `bin/`, `config.toml`, or `credentials.toml`.

## Screens

Borderless, like gdu. The only bordered widgets are the help and confirm modals. Minimum usable size is whatever the terminal is; never panic on a small area. Hide columns as width shrinks (see below).

### Project list (home)

```
 fatcat-diet  ~/src  scanning src/acme-api/target
 4.2 GiB reclaimable   37 projects   12 with target   cargo 3.1 GiB   marked 2 · 1.1 GiB
  PROJECT                       TARGET        AGE
  acme-api                   1.8 GiB  ██████████  2d
● fatcat-diet                640 MiB  ███         1h
! broken                     —                   —
  empty-crate                —                   —
 /Users/cleo/src/acme-api
 j/k move   space mark   enter open   d clean   / filter   ? help   q quit
```

The list is the current folder, not a flat dump of every project. One scan root starts inside that root. Several roots start on a virtual top list of those roots. A row is only a directory that has its own `Cargo.toml`. Intermediate folders are skipped, so a project at `web/ui` is listed as `web/ui`. A trailing `/` means that project contains another project. The size is that directory's own `target/`. `enter` moves into a folder. `h` moves to the parent and stops at a scan root. Rescan returns to the start folder. The non-TTY table stays flat.

Vertical split, no outer `Block`:

| rows | content |
| --- | --- |
| 2 | header |
| 1 | column titles |
| rest | rows |
| 2 | selected path, then keys |

Header line 1: `fatcat-diet` in bold cyan, then the scan roots (shorten the middle with `…` if needed), then status. Status is one of:

- `scanning <path>` while the walker is in a directory (truncate from the left so the tail stays visible)
- `ready`
- the last clean/error message, in red if it is an error

A one-character spinner (`|`, `/`, `-`, `\`) sits just before the status and advances on each draw while scanning.

Header line 2, dim except the byte totals: reclaimable sum of measured targets, project count, count with `target_bytes > 0`, cargo-home sum (`…` until measured), marked count and their reclaimable sum. Omit the marked clause when nothing is marked.

Column titles are a bold line, not a separate widget box. Active sort column gets `▼` (desc, the default for size) or `▲`.

### Row geometry

Fixed columns, gap of one cell between them. Render each row as one `Line` inside a `Table` so selection and scroll stay in `TableState`.

| column | width | notes |
| --- | --- | --- |
| flag | 1 | `●` marked, `!` error, space otherwise |
| name | 28 | truncate with `…` |
| size | 10 | right-aligned, see format below |
| bar | Fill, min 8 | hidden when the table area is under 70 columns |
| age | 8 | right-aligned; hidden when the table area is under 50 columns |

Under 50 columns the name takes the leftover width (min 8). Size stays.

Bar width is `floor(size / max_size_in_this_view * bar_cols)`, plus one partial block from ` ▏▎▍▌▋▊▉` for the remainder. Max is the largest size currently shown, not the total. Color by that ratio: green `< 0.33`, yellow `< 0.66`, red otherwise. Zero: no blocks.

Selected row: black on cyan, including the bar (blocks drawn black, so the highlight wins). Marked name is magenta when not selected. Error flag is red. Rows still measuring use dim text and size `…`. Rows with no target are dim.

`TableState` keeps the selected row on screen. Selection starts at the first row once one exists.

### Detail (inside a project)

`t`, or `enter` on a project with no nested projects, replaces the list with the immediate children of that project's `target/`. No second level. `h` returns to the folder that contains the project and selects it. Marks are not shown and are not cleared.

```
 fatcat-diet  acme-api/target
 1.8 GiB in target   4 entries
  NAME                          SIZE          AGE
  incremental                1.1 GiB  ██████  2d
  debug                      640 MiB  ███     2d
  release                     80 MiB  ▌       9d
 /Users/cleo/src/acme-api/target/incremental
 h back   d clean this   ? help   q quit
```

Same chrome and columns (no flag column). Sizes are that child's allocated size. `d` deletes that child only. Empty or missing `target/`: one dim line `target/ is empty` in the row area.

### Help modal

Centered `Block` with a rounded border, title `help`, about 56×16, cleared around it by drawing it last. Keys in two columns:

```
j / k        move              g / G     top / bottom
enter        open folder       h         back
t            open target
space        mark              a         mark all with target
d            clean             C         clean cargo cache
n / s / m    sort name/size/age
/            filter            r         rescan
esc          stop scan         q         quit
?            close help
```

`?`, `esc`, or `q` closes. Other keys do nothing while it is open.

### Confirm modal

Centered bordered block, yellow border, title `clean`. About 54 wide, tall enough for the list.

Project clean (`d`):

```
 Delete target/? Source is not touched.

   acme-api          1.8 GiB
   fatcat-diet       640 MiB

   2.4 GiB freed. This cannot be undone.

   y delete    n cancel
```

Show at most 8 paths, then `… and N more`. Cargo-cache confirm (`C`) lists the four-or-five directories that will be removed and says crates will be re-downloaded. It does not list projects.

Only `y` confirms. `n`, `esc`, and `q` cancel. Nothing else confirms.

### Filter

`/` replaces the key footer line with `/ query█`. Typed characters append, Backspace deletes, Enter keeps the filter and restores the keys, Esc clears it. `q` is a character here, not quit. Match is case-insensitive substring on name or full path. Non-matches hide; marks on hidden rows stay. An empty match shows `no match` in the row area.

### Empty and errors

No projects after the scan finishes: `No Rust projects under <roots>. Pass a directory that contains Cargo.toml.` in the row area.

A running clean or a failed delete is a status message on header line 1, not a modal. Example: `deleted 2.4 GiB` or `failed to delete …/target: <io error>`.

## Keys

Ignore key release events (`KeyEventKind::Press` only).

| key | list | detail | modal |
| --- | --- | --- | --- |
| `j` `k` `↓` `↑` | move | move | — |
| `g` `home` / `G` `end` | first / last | first / last | — |
| `enter` `l` `→` | open the selected folder; a leaf project opens `target/` | — | — |
| `t` | open `target/` for the selected project | — | — |
| `h` `←` backspace | parent folder, not above a scan root | back to the folder that contains that project | — |
| space | toggle mark on the selected project | — | — |
| `a` | toggle mark on projects in this folder that have a target | — | — |
| `d` | confirm clean of marked rows, else the cursor row | confirm clean of the cursor child | — |
| `C` | confirm cargo-cache clean | same | — |
| `n` `s` `m` | sort by name / size / age; same key flips direction | same, on children | — |
| `/` | filter | filter children | — |
| `r` | rescan from scratch (clears marks) | back to list and rescan | — |
| `esc` | stop scan, keep rows already found | same | close |
| `?` | help | help | close help |
| `q` `ctrl-c` | quit | quit | cancel confirm, or close help |

`d` on a row with no target, a `!` flag, or while that path is still measuring: do not open the modal; set status `nothing to clean`. If any row is marked, `d` ignores the cursor and uses the marked set, skipping rows that cannot be cleaned. Default sort is size descending. Unknown sizes sort last.

Quit does not ask for confirmation. Ctrl-C during a scan quits; Esc does not.

## Delete safety

Both clean paths run on a background thread so the UI keeps drawing. Status shows `cleaning <name>…`. On success, zero that row's size (and remove a deleted child from the detail list) and add the freed bytes to the status line.

Refuse, without deleting anything, unless all of these hold:

- `--no-delete` is off
- the path is a real directory, not a symlink
- project clean: path is exactly `<project>/target` and `<project>/Cargo.toml` is a file
- detail clean: path is a direct child of `<project>/target`
- cargo clean: path is one of the cargo-home directories listed above, and nothing else

`remove_dir_all` is the delete. Do not invoke `cargo`.

## Scan thread

One background thread. No rayon, no tokio. Walk projects one at a time, then cargo home.

Send on an `mpsc` channel:

- `Found` when a `Cargo.toml` is seen (size still unknown)
- `Measured` when that `target/` walk finishes
- `Progress` with the directory currently being walked (coalesce; the UI only needs the latest)
- `Cargo` with the cache total
- `Done` or `Stopped`

The UI waits on crossterm with a 50ms timeout and drains the channel every wake. Esc sets an `AtomicBool` the walker checks between directories.

Rescan drops the old rows, starts a new thread, and ignores messages from the previous generation (use a generation counter).

`shortcut: target walks are sequential; parallelize per project if large scans feel slow.`

## Size format

Binary units, no decimal for `B`, one decimal under 10, otherwise an integer: `860 B`, `1.5 KiB`, `640 MiB`, `12 GiB`. Right-align in the size column.

## Color

Default terminal background. No hardcoded theme file.

| role | style |
| --- | --- |
| app name | bold cyan |
| header stats, column titles | bold; secondary figures dim |
| selected row | black on cyan |
| marked name | magenta |
| error `!` | red |
| status error | red |
| bar | green / yellow / red by ratio |
| confirm border | yellow |
| dim rows | `Modifier::DIM` |

## Modules

```
src/main.rs    args, tty check, start scan, event loop
src/model.rs   Project, Child, Sort, marks, filter, format_size
src/scan.rs    discover, measure, cargo home, delete checks
src/ui.rs      draw the four screens
```

Keep state in one `App` struct owned by the event loop. `ui::draw` only reads it. Dependencies: `ratatui` 0.30 (it re-exports crossterm). Do not add another crate.

## Tests

Unit tests, no terminal:

- `format_size` boundaries (0, 1023, 1024, 1536, 10 KiB)
- discovery on a temp tree: finds a nested project, does not descend into `target/` or `.git`, records a symlinked `target` as an error
- sort (size desc puts unknown last) and filter
- delete-path check accepts `<root>/target` and a direct child, rejects `..`, a symlink, and anything outside `target`
