---
paths:
  - "crates/**/*.rs"
---

# Rust Module Layout

- The crate root is `src/main.rs` or `src/lib.rs`; declare top-level modules there with `mod xxx;`.
- Map module paths to files Rust 2018 style: ancestor modules are directories, the module itself is a matching `.rs` file (`crate::process::service` → `src/process/service.rs`).
- Never use `xxx/mod.rs` as a module entry point; create a matching directory only when a module has submodules.
- Put module docs in `//!` at the top of the file; declare submodules in the parent module entry file.
- Prefer private `mod`; use `pub(crate) use` only for specific types rather than entire modules.
- Use `snake_case` for modules and functions, `UpperCamelCase` for types; avoid redundant names such as `process::service_process`.
