"""Fail closed if a release resolves vulnerable bundled SQLite."""
import tomllib
from pathlib import Path
packages=tomllib.loads((Path(__file__).resolve().parents[1]/'Cargo.lock').read_text())['package']
versions=[p['version'] for p in packages if p['name']=='libsqlite3-sys']
if not versions or any('-' in v or tuple(map(int,v.split('.'))) < (0,39,0) for v in versions):
    raise SystemExit('Check Cargo.lock for RUSTSEC-2026-0459. Need libsqlite3-sys >= 0.39.0.')
print('libsqlite3-sys',*versions)
