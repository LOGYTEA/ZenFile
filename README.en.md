# ZenFile

> English summary. The [Chinese README](README.md) and the [documentation set](docs/README.md) contain the full details.

A Windows file manager built in Rust with egui/eframe, designed around one rule: **every resource has a bound**. Directory enumeration, thumbnails, file operations, indexing, and plugin capabilities all run on background threads or in separately loaded DLLs; the UI thread only holds bounded snapshots and draws visible rows.

| | |
| --- | --- |
| Platform | Windows 10 1809 (build 17763)+, x64 (Max edition's 32-bit hook needs the i686 target) |
| Version / toolchain | 0.1.1 / Rust 1.80+, Cargo, Python 3 |
| License | MIT — third-party assets and fonts have separate terms, see below |

![ZenFile main window](docs/screenshots/01-main-window.png)

## Two editions

One source tree, two builds. They can be installed side by side: install directory, uninstall key, shortcuts, window titles, single-instance slot, config directory, and the prewarmed-hot-window channel are all scoped per edition.

| | ZenFile Max (`max`) | ZenFile Mini (`mini`) |
| --- | --- | --- |
| Installer | `ZenFile-Max-0.1.1-setup.exe` (10.8 MiB) | `ZenFile-Mini-0.1.1-setup.exe` (8.9 MiB) |
| Product tree | ~14.0 MiB | ~9.8 MiB |
| Components | `ZenFile.exe` + shell / core / media / plugins + 64/32-bit hook DLLs | `ZenFile.exe` + shell / core / media only (no `zenfile_plugins.dll`, no hooks) |
| Plugin capabilities | archive browsing, document reader, whole-disk index, Office preview, task manager, AI assistant | all absent (not even a load attempt) |
| Shell integration | folder / This PC / Libraries / archive / recycle-bin takeover, file-picker takeover, icon & open-with registration | absent |
| Settings sections | 9 (includes **Plugins** and **System integration**) | 7 |
| Appearance | 5 material tiers for menus and window, image / video backgrounds | material forced off, no self-drawn menu blur, no custom background |
| Default install | `%LOCALAPPDATA%\Programs\ZenFile` | `%LOCALAPPDATA%\Programs\ZenFile Mini` |
| Uninstall key / shortcut | `ZenFile` / `ZenFile.lnk` | `ZenFileMini` / `ZenFile Mini.lnk` |

The mini edition trades every `zenfile_plugins.dll`-backed feature for a smaller package; browsing, per-directory search, file operations, tabs and layout, previews, properties and hashing, recycle bin, and cloud accounts stay complete.

## Highlights

- **Bounded browsing**: virtual list (`ScrollArea::show_rows`), sorting over `Vec<usize>` indices only, 20,000-entry cap per directory, enumeration in 100-item / 4 ms batches over `sync_channel(6)`.
- **Tabs & layout**: multi-tab, split panes, drag a tab into its own OS window, WYSIWYG layout blueprint editor, 36 remappable shortcuts.
- **Preview**: Fluent Color glyphs + per-format color icons, byte-budgeted LRU caches (1.5 MiB icons / 6 MiB thumbnails / 8 MiB previews), Shell thumbnail provider for video posters and exe icons.
- **Operations**: chunked streaming copy with pause/cancel/progress windows, 2/4/8-way concurrency, OLE drag-out, recycle bin, MD5/SHA-1/SHA-256, NTFS/WOF compression, TreeMap disk usage.
- **Built-in reader** (Max edition): Markdown rendered/source editing, native LaTeX, 11 encodings, 400 ms auto-save, export to PDF / HTML / Markdown / TXT.
- **Shell integration** (Max edition): HKCU takeovers with backup/restore, plus file-picker takeover via global hotkey `Ctrl+Alt+O` and 32/64-bit IAT hooks.
- **Appearance**: dark/light themes, five menu/window material tiers, system DWM backdrop with fallback, tray, session restore.
- **Close latency**: the close button hides the window and its own popups, queues the state save, then sends the close command. Measured: window hidden at 26 ms, process gone at 29–40 ms; a 1.5 s watchdog backstops a stuck teardown.

More screenshots: [context menu](docs/screenshots/02-context-menu.png), [personalization](docs/screenshots/03-personalization.png), [system integration](docs/screenshots/05-system-integration.png), [layout editor](docs/screenshots/06-layout-editor.png), [built-in reader](docs/screenshots/10-reader.png).

## Performance: what the numbers mean

**There is no benchmark suite and no archived measurement in this repository.** Every number in the docs is a *design constant* — a cap, budget, batch size, or throttle — not a measured result. Examples:

| Design constant | Value |
| --- | --- |
| Max entries per directory | 20,000 |
| Enumeration batch | 100 items or 4 ms; `sync_channel(6)`; 256 KiB worker stack |
| Recursive search | 300 dirs / 4,000 results / depth 8 |
| Icon / thumbnail / preview caches | 1.5 MiB / 6 MiB / 8 MiB, byte-based LRU |
| Idle repaint | 90 ms; 200 ms unfocused; 16 ms tray menu; 200 ms parked; 300 ms hot standby once ready |
| Animation convergence | 0.9 s hard cap |
| Exit state-save budget | 120 ms, hidden behind the already-vanished window |

See [docs/performance.md](docs/performance.md) for the full table and the rationale behind each bound.

## Build

```bash
# Max edition
cargo build --workspace --release
python tools/build_dist.py release
python tools/build_setup.py

# mini edition
cargo build -p zf-shell --release --features mini
python tools/build_dist.py release mini
python tools/build_setup.py mini
```

`dist/ZenFile` is the **only** publishable build directory. `<workspace>/target` must never exist: Cargo intermediates go to the absolute, out-of-workspace path defined in `.cargo/config.toml`. Build scripts abort if `target/` appears. `build_setup.py` refuses a payload whose `manifest.json` `edition` differs from the requested one. See [docs/build.md](docs/build.md).

Release assets follow one pattern, `ZenFile-<edition>-<version>-setup.exe` with
`Max` or `Mini` as the edition, and are byte-identical to the files the build
scripts write into `installer/`.

## Documentation

| Doc | Topic |
| --- | --- |
| [features.md](docs/features.md) | Capabilities, implementation, performance design per feature |
| [architecture.md](docs/architecture.md) | Crates, DLL loading, C ABI, state persistence, data flow |
| [performance.md](docs/performance.md) | All design constants, concurrency, cache eviction, repaint throttling |
| [build.md](docs/build.md) | Build order, edition flags, directory rules, scripts, release checklist |
| [takeover.md](docs/takeover.md) | File-picker takeover: hooks, hotkey, boundaries, verification |
| [limitations.md](docs/limitations.md) | Placeholders, degraded materials, plugin runtime, licensing |

## Boundaries worth knowing

- `IFileDialog` (COM), self-drawn and sandboxed pickers **cannot** be silently replaced by a registry key or IAT hook; only the global hotkey covers them. ZenFile does not claim to take over every application's file dialog.
- Undo/redo, pin to Quick Access, list grouping, and a main-window bookmark feature are disabled placeholders; the plugin marketplace is a static catalog with no online repository.
- Third-party WASM/Extism plugins are **not loaded** — the plugin host is a narrow C ABI placeholder; all shipped "plugins" are native Rust built into `zenfile_plugins.dll`, which the mini edition does not ship at all.
- Acrylic / Mica / MicaAlt are degraded to a lightweight `apply_blur` path to avoid per-frame DWM sampling during window dragging; this is a code-level change and has **not** been validated with drag-frame measurements.
- DLLs have ABI version *reporting* but no enforced version check; older components silently disable the corresponding features.
- `assets/fonts/*.ttf` are subsets generated from locally installed Microsoft fonts and **must not be redistributed**; `.gitignore` excludes them. The app falls back to system fonts when absent.

## License

MIT for ZenFile itself ([LICENSE](LICENSE)). Fluent UI System Icons are MIT, Copyright (c) 2020 Microsoft Corporation (`assets/fluent-color/LICENSE.txt`, `SOURCES.txt`). Rust crates keep their own MIT / Apache-2.0 / Zlib / OFL licenses. 7-Zip/Bandizip are optional external backends and are not bundled.