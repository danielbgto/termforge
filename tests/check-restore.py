"""Round-trip the actual portable SQL and embedded importer with disposable files."""
import json,re,sqlite3,subprocess,sys,tempfile
from pathlib import Path
src=Path(__file__).resolve().parents[1]/'src'
schema=(src/'store.rs').read_text().split('execute_batch("')[1].split('")')[0]
sql=dict(re.findall(r'const (\w+): &str = r#"(.*?)"#;', (src/'export.rs').read_text(), re.S))
script=(src/'restore.py').read_text()
def invoke(req=None,error=False):
    r=subprocess.run([sys.executable,'-I','-c',script,str(live),str(source)],input=json.dumps(req),
                     text=True,capture_output=True,timeout=10)
    if error:
        assert r.returncode==1 and not r.stderr,(r.stdout,r.stderr)
        return r.stdout
    assert r.returncode==0,(r.stdout,r.stderr)
    return json.loads(r.stdout)
def request(s=True,g=True,replace=False):
    return dict(token=invoke()['token'],sessions=s,settings=g,replace=replace,confirmed=replace)
with tempfile.TemporaryDirectory() as tmp:
    path=Path(tmp)
    live=path/'connections.sqlite3'
    source=path/'portable database.sqlite3'
    db=sqlite3.connect(live)
    db.executescript(schema)
    db.executescript("""
        INSERT INTO items VALUES(1,NULL,'SSH',NULL,NULL,0),(2,1,'box','host',22,0),
            (3,1,'spare','other',22,1);
        INSERT INTO login_options VALUES(2,'synthetic',1);
        INSERT INTO routes VALUES(2,NULL,'gw');
        INSERT INTO preferences VALUES('right',0),('sidebar',300);
    """)
    seed=sqlite3.connect(path/'seed')
    seed.executescript(schema)
    seed.executescript("""
        INSERT INTO items VALUES(8,NULL,'SSH',NULL,NULL,0),(2,8,'box','host',22,1),
          (3,8,'desk','desktop',3389,1),(4,8,'box','host',22,0),(5,8,'sub',NULL,NULL,0),
          (6,5,'script','cmd:example',NULL,0);
        INSERT INTO clusters VALUES(17,'Ops');
        INSERT INTO cluster_members VALUES(17,2),(17,4);
        INSERT INTO profiles VALUES(3,'{"startup":true,"hop_keys":{"gw":"synthetic"},"interval":4,"rdp_options":{"percent":99,"drives":[["Test","/example"]]}}');
        INSERT INTO login_options VALUES(3,'synthetic',1);
        INSERT INTO routes VALUES(2,NULL,'gw'),(3,'windows','gw,gw2'),(4,NULL,'alternate');
        INSERT INTO session_zoom VALUES('item-3',3,150),('local',NULL,120);
        INSERT INTO preferences VALUES('right',1);
        INSERT INTO appearance VALUES('tree','Sans 12');
        INSERT INTO shortcuts VALUES('new','F4');
    """)
    seed.close()
    out=sqlite3.connect(source)
    out.executescript(schema)
    out.execute('ATTACH DATABASE ? AS src',(str(path/'seed'),))
    out.execute('BEGIN')
    out.execute('PRAGMA defer_foreign_keys=ON')
    out.execute(sql['ITEMS'],(1,))
    for group in ('SESSIONS','SETTINGS'):
        for stmt in sql[group].split(';'):
            if stmt.strip():out.execute(stmt)
    out.commit()
    out.close()
    orig=source.read_bytes()
    report=invoke()
    assert sum(dup for line,dup in report['lines'])==2 and len(report['checks'])==4
    assert not list(path.glob('before-*'))
    done=invoke(request(True,False))
    assert done['added']==3 and done['skipped']==1
    backup=Path(done['backup'])
    assert backup.stat().st_mode & 0o077==0
    check=sqlite3.connect(backup)
    assert check.execute('SELECT count(*) FROM items').fetchone()==(3,)
    check.close()
    def one(sql):return db.execute(sql).fetchone()[0]
    assert one("SELECT value FROM preferences WHERE key='right'")==0
    assert one("SELECT key_id FROM login_options WHERE item=2")=='synthetic'
    assert one("SELECT count(*) FROM items")==7
    assert one("SELECT count(*) FROM clusters WHERE name='Ops'")==1
    assert one("SELECT count(*) FROM cluster_members JOIN items ON item=id WHERE name='box'")==2
    assert one("SELECT count(*) FROM cluster_members WHERE item=2")==1
    assert one("SELECT percent FROM session_zoom JOIN items ON item=id WHERE items.name='desk'")==150
    assert invoke(request(True,False))['added']==0
    assert invoke(request(False,True))['added']==0
    assert one("SELECT value FROM preferences WHERE key='right'")==1
    assert one("SELECT value FROM preferences WHERE key='sidebar'")==300
    assert one("SELECT accelerator FROM shortcuts")=='F4'
    assert one("SELECT count(*) FROM items")==7
    req=request(True,True,True)
    req['confirmed']=False
    assert 'Confirm' in invoke(req,True)
    req['confirmed']=True
    db.execute("UPDATE items SET name='changed' WHERE id=2")
    db.commit()
    assert 'changed' in invoke(req,True)
    assert invoke(request(True,True,True))['added']==4
    assert one('SELECT count(*) FROM items')==6
    assert one("SELECT count(*) FROM login_options WHERE key_id<>''")==0
    assert json.loads(one("SELECT settings FROM profiles JOIN items ON item=id WHERE name='desk'"))=={'interval':4,'startup':False,'rdp_options':{'percent':99,'drives':[['Test','/example']],'review':True}}
    assert not db.execute('PRAGMA foreign_key_check').fetchall()
    assert source.read_bytes()==orig
    db.execute('UPDATE items SET parent=NULL')
    db.execute('DELETE FROM items')
    db.commit()
    assert invoke(request())['added']==4
    assert one('SELECT count(*) FROM items')==6
    db.executescript("CREATE TRIGGER test_fail BEFORE INSERT ON items BEGIN SELECT RAISE(ABORT,'test'); END;")
    invoke(request(True,True,True),True)
    assert one('SELECT count(*) FROM items')==6
    invalid=sqlite3.connect(source)
    invalid.execute('UPDATE items SET parent=8 WHERE id=8')
    invalid.commit()
    invalid.close()
    invoke(None,True)
    source.write_bytes(b'broken')
    invoke(None,True)
    source=live
    invoke(None,True)
    db.close()
