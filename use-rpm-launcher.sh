#!/usr/bin/env bash
# Run as the desktop user after installing the RPM.
set -euo pipefail
id=io.github.danielbgto.TermForge
apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
[[ -x /usr/bin/termforge && -f /usr/share/applications/$id.desktop ]] || {
    echo 'Install the TermForge RPM first.' >&2; exit 1;
}
# io.local.TermForge was the ID before 0.31.0.
for name in "$id" io.local.TermForge; do
    file="$apps/$name.desktop"
    [[ -f $file ]] || continue
    if [[ -L $file ]] || ! grep -Eq '^Exec="/.*/target/(debug|release)/termforge"$' "$file"; then
        echo "Custom launcher left unchanged. Check $file" >&2
        exit 1
    fi
    backup=$(mktemp "$apps/$name.desktop.backup.XXXXXXXX")
    mv -- "$file" "$backup"
    echo "Old source launcher backed up to $backup"
done
if command -v kbuildsycoca6 >/dev/null; then kbuildsycoca6; fi
echo 'Launch TermForge from the applications menu or run /usr/bin/termforge.'
