#!/usr/bin/env bash
# Build as a normal user. Only installation via dnf needs root.
set -euo pipefail
cd "$(dirname "$0")"
for tool in cargo rustc cc pkg-config rpmbuild rpm desktop-file-validate tar gzip ssh python3; do
    command -v "$tool" >/dev/null || { echo "Missing $tool. See README.md." >&2; exit 1; }
done
pkg-config --print-errors --exists 'gtk4 >= 4.10' 'vte-2.91-gtk4 >= 0.72' webkitgtk-6.0 'freerdp3 >= 3.15' freerdp-client3 winpr3
desktop-file-validate packaging/io.github.danielbgto.TermForge.desktop
version=$(python3 -I -c 'import tomllib; print(tomllib.load(open("Cargo.toml","rb"))["package"]["version"])')
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
name="termforge-$version"
export CARGO_TARGET_DIR="$PWD/target"
# Rust writes source paths into the program. Leave out the name of your home folder.
if [[ -n ${HOME:-} && $HOME != *[[:space:]=]* ]]; then
    export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/build"
fi
if [[ ! -f Cargo.lock ]]; then cargo generate-lockfile; fi
python3 -I packaging/verify-lock.py
if command -v cargo-audit >/dev/null; then
    cargo audit
else
    echo "Warning: cargo-audit missing. Only the SQLite lockfile check ran." >&2
fi
cargo build --release --locked
cargo test --release --locked
if [[ -n ${HOME:-} ]] && grep -aqF "$HOME/" "$CARGO_TARGET_DIR/release/termforge"; then
    echo "Warning: the program contains the path $HOME." >&2
fi
for check in tests/check-*.py; do
    TF_TEST_PROFILE=release /usr/bin/python3 -I "$check"
done
work=$(mktemp -d /tmp/termforge-rpm.XXXXXXXX)
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$work"/{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS}
bash packaging/stage.sh "$work/$name" "$CARGO_TARGET_DIR/release/termforge"
tar -C "$work" -czf "$work/SOURCES/$name.tar.gz" "$name"
rpmbuild -bb --define "_topdir $work" --define "_buildhost localhost" --define "tf_version $version" packaging/termforge.spec
shopt -s nullglob
packages=("$work"/RPMS/*/"$name"-*.rpm)
[[ ${#packages[@]} == 1 ]] || { echo "Expected exactly one application RPM." >&2; exit 1; }
rpm -K --nosignature "${packages[0]}"
rpm -qpl "${packages[0]}"
mkdir -p dist
out="dist/$(basename "${packages[0]}")"
install -m644 "${packages[0]}" "$out"
python3 -I packaging/locked-source.py
printf '\nReady. Quit TermForge, then run\n  sudo dnf install ./%s\n  bash use-rpm-launcher.sh\n' "$out"