print('Portable restore checks passed including merge, replace, fresh install, backup, rollback and stale preview.')

# Two saved copies of one connection that already exists, both in a new cluster.
with tempfile.TemporaryDirectory() as tmp:
    path=Path(tmp)
    live=path/'connections.sqlite3'
    source=path/'portable database.sqlite3'
    db=sqlite3.connect(live)
    db.executescript(schema)
    db.executescript("""INSERT INTO items VALUES(1,NULL,'SSH',NULL,NULL,0),(2,1,'box','host',22,0),(3,1,'keep','other',22,0);
        INSERT INTO routes VALUES(2,NULL,'gw'),(3,NULL,'');""")
    db.commit()
    seed=sqlite3.connect(path/'seed')
    seed.executescript(schema)
    seed.executescript("""INSERT INTO items VALUES(8,NULL,'SSH',NULL,NULL,0),(4,8,'box','host',22,0),(5,8,'box','host',22,1);
        INSERT INTO routes VALUES(4,NULL,'gw'),(5,NULL,'gw');
        INSERT INTO clusters VALUES(17,'Twins');
        INSERT INTO cluster_members VALUES(17,4),(17,5);""")
    seed.close()
    out=sqlite3.connect(source)
    out.executescript(schema)
    out.execute('ATTACH DATABASE ? AS src',(str(path/'seed'),))
    out.execute('BEGIN')
    out.execute('PRAGMA defer_foreign_keys=ON')
    out.execute(sql['ITEMS'],(1,))
    for stmt in sql['SESSIONS'].split(';'):
        if stmt.strip():out.execute(stmt)
    out.commit()
    out.close()
    result=invoke(request(g=False))
    assert result['added']==0 and result['skipped']==2, result
    assert db.execute("SELECT c.name,m.item FROM clusters c JOIN cluster_members m ON m.cluster=c.id").fetchall()==[('Twins',2)]
    assert db.execute("SELECT id,name FROM items ORDER BY id").fetchall()==[(1,'SSH'),(2,'box'),(3,'keep')]
print("Merge of repeated connections into one cluster member passed.")

# Two connections that differ only in their profile. A merge must link the cluster
# to the right one, or to none if that is not clear. It must never guess.
def merged(saved,backup,members):
    global live,source,db
    with tempfile.TemporaryDirectory() as tmp:
        path=Path(tmp)
        live=path/'connections.sqlite3'
        source=path/'backup.sqlite3'
        db=sqlite3.connect(live)
        db.executescript(schema)
        def fill(con,profiles,first):
            con.execute("INSERT INTO items VALUES(1,NULL,'SSH',NULL,NULL,0)")
            for i,p in enumerate(profiles,first):
                con.execute("INSERT INTO items VALUES(?,1,'box','host',22,0)",(i,))
                con.execute("INSERT INTO routes VALUES(?,NULL,'gw')",(i,))
                con.execute("INSERT INTO profiles VALUES(?,?)",(i,json.dumps(p)))
        fill(db,saved,10)
        db.commit()
        seed=sqlite3.connect(path/'seed')
        seed.executescript(schema)
        fill(seed,backup,20)
        seed.execute("INSERT INTO clusters VALUES(5,'Team')")
        seed.executemany("INSERT INTO cluster_members VALUES(5,?)",[(20+m,) for m in members])
        seed.commit()
        seed.close()
        out=sqlite3.connect(source)
        out.executescript(schema)
        out.execute('ATTACH DATABASE ? AS src',(str(path/'seed'),))
        out.execute('BEGIN')
        out.execute('PRAGMA defer_foreign_keys=ON')
        out.execute(sql['ITEMS'],(1,))
        for stmt in sql['SESSIONS'].split(';'):
            if stmt.strip():out.execute(stmt)
        out.commit()
        out.close()
        result=invoke(request(g=False))
        assert result['added']==0 and result['skipped']==len(backup),result
        got=[json.loads(p)['title'] for p, in db.execute("SELECT settings FROM cluster_members m JOIN profiles p ON p.item=m.item ORDER BY m.item")]
        db.close()
        return got,result['unclear']
day,night,edited=dict(title='Day'),dict(title='Night',tunnel_only=True),dict(title='Edited')
for order in ([day,night],[night,day]):
    assert merged(order,[day,night],[0])==(['Day'],0)
    assert merged(order,[day,night],[1])==(['Night'],0)
    assert merged(order,[night,day],[1])==(['Day'],0)
# Fields that a backup leaves out, or that are off, make no difference.
assert merged([dict(day,startup=True,compression=False),night],[day,night],[0])==(['Day'],0)
# One connection on each side is the same one, also after an edit.
assert merged([edited],[day],[0])==(['Edited'],0)
assert merged([edited,night],[day,night],[0,1])==(['Night'],1)
assert merged([night],[day,night],[0,1])==(['Night'],1)
print("Merge links clusters to the right one of several similar connections.")
