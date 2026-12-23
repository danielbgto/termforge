"""Bundle only listed source files and the Cargo.lock used for the RPM."""
from pathlib import Path
import tempfile
import tomllib
import zipfile

root = Path(__file__).resolve().parents[1]
def bundle(root):
    version = tomllib.loads((root / "Cargo.toml").read_text())["package"]["version"]
    packages = tomllib.loads((root / "Cargo.lock").read_text())["package"]
    if not any(p["name"] == "termforge" and p["version"] == version and "source" not in p for p in packages):
        raise ValueError("Cargo.lock does not match the application version")
    name = f"termforge-{version}"
    dist = root / "dist"
    dist.mkdir(exist_ok=True)
    target = dist / f"{name}-locked.zip"
    files = (root / "packaging/source-files.txt").read_text().splitlines()
    with tempfile.TemporaryDirectory(dir=dist) as work:
        tmp = Path(work) / "sources.zip"
        with zipfile.ZipFile(tmp, "w", zipfile.ZIP_DEFLATED) as archive:
            for rel in files + ["Cargo.lock"]:
                src = root / rel
                if src.resolve() != src or not src.is_file():
                    raise ValueError(f"Missing or linked source file: {rel}")
                archive.write(src, f"{name}/{rel}")
        tmp.replace(target)
    return target

if __name__ == "__main__":
    print("Locked source archive", bundle(root))
