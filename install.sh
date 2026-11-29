#!/bin/sh
# Reyalpcisum Linux 安装脚本。
# 默认用户级安装，无需 sudo；--system 安装到 /usr/local 与 /usr/share。

set -eu

usage() {
    printf '%s\n' \
        "用法: ./install.sh [选项]" \
        "" \
        "默认: 构建 release 并安装到 ~/.local（bin、applications、icons/hicolor）" \
        "  --no-build      跳过 cargo build，使用已有的 target/release/reyalpcisum" \
        "  --system        系统级安装到 /usr/local/bin、/usr/share（需 root）" \
        "  --uninstall     移除已安装的文件" \
        "  -h, --help      显示帮助"
}

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
ROOT="$SCRIPT_DIR"
ASSETS="$ROOT/assets"
BIN_SRC="$ROOT/target/release/reyalpcisum"

MODE=install
BUILD=1
SYSTEM=0

while [ "$#" -gt 0 ]; do
    case "$1" in
        --no-build) BUILD=0 ;;
        --system) SYSTEM=1 ;;
        --uninstall) MODE=uninstall ;;
        -h|--help) usage; exit 0 ;;
        *) usage >&2; exit 2 ;;
    esac
    shift
done

if [ "$SYSTEM" -eq 1 ]; then
    if [ "$(id -u)" -ne 0 ]; then
        printf '%s\n' "错误：--system 需要 root，请使用 sudo ./install.sh --system ..." >&2
        exit 1
    fi
    BIN_DIR=/usr/local/bin
    APPLICATIONS_DIR=/usr/share/applications
    ICON_ROOT=/usr/share/icons/hicolor
else
    BIN_DIR="${HOME:?HOME 未设置}/.local/bin"
    APPLICATIONS_DIR="$HOME/.local/share/applications"
    ICON_ROOT="$HOME/.local/share/icons/hicolor"
fi

refresh_caches() {
    if command -v gtk-update-icon-cache >/dev/null 2>&1 && [ -d "$ICON_ROOT" ]; then
        gtk-update-icon-cache -f -t "$ICON_ROOT"
    fi
    if command -v update-desktop-database >/dev/null 2>&1 && [ -d "$APPLICATIONS_DIR" ]; then
        update-desktop-database "$APPLICATIONS_DIR" >/dev/null 2>&1 || true
    fi
}

remove_installed_files() {
    rm -f "$BIN_DIR/reyalpcisum" \
          "$APPLICATIONS_DIR/reyalpcisum.desktop" \
          "$ICON_ROOT/scalable/apps/reyalpcisum.svg" \
          "$ICON_ROOT/scalable/apps/reyalpcisum-tray-light.svg" \
          "$ICON_ROOT/scalable/apps/reyalpcisum-tray-dark.svg" \
          "$ICON_ROOT/512x512/apps/reyalpcisum.png"
    for size in 48 64 128; do
        rm -f "$ICON_ROOT/${size}x${size}/apps/reyalpcisum.png"
    done
}

if [ "$MODE" = uninstall ]; then
    remove_installed_files
    refresh_caches
    printf '%s\n' "已移除 $BIN_DIR/reyalpcisum 及其桌面项与图标。"
    exit 0
fi

if [ ! -d "$ASSETS" ]; then
    printf '%s\n' "错误：找不到资源目录 $ASSETS" >&2
    exit 1
fi

if [ "$BUILD" -eq 1 ]; then
    if ! command -v cargo >/dev/null 2>&1; then
        printf '%s\n' "错误：找不到 cargo，无法构建 release 二进制。" >&2
        exit 1
    fi
    printf '%s\n' "构建 release 二进制..."
    (cd "$ROOT" && cargo build --release -p reyalpcisum-app)
fi

if [ ! -f "$BIN_SRC" ]; then
    printf '%s\n' "错误：找不到 $BIN_SRC；先运行 cargo build --release -p reyalpcisum-app。" >&2
    exit 1
fi

if [ ! -f "$ASSETS/hicolor/48x48/apps/reyalpcisum.png" ] ||
   [ ! -f "$ASSETS/hicolor/64x64/apps/reyalpcisum.png" ] ||
   [ ! -f "$ASSETS/hicolor/128x128/apps/reyalpcisum.png" ]; then
    if ! command -v python3 >/dev/null 2>&1; then
        printf '%s\n' "错误：缺少固定尺寸 PNG 且找不到 python3，无法运行 assets/render-icon-sizes.py。" >&2
        exit 1
    fi
    python3 "$ASSETS/render-icon-sizes.py"
fi

mkdir -p "$BIN_DIR" \
         "$APPLICATIONS_DIR" \
         "$ICON_ROOT/scalable/apps" \
         "$ICON_ROOT/48x48/apps" \
         "$ICON_ROOT/64x64/apps" \
         "$ICON_ROOT/128x128/apps" \
         "$ICON_ROOT/512x512/apps"

install -m 755 "$BIN_SRC" "$BIN_DIR/reyalpcisum"
install -m 644 "$ASSETS/reyalpcisum.svg" "$ICON_ROOT/scalable/apps/reyalpcisum.svg"
# 托盘单独使用简化波形：安装后 SNI 优先按主题名渲染，未安装时回退到内嵌 pixmap。
install -m 644 "$ASSETS/reyalpcisum-tray-light.svg" \
               "$ICON_ROOT/scalable/apps/reyalpcisum-tray-light.svg"
install -m 644 "$ASSETS/reyalpcisum-tray-dark.svg" \
               "$ICON_ROOT/scalable/apps/reyalpcisum-tray-dark.svg"
install -m 644 "$ASSETS/reyalpcisum.png" "$ICON_ROOT/512x512/apps/reyalpcisum.png"
for size in 48 64 128; do
    install -m 644 "$ASSETS/hicolor/${size}x${size}/apps/reyalpcisum.png" \
                   "$ICON_ROOT/${size}x${size}/apps/reyalpcisum.png"
done

desktop_tmp=$(mktemp)
trap 'rm -f "$desktop_tmp"' EXIT
sed "s|^Exec=.*|Exec=$BIN_DIR/reyalpcisum|" "$ASSETS/reyalpcisum.desktop" > "$desktop_tmp"
install -m 644 "$desktop_tmp" "$APPLICATIONS_DIR/reyalpcisum.desktop"
rm -f "$desktop_tmp"
trap - EXIT

refresh_caches
printf '%s\n' "安装完成："
printf '  二进制: %s\n' "$BIN_DIR/reyalpcisum"
printf '  桌面项: %s\n' "$APPLICATIONS_DIR/reyalpcisum.desktop"
printf '  图标:   %s\n' "$ICON_ROOT"
