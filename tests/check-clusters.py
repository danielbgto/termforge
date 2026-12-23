"""Check the real schema with disposable SSH profile records and no network."""
from pathlib import Path
import tempfile,sqlite3
root=Path(__file__).resolve().parents[1]
schema=(root/'src/store.rs').read_text().split('execute_batch("')[1].split('")')[0]
with tempfile.TemporaryDirectory() as work:
    filename=Path(work)/'db'
    db=sqlite3.connect(filename)
    db.executescript(schema)
    db.executescript("""
        INSERT INTO items(id,name,target) VALUES (10,'Test','alpha'),(12,'Test','beta');
        INSERT INTO clusters VALUES (1,'Team'),(2,'On call');
        INSERT INTO cluster_members VALUES (1,10),(1,12),(2,10);
        UPDATE clusters SET name='Support' WHERE id=2;
    """)
    db.close()
    db=sqlite3.connect(filename)
    db.executescript(schema)
    assert db.execute('SELECT name FROM clusters ORDER BY id').fetchall()==[('Team',),('Support',)]
    for sql in ["INSERT INTO clusters(name) VALUES ('team')","INSERT INTO cluster_members VALUES (1,10)",
                "INSERT INTO cluster_members VALUES (1,99)","INSERT INTO clusters(name) VALUES (' ')"]:
        try: db.execute(sql)
        except sqlite3.IntegrityError: db.rollback()
        else: raise AssertionError(sql)
    db.execute('DELETE FROM clusters WHERE id=1')
    assert db.execute('SELECT count(*) FROM items').fetchone()==(2,)
    assert db.execute('SELECT * FROM cluster_members').fetchall()==[(2,10)]
    db.execute('DELETE FROM items WHERE id=10')
    assert not db.execute('SELECT * FROM cluster_members').fetchall()
    assert not db.execute('PRAGMA foreign_key_check').fetchall()
    db.close()
print('Cluster persistence, rename, shared members, uniqueness and deletion passed.')
