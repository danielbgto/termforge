#!/usr/bin/env bash
# Install a desktop entry for this build only, without administrative rights.
set -euo pipefail
cd "$(dirname "$0")"
id=io.github.danielbgto.TermForge
data="${XDG_DATA_HOME:-$HOME/.local/share}"
exe="$PWD/target/debug/termforge"
[[ -x $exe ]] || { echo "Run bash build.sh first." >&2; exit 1; }
install -Dm644 "assets/$id.svg" "$data/icons/hicolor/scalable/apps/$id.svg"
for n in 16 22 32 48 64 128 256; do
    install -Dm644 "assets/app$n.png" "$data/icons/hicolor/${n}x${n}/apps/$id.png"
done
mkdir -p "$data/applications"
# Before 0.31.0 the application had another ID. Remove the launcher this script made.
old=io.local.TermForge
if [[ -f "$data/applications/$old.desktop" && ! -L "$data/applications/$old.desktop" ]] &&
    grep -Eq '^Exec="/.*/target/(debug|release)/termforge"$' "$data/applications/$old.desktop"; then
    rm -f -- "$data/applications/$old.desktop" "$data/icons/hicolor/scalable/apps/$old.svg" \
        "$data"/icons/hicolor/{16x16,22x22,32x32,48x48,64x64,128x128,256x256}/apps/"$old.png"
    echo "Removed the launcher of the older version."
fi
python3 -I - "$exe" "$data/applications/$id.desktop" <<'PY'
import sys
from pathlib import Path
exe=sys.argv[1]
if any(c in exe for c in '\n\r"$\x60\\%'):
    sys.exit("Move the source directory to a simple path and try again.")
Path(sys.argv[2]).write_text(f"""[Desktop Entry]
Type=Application
Name=TermForge
Comment=SSH, SFTP and remote desktops
Exec="{exe}"
Icon=io.github.danielbgto.TermForge
Terminal=false
StartupWMClass=io.github.danielbgto.TermForge
Categories=Network;TerminalEmulator;
""")
PY
if command -v update-desktop-database >/dev/null; then update-desktop-database "$data/applications" || true; fi
if command -v kbuildsycoca6 >/dev/null; then kbuildsycoca6 || echo "Refresh the launcher by signing out and back in."; fi
echo "Installed the TermForge launcher for $exe"
