#!/bin/sh
# Reyalpcisum Linux 安装脚本。
# 默认用户级安装，无需 sudo；--system 安装到 /usr/local 与 /usr/share。

set -eu

usage() {
    printf '%s\n' \
        "用法: ./install.sh [选项]" \
        "" \
        "默认: 构建 release 并安装到 ~/.local（bin、applications、dbus-1/services、icons/hicolor）" \
        "  --no-build      跳过 cargo build，使用已有的 target/release/reyalpcisum" \
        "  --system        系统级安装到 /usr/local/bin、/usr/share（需 root）" \
        "  --uninstall     移除已安装的文件（含桌面项与 D-Bus service）" \
        "  -h, --help      显示帮助"
}

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
ROOT="$SCRIPT_DIR"
ASSETS="$ROOT/assets"
BIN_SRC="$ROOT/target/release/reyalpcisum"
# 桌面项与 D-Bus service 文件共用同一 ID，也是应用申请的 well-known bus name。
DESKTOP_ID=io.github.Tomatos03.Reyalpcisum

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
    SERVICES_DIR=/usr/share/dbus-1/services
    ICON_ROOT=/usr/share/icons/hicolor
else
    HOME_DIR="${HOME:?HOME 未设置}"
    DATA_HOME="${XDG_DATA_HOME:-$HOME_DIR/.local/share}"
    BIN_DIR="$HOME_DIR/.local/bin"
    APPLICATIONS_DIR="$DATA_HOME/applications"
    SERVICES_DIR="$DATA_HOME/dbus-1/services"
    ICON_ROOT="$DATA_HOME/icons/hicolor"
fi

refresh_caches() {
    if command -v gtk-update-icon-cache >/dev/null 2>&1 && [ -d "$ICON_ROOT" ]; then
        gtk-update-icon-cache -f -t "$ICON_ROOT"
    fi
    if command -v update-desktop-database >/dev/null 2>&1 && [ -d "$APPLICATIONS_DIR" ]; then
        update-desktop-database "$APPLICATIONS_DIR" >/dev/null 2>&1 || true
    fi
    # 运行中的 session bus 不一定监听新创建的 service 目录；显式 reload 让
    # DBusActivatable 立即生效。失败（例如 root 没有 session bus）不影响安装。
    if command -v busctl >/dev/null 2>&1; then
        busctl --user call org.freedesktop.DBus /org/freedesktop/DBus \
            org.freedesktop.DBus ReloadConfig >/dev/null 2>&1 || true
    elif command -v dbus-send >/dev/null 2>&1; then
        dbus-send --session --type=method_call --dest=org.freedesktop.DBus \
            /org/freedesktop/DBus org.freedesktop.DBus.ReloadConfig >/dev/null 2>&1 || true
    fi
}

remove_installed_files() {
    # reyalpcisum.desktop 是 D-Bus 单实例改造前的旧入口，顺手清理。
    rm -f "$BIN_DIR/reyalpcisum" \
          "$APPLICATIONS_DIR/$DESKTOP_ID.desktop" \
          "$APPLICATIONS_DIR/reyalpcisum.desktop" \
          "$SERVICES_DIR/$DESKTOP_ID.service" \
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
    printf '%s\n' "已移除 $BIN_DIR/reyalpcisum、桌面项 $APPLICATIONS_DIR/$DESKTOP_ID.desktop、" \
        "D-Bus service $SERVICES_DIR/$DESKTOP_ID.service 及其图标。"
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
         "$SERVICES_DIR" \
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
service_tmp=$(mktemp)
trap 'rm -f "$desktop_tmp" "$service_tmp"' EXIT
sed "s|^Exec=.*|Exec=$BIN_DIR/reyalpcisum|" \
    "$ASSETS/$DESKTOP_ID.desktop" > "$desktop_tmp"
install -m 644 "$desktop_tmp" "$APPLICATIONS_DIR/$DESKTOP_ID.desktop"
# D-Bus activation 用 service 文件拉起二进制；name 与桌面项 ID 一致。
sed "s|@REYALPCISUM_BIN@|$BIN_DIR/reyalpcisum|" \
    "$ASSETS/$DESKTOP_ID.service" > "$service_tmp"
install -m 644 "$service_tmp" "$SERVICES_DIR/$DESKTOP_ID.service"
rm -f "$desktop_tmp" "$service_tmp"
trap - EXIT

refresh_caches
printf '%s\n' "安装完成："
printf '  二进制:    %s\n' "$BIN_DIR/reyalpcisum"
printf '  桌面项:    %s\n' "$APPLICATIONS_DIR/$DESKTOP_ID.desktop"
printf '  D-Bus 服务: %s\n' "$SERVICES_DIR/$DESKTOP_ID.service"
printf '  图标:      %s\n' "$ICON_ROOT"
