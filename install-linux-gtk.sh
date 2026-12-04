#!/bin/sh
# Builds the GTK4/libadwaita NBT editor and installs it with a launcher for the current user.
set -eu
cd "$(dirname "$0")"

command -v cargo >/dev/null && pkg-config --exists 'gtk4 >= 4.16' 'libadwaita-1 >= 1.7' ||
    { echo "Missing build requirements. On Arch/CachyOS: sudo pacman -S rust gtk4 libadwaita pkgconf" >&2; exit 1; }

# --target-dir keeps the binary path known even if CARGO_TARGET_DIR is set
cargo build --release --locked --manifest-path gtk/Cargo.toml --target-dir gtk/target

data="${XDG_DATA_HOME:-$HOME/.local/share}"
bin="$HOME/.local/bin"
mkdir -p "$bin" "$data/applications" "$data/icons/hicolor/256x256/apps"

install -m 755 gtk/target/release/nbtexplorer-gtk "$bin/nbtexplorer-gtk"
cp NBTExplorer/Resources/Dead_Bush_256.png "$data/icons/hicolor/256x256/apps/nbtexplorer-gtk.png"

# The file name matches the application id so Wayland compositors find the icon.
cat > "$data/applications/io.github.nbtexplorer.Gtk.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=NBTExplorer GTK
Comment=Editor NBT de Minecraft
Exec="$bin/nbtexplorer-gtk" %F
Icon=nbtexplorer-gtk
Categories=Utility;
Terminal=false
DESKTOP

echo "Installed. Run: $bin/nbtexplorer-gtk"
