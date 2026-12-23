"""Schema upgrade and persistence smoke test. Uses only a temporary database."""
from pathlib import Path
import tempfile, sqlite3, re
root=Path(__file__).resolve().parents[1]
def schema(path):
    return path.read_text().split('execute_batch("')[1].split('")')[0]
new=schema(root/'src/store.rs')
old=new.replace('        CREATE TABLE IF NOT EXISTS shortcuts(action TEXT PRIMARY KEY, accelerator TEXT NOT NULL);\n','')
old=re.sub(r"        CREATE TABLE IF NOT EXISTS (?:profiles|appearance|session_zoom|clusters|cluster_members|folded_folders)[^;]*;\n","",old)
if (root.parent/'termforge-0.12.0/src/store.rs').exists():
    assert old==schema(root.parent/'termforge-0.12.0/src/store.rs')
assert 'shortcuts' not in old
prefs=(root/"src/prefs.rs").read_text()
fields=re.findall(r'^    \("([a-z_]+)","[^"]+",(\d+),(?:Check|Choice|Number)',prefs,re.M)
assert len(fields)==len(dict(fields)) and len(fields)>=35
defaults={key:int(v) for key,v in fields}
assert defaults["tab_previous"] == defaults["tab_number"] == 1
assert defaults["startup"]==2
assert defaults["highlight_on"]==1 and defaults["engine"]==0
assert defaults["tray"]==defaults["confirm"]==1
assert defaults["right"]==defaults["tray_start"]==defaults["tray_close"]==0
with tempfile.TemporaryDirectory() as work:
    path=Path(work)/'connections.sqlite3'
    db=sqlite3.connect(path)
    db.executescript(old)
    db.execute("INSERT INTO items(name,target) VALUES('Demo','me@lab')")
    db.execute("INSERT INTO routes(item,jump) VALUES(1,'gw')")
    db.execute("INSERT INTO preferences VALUES('sidebar',310)")
    db.commit()
    db.executescript(new)
    db.executescript(new)
    assert db.execute("SELECT value FROM preferences WHERE key='sidebar'").fetchone()==(310,)
    defaults.update(right=1,sidebar=310,tray_close=1)
    db.executemany("INSERT OR REPLACE INTO preferences VALUES(?,?)",defaults.items())
    db.execute("INSERT INTO shortcuts VALUES('move-panel','F8')")
    db.commit()
    db.close()
    with sqlite3.connect(path) as db:
        assert dict(db.execute("SELECT * FROM preferences"))==defaults
        assert dict(db.execute("SELECT * FROM shortcuts"))=={"move-panel":"F8"}
        assert db.execute("SELECT name,target,jump FROM items JOIN routes ON id=item").fetchall()==[("Demo","me@lab","gw")]
        assert db.execute("PRAGMA integrity_check").fetchone()==("ok",)
print(f"Preferences schema check passed with {len(fields)} settings.")
