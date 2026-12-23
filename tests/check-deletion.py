"""Use the production schema and SQL against an in-memory SQLite fixture."""
from pathlib import Path
import sqlite3,re
root=Path(__file__).resolve().parents[1]
schema=(root/'src/store.rs').read_text().split('execute_batch("')[1].split('")')[0]
source=(root/'src/removal.rs').read_text()
sql=dict(re.findall(r'const (LIST|DELETE):&str="([^"]+)";',source))
db=sqlite3.connect(':memory:')
db.executescript(schema)
db.executescript("""
INSERT INTO items(id,parent,name,target) VALUES (1,NULL,'RDP',NULL),
(2,1,'Child',NULL),(3,2,'A','a'),(4,1,'B','b'),(5,NULL,'Keep','c');
INSERT INTO login_options VALUES(3,'unique',0),(4,'shared',0),(5,'shared',0);
INSERT INTO profiles VALUES(3,'{}'),(5,'{}');
INSERT INTO routes VALUES(4,'user','');
INSERT INTO asbru_info VALUES(3,'info','');
INSERT INTO session_zoom VALUES('item-4',4,120),('local',NULL,110);
CREATE TRIGGER blocked BEFORE DELETE ON items WHEN OLD.id=1 BEGIN SELECT RAISE(ABORT,'test rollback'); END;
""")
rows=db.execute(sql['LIST']).fetchall()
assert [r[4] for r in rows]==['','','unique','shared','shared']
def delete():
    with db:
        for i in [3,2,4,1]:
            assert db.execute(sql['DELETE'],(i,)).rowcount==1
try: delete()
except sqlite3.IntegrityError as e: assert 'test rollback' in str(e)
else: raise AssertionError('missing rollback')
assert db.execute(sql['LIST']).fetchall()==rows
assert db.execute('SELECT COUNT(*) FROM session_zoom').fetchone()==(2,)
db.execute('DROP TRIGGER blocked')
delete()
assert db.execute(sql['LIST']).fetchall()==[rows[-1]]
for table,n in [('profiles',1),('routes',0),('login_options',1),('asbru_info',0),('session_zoom',1)]:
    assert db.execute('SELECT COUNT(*) FROM '+table).fetchone()==(n,)
assert db.execute('PRAGMA foreign_key_check').fetchall()==[]
print('Folder deletion SQL, cascade, rollback and unrelated profile checks passed.')
