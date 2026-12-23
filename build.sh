#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
for tool in cargo rustc cc pkg-config ssh sftp sshfs fusermount3; do
    command -v "$tool" >/dev/null || { echo "Missing $tool. See README.md" >&2; exit 1; }
done
pkg-config --print-errors --exists 'gtk4 >= 4.10' 'vte-2.91-gtk4 >= 0.72' webkitgtk-6.0 'freerdp3 >= 3.15' freerdp-client3 winpr3
rustc --version
cargo --version
pkg-config --modversion gtk4 vte-2.91-gtk4
if /usr/bin/python3 -I -c 'import yaml' 2>/dev/null; then
    /usr/bin/python3 -I tests/check-import.py
    /usr/bin/python3 -I tests/check-rdp-import.py
    /usr/bin/python3 -I tests/check-moba.py
    /usr/bin/python3 -I tests/check-moba-options.py
    /usr/bin/python3 -I tests/check-web.py
    /usr/bin/python3 -I tests/check-native.py
    /usr/bin/python3 -I tests/check-keyring-import.py
else
    echo "Install python3-pyyaml to use the Ásbrú importer."
fi
/usr/bin/python3 -I tests/check-embed.py
/usr/bin/python3 -I tests/check-clusters.py
/usr/bin/python3 -I tests/check-folder-state.py
/usr/bin/python3 -I tests/check-preferences.py
/usr/bin/python3 -I tests/check-appearance.py
/usr/bin/python3 -I tests/check-deletion.py
/usr/bin/python3 -I tests/check-ct.py
/usr/bin/python3 -I tests/check-profiles.py
/usr/bin/python3 -I tests/check-mounts.py
/usr/bin/python3 -I tests/check-sftp-routing.py
/usr/bin/python3 -I tests/check-sftp-servers.py
/usr/bin/python3 -I tests/check-monitor.py
/usr/bin/python3 -I tests/check-stability.py
/usr/bin/python3 -I tests/check-passwords.py
/usr/bin/python3 -I tests/check-reveal.py
/usr/bin/python3 -I tests/check-export.py
/usr/bin/python3 -I tests/check-restore.py
/usr/bin/python3 -I tests/check-archive.py
if [[ ! -f Cargo.lock ]]; then cargo generate-lockfile; fi
python3 -I packaging/verify-lock.py
cargo test --locked
cargo build --locked
/usr/bin/python3 -I tests/check-pty.py
echo "Ready. Run ./target/debug/termforge"
