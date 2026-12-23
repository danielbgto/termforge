#!/usr/bin/env bash
# Build a package for Ubuntu or Debian as a normal user. Only apt needs root.
set -euo pipefail
cd "$(dirname "$0")"
for tool in cargo rustc cc pkg-config dpkg-deb dpkg-shlibdeps desktop-file-validate ssh python3; do
    command -v "$tool" >/dev/null || { echo "Missing $tool. See README.md." >&2; exit 1; }
done
rust=$(rustc --version | cut -d' ' -f2)
if ! dpkg --compare-versions "$rust" ge 1.89; then
    echo "Rust $rust is too old, 1.89 is needed. Install a newer one from https://rustup.rs and try again." >&2
    exit 1
fi
pkg-config --print-errors --exists 'gtk4 >= 4.10' 'vte-2.91-gtk4 >= 0.72' webkitgtk-6.0 'freerdp3 >= 3.15' freerdp-client3 winpr3
desktop-file-validate packaging/io.github.danielbgto.TermForge.desktop
version=$(python3 -I -c 'import tomllib; print(tomllib.load(open("Cargo.toml","rb"))["package"]["version"])')
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
arch=$(dpkg --print-architecture)
export CARGO_TARGET_DIR="$PWD/target"
# Rust writes source paths into the program. Leave out the name of your home folder.
if [[ -n ${HOME:-} && $HOME != *[[:space:]=]* ]]; then
    export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/build"
fi
if [[ ! -f Cargo.lock ]]; then cargo generate-lockfile; fi
python3 -I packaging/verify-lock.py
cargo build --release --locked
cargo test --release --locked
if [[ -n ${HOME:-} ]] && grep -aqF "$HOME/" "$CARGO_TARGET_DIR/release/termforge"; then
    echo "Warning: the program contains the path $HOME." >&2
fi
for check in tests/check-*.py; do
    TF_TEST_PROFILE=release /usr/bin/python3 -I "$check"
done

work=$(mktemp -d /tmp/termforge-deb.XXXXXXXX)
trap 'rm -rf -- "$work"' EXIT
root="$work/termforge"
bash packaging/stage.sh "$root" "$CARGO_TARGET_DIR/release/termforge"
chmod -R u=rwX,go=rX "$root"
# Debian keeps the license in the documentation folder.
doc="$root/usr/share/doc/termforge"
rm -r "$root/usr/share/licenses"
install -m644 packaging/debian-copyright "$doc/copyright"

# The libraries and their versions come from the program itself.
mkdir -p "$work/debian" "$root/DEBIAN"
printf 'Source: termforge\n\nPackage: termforge\nArchitecture: any\n' > "$work/debian/control"
libraries=$(cd "$work" && dpkg-shlibdeps -O termforge/usr/bin/termforge | sed -n 's/^shlibs:Depends=//p')
[[ -n $libraries ]] || { echo "The library dependencies are missing." >&2; exit 1; }
size=$(du -sk --exclude=DEBIAN "$root" | cut -f1)
sed -e "s|@VERSION@|$version|" -e "s|@ARCH@|$arch|" -e "s|@SIZE@|$size|" -e "s|@LIBRARIES@|$libraries|" \
    packaging/debian-control > "$root/DEBIAN/control"
(cd "$root" && find usr -type f -print0 | sort -z | xargs -0 md5sum > DEBIAN/md5sums)
chmod 644 "$root/DEBIAN/control" "$root/DEBIAN/md5sums"

mkdir -p dist
out="dist/termforge_${version}_${arch}.deb"
dpkg-deb --root-owner-group --build "$root" "$out"
dpkg-deb --info "$out"
dpkg-deb --contents "$out"
printf '\nReady. Quit TermForge, then run\n  sudo apt install ./%s\n' "$out"
