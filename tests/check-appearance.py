"""Reopen an upgraded disposable database and check style and zoom lifetimes."""
from pathlib import Path
import tempfile, sqlite3, re
root=Path(__file__).resolve().parents[1]
def schema(project):
    return (project/'src/store.rs').read_text().split('execute_batch("')[1].split('")')[0]
new=schema(root)
previous=re.sub(r'        CREATE TABLE IF NOT EXISTS (?:appearance|session_zoom|clusters|cluster_members|folded_folders)[^;]*;\n','',new)
if (root.parent/'termforge-0.15.1/src/store.rs').exists():
    assert previous==schema(root.parent/'termforge-0.15.1')
with tempfile.TemporaryDirectory() as work:
    path=Path(work)/'test.sqlite3'
    db=sqlite3.connect(path)
    db.executescript(previous)
    db.execute("INSERT INTO preferences VALUES('font_size',14)")
    db.executemany("INSERT INTO items(name,target) VALUES(?,?)",[('One','demo'),('Two','demo')])
    db.executescript(new)
    db.executemany("INSERT INTO appearance VALUES(?,?)",[('terminal','Monospace Bold 14'),('tree','Sans 11'),('saved','#ffb441')])
    db.executemany("INSERT INTO session_zoom VALUES(?,?,?)",[('item-1',1,130),('item-2',2,80),('local',None,110)])
    db.execute("UPDATE items SET name='Renamed' WHERE id=1")
    db.commit()
    db.close()
    with sqlite3.connect(path) as db:
        db.executescript(new)
        assert dict(db.execute('SELECT name,percent FROM session_zoom'))=={'item-1':130,'item-2':80,'local':110}
        assert dict(db.execute('SELECT * FROM appearance'))['terminal']=='Monospace Bold 14'
        assert db.execute('SELECT value FROM preferences WHERE key="font_size"').fetchone()==(14,)
        db.execute('DELETE FROM items WHERE id=1')
        assert dict(db.execute('SELECT name,percent FROM session_zoom'))=={'item-2':80,'local':110}
        assert db.execute('PRAGMA foreign_key_check').fetchall()==[]
        assert db.execute('PRAGMA integrity_check').fetchone()==('ok',)
print('Appearance and zoom database upgrade, restart, rename and deletion checks passed.')
