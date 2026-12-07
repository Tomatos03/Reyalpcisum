#!/bin/sh
# 从 target/release/reyalpcisum 直接打包 amd64 .deb。
#
# 不依赖 cargo-deb / dpkg-buildpackage：安装布局与 install.sh 的 --system
# 分支保持一致，只是额外带上 DEBIAN/control 与维护脚本。
set -eu

ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
BIN_SRC="$ROOT/target/release/reyalpcisum"
ASSETS="$ROOT/assets"
DESKTOP_ID=io.github.Tomatos03.Reyalpcisum
PACKAGE=reyalpcisum
ARCH=amd64
OUT_DIR="$ROOT/target/deb"

usage() {
    printf '%s\n' \
        "用法: ./scripts/package-deb.sh [version]" \
        "" \
        "默认版本从根 Cargo.toml 的 [workspace.package] 读取。" \
        "要求 target/release/reyalpcisum 已存在；产物写入 target/deb/。"
}

case "${1:-}" in
    -h|--help) usage; exit 0 ;;
esac

workspace_version() {
    sed -n '/^\[workspace\.package\]/,/^\[/s/^version[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' \
        "$ROOT/Cargo.toml" | head -n 1
}

VERSION="${1:-$(workspace_version)}"
if [ -z "$VERSION" ]; then
    printf '%s\n' "错误：无法从 Cargo.toml 读取 workspace 版本，请显式传入版本号。" >&2
    exit 1
fi
if [ ! -f "$BIN_SRC" ]; then
    printf '%s\n' "错误：找不到 $BIN_SRC；先运行 cargo build --release -p reyalpcisum-app。" >&2
    exit 1
fi

mkdir -p "$OUT_DIR"
WORK=$(mktemp -d "${TMPDIR:-/tmp}/reyalpcisum-deb.XXXXXX")
trap 'rm -rf "$WORK"' EXIT INT TERM

PKGROOT="$WORK/pkg"
mkdir -p \
    "$PKGROOT/DEBIAN" \
    "$PKGROOT/usr/bin" \
    "$PKGROOT/usr/share/applications" \
    "$PKGROOT/usr/share/dbus-1/services" \
    "$PKGROOT/usr/share/doc/$PACKAGE" \
    "$PKGROOT/usr/share/icons/hicolor/scalable/apps" \
    "$PKGROOT/usr/share/icons/hicolor/48x48/apps" \
    "$PKGROOT/usr/share/icons/hicolor/64x64/apps" \
    "$PKGROOT/usr/share/icons/hicolor/128x128/apps" \
    "$PKGROOT/usr/share/icons/hicolor/512x512/apps"

install -m 755 "$BIN_SRC" "$PKGROOT/usr/bin/reyalpcisum"
install -m 644 "$ASSETS/reyalpcisum.svg" \
    "$PKGROOT/usr/share/icons/hicolor/scalable/apps/reyalpcisum.svg"
install -m 644 "$ASSETS/reyalpcisum-tray-light.svg" \
    "$PKGROOT/usr/share/icons/hicolor/scalable/apps/reyalpcisum-tray-light.svg"
install -m 644 "$ASSETS/reyalpcisum-tray-dark.svg" \
    "$PKGROOT/usr/share/icons/hicolor/scalable/apps/reyalpcisum-tray-dark.svg"
install -m 644 "$ASSETS/reyalpcisum.png" \
    "$PKGROOT/usr/share/icons/hicolor/512x512/apps/reyalpcisum.png"
for size in 48 64 128; do
    install -m 644 "$ASSETS/hicolor/${size}x${size}/apps/reyalpcisum.png" \
        "$PKGROOT/usr/share/icons/hicolor/${size}x${size}/apps/reyalpcisum.png"
done
install -m 644 "$ROOT/LICENSE" "$PKGROOT/usr/share/doc/$PACKAGE/copyright"

# .deb 的 postinst 以 root 运行，无法可靠 reload 当前用户的 session bus。
# 关掉 DBusActivatable 让桌面直接执行 Exec；单实例仍由应用自己的 D-Bus 仲裁处理。
sed -e "s|^Exec=.*|Exec=/usr/bin/reyalpcisum|" \
    -e "s|^DBusActivatable=.*|DBusActivatable=false|" \
    "$ASSETS/$DESKTOP_ID.desktop" \
    > "$PKGROOT/usr/share/applications/$DESKTOP_ID.desktop"
