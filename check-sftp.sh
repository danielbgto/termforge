#!/usr/bin/env bash
# Read-only diagnostic. No file names or credentials are printed by this script.
set -euo pipefail
target=${1:-}
port=${2:-}
if [[ ! $target =~ ^[a-zA-Z0-9_][a-zA-Z0-9_.-]*(@[a-zA-Z0-9_][a-zA-Z0-9_.-]*)?$ ]]; then
    echo "Usage: bash check-sftp.sh [user@]host [port]" >&2
    exit 2
fi
args=()
if [[ -n $port ]]; then
    [[ $port =~ ^[0-9]{1,5}$ ]] && (( 10#$port >= 1 && 10#$port <= 65535 )) || exit 2
    args=(-p "$port")
fi
for tool in sshfs fusermount3 findmnt; do
    command -v "$tool" >/dev/null || { echo "Missing $tool"; exit 1; }
done
mountdir=$(mktemp -d "${XDG_RUNTIME_DIR:?Start in your desktop session}/termforge-check-XXXXXXXX")
cleanup() {
    if findmnt -rn -M "$mountdir" >/dev/null; then
        fusermount3 -uz "$mountdir" || return 1
    fi
    rmdir "$mountdir"
}
trap cleanup EXIT
echo "Testing read-only SSHFS home for $target…"
sshfs -o ro,ConnectTimeout=15,noexec,nosuid,nodev "${args[@]}" "$target:" "$mountdir"
findmnt -rn -M "$mountdir" -o FSTYPE
ls -A "$mountdir" >/dev/null
echo "Remote directory listing succeeded."
