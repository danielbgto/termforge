"""Reopen a disposable database using the actual folder state SQL."""
from pathlib import Path
import tempfile, sqlite3, re
source=(Path(__file__).resolve().parents[1]/'src/store.rs').read_text()
schema=source.split('execute_batch("')[1].split('")')[0]
old=re.sub(r'        CREATE TABLE IF NOT EXISTS folded_folders[^;]*;\n','',schema)
def sql(prefix):
    return next(s for s in source.split('"') if s.startswith(prefix))
with tempfile.TemporaryDirectory() as work:
    filename=Path(work)/'test.sqlite3'
    db=sqlite3.connect(filename)
    db.executescript(old)
    db.executescript("""INSERT INTO items(id,parent,name,target) VALUES
        (1,NULL,'A',NULL),(2,1,'Child',NULL),(3,2,'SSH','demo'),(4,NULL,'B',NULL);""")
    db.executescript(schema)
    def restart():
        global db
        db.commit()
        db.close()
        db=sqlite3.connect(filename)
        db.executescript(schema)
        return {r[0] for r in db.execute(sql('SELECT item FROM folded_folders'))}
    assert restart()==set()
    for i in [2,1,3]:
        db.execute(sql('INSERT INTO folded_folders'),(i,))
    db.execute("UPDATE items SET name='Renamed' WHERE id=2")
    assert restart()=={1,2}
    db.execute(sql('DELETE FROM folded_folders WHERE'),(1,))
    assert restart()=={2}
    db.execute(sql('INSERT OR IGNORE INTO folded_folders'))
    assert restart()=={1,2,4}
    db.execute("DELETE FROM items WHERE id=4")
    assert restart()=={1,2}
    db.execute(next(s for s in source.split(chr(34)) if s=='DELETE FROM folded_folders'))
    assert restart()==set()
    db.close()
print('Folder state migration, nested reopen, rename, delete, expand and collapse passed.')