sed "s|@REYALPCISUM_BIN@|/usr/bin/reyalpcisum|" \
    "$ASSETS/$DESKTOP_ID.service" \
    > "$PKGROOT/usr/share/dbus-1/services/$DESKTOP_ID.service"
chmod 644 \
    "$PKGROOT/usr/share/applications/$DESKTOP_ID.desktop" \
    "$PKGROOT/usr/share/dbus-1/services/$DESKTOP_ID.service"

# 依赖优先由 dpkg-shlibdeps 从二进制实际的 shlibs 生成；CI/精简环境缺少
# 该工具或分析失败时退回明确的运行时列表。
FALLBACK_DEPENDS="libc6, libgcc-s1, libstdc++6, libglib2.0-0t64 | libglib2.0-0, \
libgstreamer1.0-0, libgstreamer-plugins-base1.0-0, libxcb1, libxkbcommon0, \
libxkbcommon-x11-0, libvulkan1, libwayland-client0, libwayland-cursor0, libfontconfig1, \
libasound2t64 | libasound2, libzstd1, libssl3t64 | libssl3, xdg-utils, \
gstreamer1.0-plugins-base, gstreamer1.0-plugins-good, gstreamer1.0-plugins-bad, \
gstreamer1.0-libav, libgl1, libegl1"
SHLIB_DEPENDS=""
if command -v dpkg-shlibdeps >/dev/null 2>&1; then
    SHLIB_DIR="$WORK/shlibdeps"
    mkdir -p "$SHLIB_DIR/debian"
    : > "$SHLIB_DIR/debian/control"
    if SHLIB_OUTPUT=$(cd "$SHLIB_DIR" && dpkg-shlibdeps -O "$BIN_SRC" 2>/dev/null); then
        SHLIB_DEPENDS=$(printf '%s\n' "$SHLIB_OUTPUT" |
            sed -n 's/^shlibs:Depends=//p' | head -n 1)
    fi
fi
if [ -z "$SHLIB_DEPENDS" ]; then
    SHLIB_DEPENDS="$FALLBACK_DEPENDS"
else
    # GStreamer 插件、Vulkan 与 xdg-open 不是二进制的直接 NEEDED 项，
    # dpkg-shlibdeps 看不到；这些运行时依赖需要显式补上。
    SHLIB_DEPENDS="$SHLIB_DEPENDS, libvulkan1, libwayland-client0, libwayland-cursor0, libfontconfig1, \
xdg-utils, gstreamer1.0-plugins-base, gstreamer1.0-plugins-good, \
gstreamer1.0-plugins-bad, gstreamer1.0-libav, libasound2t64 | libasound2, libgl1, libegl1"
fi

INSTALLED_SIZE=$(du -sk "$PKGROOT" | awk '{print $1}')

cat > "$PKGROOT/DEBIAN/control" <<EOF
Package: $PACKAGE
Version: $VERSION
Section: sound
Priority: optional
Architecture: $ARCH
Maintainer: Tomatos03 <Tomatos03@users.noreply.github.com>
Homepage: https://github.com/Tomatos03/Reyalpcisum
Installed-Size: $INSTALLED_SIZE
Depends: $SHLIB_DEPENDS
Description: Third-party NetEase Cloud Music client for Linux
 Reyalpcisum is an unofficial NetEase Cloud Music client rendered with GPUI.
 It runs a windowless service process for playback, tray, MPRIS and desktop
 lyrics, while the UI is a separate process that exits when minimized to tray.
EOF

cat > "$PKGROOT/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor >/dev/null 2>&1 || true
fi
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications >/dev/null 2>&1 || true
fi
exit 0
EOF

cat > "$PKGROOT/DEBIAN/postrm" <<'EOF'
#!/bin/sh
set -e
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor >/dev/null 2>&1 || true
fi
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications >/dev/null 2>&1 || true
fi
exit 0
EOF

chmod 755 "$PKGROOT/DEBIAN/postinst" "$PKGROOT/DEBIAN/postrm"

OUTPUT="$OUT_DIR/${PACKAGE}_${VERSION}_${ARCH}.deb"
dpkg-deb --build --root-owner-group "$PKGROOT" "$OUTPUT" >/dev/null
printf '%s\n' "$OUTPUT"
