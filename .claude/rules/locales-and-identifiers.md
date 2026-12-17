---
paths:
  - "crates/app/src/**/*.rs"
  - "crates/app/locales/**"
  - "assets/**"
  - "install.sh"
---

# Locales and Identifiers

- Load user-visible copy from `crates/app/locales/ui.yml` via `rust_i18n::i18n!("locales", fallback = "en")`; add every new key for both `en` and `zh-CN`.
- Keep the desktop entry, D-Bus service, and well-known bus name on `io.github.Tomatos03.Reyalpcisum`; rename them together across `assets/`, `install.sh`, and code.
- Define `APP_ID`, `APP_NAME`, `PROJECT_URL`, and `PROJECT_AUTHOR` in `crates/app/src/main.rs`.
