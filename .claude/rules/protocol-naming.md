---
paths:
  - "crates/app/src/process/**/*.rs"
---

# Protocol File Naming

- Keep inter-process protocols in `crates/app/src/process/protocol/`.
- Name each file after its two process endpoints in `snake_case` joined by `_`.
- Put the creating process first when one side spawns the other: `service_ui.rs`, `ui_mv.rs`.
- For peers with no creation relationship, use the fixed order `service < ui < mv`.
- The filename names endpoints only, not message direction; express direction with `Command` / `Event` types.
- Keep transport details (socket, frame encoding) in `process/ipc.rs`; do not combine protocols for multiple process pairs into one file.
