# Workflows

## Install and Uninstall

```sh
./install.sh                 # build release and install to ~/.local
./install.sh --no-build      # use existing target/release/reyalpcisum
sudo ./install.sh --system   # install to /usr/local and /usr/share
./install.sh --uninstall
sudo ./install.sh --system --uninstall
```

Installed items: binary, `.desktop` file, D-Bus service, and hicolor icons. Both the desktop entry and the D-Bus service use the ID `io.github.Tomatos03.Reyalpcisum`.

## Release and Packaging

- `.github/workflows/release.yml` triggers on pushing a `v*` tag. It first checks that the tag matches `[workspace.package] version` in `Cargo.toml`, then builds the release, packages a `.deb` with `./scripts/package-deb.sh "$VERSION"` into `target/deb/`, and publishes it to GitHub Releases.
- Local packaging requires an existing `target/release/reyalpcisum`:

```sh
./scripts/package-deb.sh              # version read from Cargo.toml
./scripts/package-deb.sh 0.1.0
```

## Third-Party Licenses

```sh
./scripts/update-third-party-licenses.sh
```

The script actually runs:

```sh
cargo about generate --workspace --offline about.hbs --output-file THIRD_PARTY_LICENSES.html
```

- Requires `cargo-about` to be installed.
- After adding a dependency, if its license is not in `about.toml`'s `accepted` list, add it before generating.
- After generating, update the manual notes in `THIRD_PARTY_NOTICES.md`.

## Icons

When `install.sh` finds fixed-size PNGs missing, it invokes `assets/render-icon-sizes.py` to generate 48/64/128 sizes.

## Debugging

```sh
REYALPCISUM_PERF=1 cargo run -p reyalpcisum-app --release
GPUI_WGPU_BACKENDS=vulkan cargo run -p reyalpcisum-app --release
REYALPCISUM_TRACE_WGPU=1 cargo run -p reyalpcisum-app --release
```

- `REYALPCISUM_PERF=1`: UI prints `rss/anon/file/threads` every second; service every 5 seconds.
- `GPUI_WGPU_BACKENDS` accepts `auto`, `vulkan`, `gl`; default prefers hardware Vulkan, falls back to hardware GL, and only then allows a software adapter.
- `REYALPCISUM_TRACE_WGPU=1`: prints the finally selected backend and failed candidates.
- Memory observation: `grep -E 'Rss|Anonymous|Private' /proc/<pid>/smaps_rollup`.
