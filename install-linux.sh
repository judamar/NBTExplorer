#!/bin/sh
# Builds NBTExplorer with Mono and installs a launcher for the current user.
set -eu
cd "$(dirname "$0")"

for cmd in mono msbuild; do
    command -v "$cmd" >/dev/null || { echo "Missing '$cmd'. On Arch/CachyOS: sudo pacman -S mono mono-msbuild libgdiplus" >&2; exit 1; }
done

# AnyCPU is required: the default x86 configuration does not define WINDOWS (array editing).
msbuild NBTExplorer/NBTExplorer.csproj /p:Configuration=Release /p:Platform=AnyCPU /v:minimal

data="${XDG_DATA_HOME:-$HOME/.local/share}"
app="$data/nbtexplorer"
bin="$HOME/.local/bin"
mkdir -p "$app" "$bin" "$data/applications" "$data/icons/hicolor/256x256/apps"

cp NBTExplorer/bin/Release/*.exe NBTExplorer/bin/Release/*.dll "$app/"
cp NBTExplorer/Resources/Dead_Bush_256.png "$data/icons/hicolor/256x256/apps/nbtexplorer.png"

# WinForms is X11 only; on niri it runs through xwayland-satellite, which sets DISPLAY.
cat > "$bin/nbtexplorer" <<LAUNCHER
#!/bin/sh
[ -n "\${DISPLAY:-}" ] || { echo "No X display. On niri, install xwayland-satellite and log in again." >&2; exit 1; }
exec mono "$app/NBTExplorer.exe" "\$@"
LAUNCHER
chmod +x "$bin/nbtexplorer"

cat > "$data/applications/nbtexplorer.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=NBTExplorer
Comment=Minecraft NBT editor
Exec="$bin/nbtexplorer" %F
Icon=nbtexplorer
Categories=Utility;
Terminal=false
DESKTOP

command -v zenity >/dev/null || echo "Optional: install zenity to use the system file chooser."
echo "Installed. Run: $bin/nbtexplorer"
