---
paths:
  - "crates/app/src/**/*.rs"
  - "crates/lyrics/src/**/*.rs"
---

# Process and Platform Boundaries

- Keep the tray, MPRIS, desktop lyrics, and single-instance arbitration in the service process; never move them into the UI process.
- Desktop lyrics support X11 / XWayland only; do not implement native Wayland window support for them.
- Dispatch `--mv-helper` before single-instance arbitration, tokio, and GPUI initialization.
- See `.claude/memory/architecture.md` for the process model.
