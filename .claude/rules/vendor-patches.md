---
paths:
  - "crates/**/*.rs"
  - "vendor/**/*.rs"
  - "Cargo.toml"
---

# Vendor Patches

- `vendor/gpui-component`, `vendor/gpui`, `vendor/gpui_platform_linux`, and `vendor/gpui_renderer_wgpu` are local patches wired through `[patch.crates-io]` in the root `Cargo.toml`.
- Fix upstream behavior in the vendor patch rather than adding workarounds in business code.
- Re-check that every local patch still applies when upgrading dependencies.
- Edit vendor files directly; `.zed/settings.json` excludes `vendor/**` from rust-analyzer.
