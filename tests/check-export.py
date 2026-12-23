"""Exercise the actual export SQL with synthetic records only."""
import json,re,sqlite3,tempfile
from pathlib import Path
src=Path(__file__).resolve().parents[1]/'src'
schema=(src/'store.rs').read_text().split('execute_batch("')[1].split('")')[0]
sql=dict(re.findall(r'const (\w+): &str = r#"(.*?)"#;', (src/'export.rs').read_text(), re.S))
with tempfile.TemporaryDirectory() as tmp:
    path=Path(tmp)/'source.db'
    original=sqlite3.connect(path)
    original.executescript(schema)
    original.executescript("""
        INSERT INTO items VALUES(7,NULL,'group',NULL,NULL,0),(1,7,'ssh','box',22,1),
          (2,7,'rdp','desk',3389,0),(3,7,'generic','cmd:example',NULL,0),
          (4,7,'disabled','asbru:obsolete',NULL,0),(5,7,'local','local-shell:',NULL,0);
        INSERT INTO profiles VALUES(1,'{"interval":5,"hop_keys":{"gw":"fake-hop-token"}}');
        INSERT INTO login_options VALUES(1,'fake-wallet-token',1);
        INSERT INTO routes VALUES(1,NULL,'gw,gw2'),(2,'user','gw');
        INSERT INTO session_zoom VALUES('item-1',1,130),('local',NULL,120),('quick-fake',NULL,150);
        INSERT INTO appearance VALUES('tree','Sans 12');
        INSERT INTO shortcuts VALUES('new','F4');
        INSERT INTO preferences VALUES('right',1);
        CREATE TABLE extra(data TEXT);
        INSERT INTO extra VALUES('unrelated-data');
    """)
    original.close()
    before=path.read_bytes()
    for sessions,settings,commands in [(1,0,0),(0,1,0),(1,1,0),(1,1,1)]:
        out=Path(tmp)/f'{sessions}{settings}{commands}.db'
        db=sqlite3.connect(out)
        db.executescript(schema)
        db.execute('ATTACH DATABASE ? AS src',(str(path),))
        db.execute('BEGIN')
        db.execute('PRAGMA defer_foreign_keys=ON')
        if sessions:
            db.execute(sql['ITEMS'],(commands,))
        for enabled,group in [(sessions,'SESSIONS'),(settings,'SETTINGS')]:
            if enabled:
                for stmt in sql[group].split(';'):
                    if stmt.strip(): db.execute(stmt)
        db.commit()
        db.close()
        db=sqlite3.connect(out)
        def rows(table): return db.execute('SELECT * FROM '+table).fetchall()
        assert not db.execute('PRAGMA foreign_key_check').fetchall()
        assert len(rows('items'))==(4+commands if sessions else 0)
        if sessions:
            assert rows('login_options')==[(1,'',1)]
            assert json.loads(rows('profiles')[0][1])=={'interval':5}
            assert rows('routes')==[(1,None,'gw,gw2'),(2,'user','gw')]
            assert (1,7,'ssh','box',22,1) in rows('items')
        for table in ('shortcuts','appearance','preferences'):
            assert len(rows(table))==settings
        assert set(rows('session_zoom'))==set([('item-1',1,130)]*sessions+[('local',None,120)]*settings)
        db.close()
        data=out.read_bytes()
        assert all(word not in data for word in (b'fake-',b'unrelated-data',b'asbru:obsolete'))
        assert (b'cmd:example' in data)==bool(commands)
        assert before==path.read_bytes()
print('Export scopes, folders, routes, settings, zoom, exclusions and unchanged source passed.')
