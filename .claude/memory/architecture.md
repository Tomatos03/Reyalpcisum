# Architecture

See `docs/architecture.md` for detailed design, rationale, and known limits; see `docs/flows.md` and `docs/api.md` for interfaces and state machines. This file records only the boundaries that are easiest to break when changing code.

## Crate Responsibilities

- `crates/core` (`reyalpcisum-core`): domain models, queue, NetEase Cloud Music service, GStreamer playback core, MPRIS. Does not depend on `app`.
- `crates/app` (`reyalpcisum-app`): GPUI views, theme and size tokens, tray, process management, IPC, MV overlay; binary name `reyalpcisum`.
- `crates/lyrics` (`reyalpcisum-desktop-lyrics`): X11 / XWayland desktop lyrics OSD.
- `vendor/gpui-component`, `vendor/gpui`, `vendor/gpui_platform_linux`, `vendor/gpui_renderer_wgpu`: locally patched GPUI dependencies, applied through `[patch.crates-io]` in the root `Cargo.toml`.

## Process Model

- By default the app starts a windowless service; the UI is a `reyalpcisum --ui` child process that creates its window only after connecting to the service.
- The service owns the player, queue, tray, MPRIS, desktop lyrics, and single-instance arbitration, and never connects to Wayland/X11.
- The UI and service each hold a `MusicService`: the UI handles login, browsing, search, and cover images; the service handles playback URLs and lyrics. The UI writes the cookie; after login/logout it sends `UiCommand::SyncSession` so the service reloads the session.
- Closing to tray exits the UI process directly; the service relaunches it on demand. Do not assume the UI process stays alive.
- `--mv-helper` is created only when opening an MV and hosts only the video pipeline; it is terminated directly when the overlay or main window closes.
- Single-instance arbitration runs before the tokio runtime is created; a second instance only forwards the show request and exits.
- The `--mv-helper` dispatch must happen before single-instance arbitration, tokio, and GPUI initialization.

## IPC

- Socket: `$XDG_RUNTIME_DIR/reyalpcisum/ui.sock`.
- Protocol version 7, max frame size 8 MiB; MV uses NDJSON + shared memory (2 × 1080p slots; frames are dropped when no slot is free).
- The cover-card playing collection identity is held in service memory only and synced to the UI through `PlayerStateIpc` snapshots/updates; it is never persisted and is cleared when another playback source or a whole-queue replacement starts.
- Socket directory permissions `0700`, socket file permissions `0600`.
- Update checks are initiated by the service; the UI only displays the result and opens the Release page.

## Threads and Memory

Thread counts are set explicitly and do not follow `available_parallelism()`:

| Process | tokio workers | GPUI workers |
| --- | --- | --- |
| service | 3 | 2 |
| UI | 6 | 6 |

- Blocking pool cap is 16 for all processes.
- Cover cache soft limit: 96 entries / 32 MiB; eviction is deferred via `Window::defer` until the current frame has been drawn (multiple loads in the same frame schedule only once), refreshes visible entries from the most recently rendered frame's painted images (including reused paint ranges), and evicts only completed entries not painted in the latest frame that have been off-screen for more than 2 seconds and are not in failed-request backoff. Hard limit: 144 entries / 48 MiB; if still over budget, LRU eviction prefers completed entries not painted in the latest frame (including non-stale ones and failed requests, while skipping entries still loading), falling back to the oldest painted completed entry only when nothing else is evictable. GPUI's inactive image atlas is capped at 16 MiB; inactive tiles are evicted least-recently-used at frame end.
- At startup, `mallopt(M_MMAP_THRESHOLD, 128 KiB)` makes frame buffers return to the kernel after release.
- The release settings `opt-level = 3`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, and `strip = true` are intentional; do not change them just to reduce binary size.

Read the measured data in `docs/architecture.md` before changing process boundaries, thread counts, or cache limits.
