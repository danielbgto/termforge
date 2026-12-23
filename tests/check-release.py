"""Check CPU portability and packaging without installing the RPM."""
import tomllib
from pathlib import Path
root = Path(__file__).resolve().parents[1]
manifest = tomllib.loads((root / 'Cargo.toml').read_text())
assert manifest['profile']['release'] == {'opt-level':3,'lto':'thin','codegen-units':1,'strip':'symbols'}
spec = (root / 'packaging/termforge.spec').read_text()
assert '1%{?dist}' in spec and 'ExclusiveArch:  x86_64' in spec
assert 'Requires(pre):  glibc' not in spec
for path in [root/'build.sh', root/'build-rpm.sh', root/'build-deb.sh', *root.glob('packaging/*.sh'),root/'packaging/termforge.spec']:
    text = path.read_text()
    for flag in ['target-cpu', '-march=', 'check-cpu.sh','packaging/v3.sh','x86-64-v3','x86_64_v3']:
        assert flag not in text, (path,flag)
files = (root/'packaging/source-files.txt').read_text().splitlines()
assert 'tests/check-release.py' in files
assert all((root/f).is_file() for f in files)
print('Standard x86_64 packaging and release optimizations checked.')
assert manifest['package']['license'] == 'GPL-3.0-only'
assert 'License:        GPL-3.0-only' in spec and '%license ' in spec
assert 'LICENSE' in files and 'Version 3, 29 June 2007' in (root/'LICENSE').read_text()
assert 'LICENSE' in (root/'packaging/stage.sh').read_text()
control = (root/'packaging/debian-control').read_text()
for name in ['openssh-client','sshfs','fuse3','python3-yaml','libsecret-tools','polkitd','ksshaskpass']:
    assert f' {name}' in control, name
assert 'License: MIT' in (root/'packaging/debian-copyright').read_text()
print('License and source manifest checked.')
