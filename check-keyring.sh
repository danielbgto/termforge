#!/usr/bin/env bash
# No secrets are stored or retrieved by this check.
set -eu
if ! test -x /usr/bin/secret-tool; then
    echo 'Missing secret-tool. Install with sudo dnf install libsecret'
    exit 1
fi
if ! command -v gdbus >/dev/null; then
    echo 'Missing gdbus. Check your GLib installation.'
    exit 1
fi
if ! gdbus call --session --dest org.freedesktop.secrets --object-path /org/freedesktop/secrets \
        --method org.freedesktop.DBus.Peer.Ping --timeout 12 >/dev/null; then
    echo 'Secret Service is unavailable. Check your desktop wallet in this desktop session.'
    exit 1
fi
echo 'secret-tool is installed and Secret Service answered. Storage and unlocking still need a login test.'
