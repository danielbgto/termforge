#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
dest=${1:?Absolute staging directory required}
binary=${2:?Release binary required}
[[ $dest == /* && $dest != / && -x $binary ]] || exit 1
id=io.github.danielbgto.TermForge
install -Dm755 "$binary" "$dest/usr/bin/termforge"
install -Dm644 "packaging/$id.desktop" "$dest/usr/share/applications/$id.desktop"
icons="$dest/usr/share/icons/hicolor"
install -Dm644 "assets/$id.svg" "$icons/scalable/apps/$id.svg"
for size in 16 22 32 48 64 128 256; do
    install -Dm644 "assets/app$size.png" "$icons/${size}x${size}/apps/$id.png"
done
install -Dm644 README.md "$dest/usr/share/doc/termforge/README.md"
install -Dm644 CHANGELOG.md "$dest/usr/share/doc/termforge/CHANGELOG.md"
install -Dm644 docs/guide.md "$dest/usr/share/doc/termforge/docs/guide.md"
install -Dm644 packaging/io.github.danielbgto.termforge.policy "$dest/usr/share/polkit-1/actions/io.github.danielbgto.termforge.policy"
install -Dm644 LICENSE "$dest/usr/share/licenses/termforge/LICENSE"
