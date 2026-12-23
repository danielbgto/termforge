"""Portable web profiles from normalized MobaXterm rows through export and restore."""
import json,re,sqlite3,subprocess,sys,tempfile
from pathlib import Path
src=Path(__file__).resolve().parents[1]/'src'
schema=(src/'store.rs').read_text().split('execute_batch("')[1].split('")')[0]
sql=dict(re.findall(r'const (\w+): &str = r#"(.*?)"#;', (src/'export.rs').read_text(), re.S))
rows={"g":{"_is_group":"1","name":"Sites","parent":""}}
addresses=['https://lab.invalid:8443/path%20here?q=1#view','http://intranet.invalid/','https://dashboard.invalid/']
for n,address in enumerate(addresses+[addresses[0],'https://me:discard-me@lab.invalid/','file:///tmp/other','javascript:alert(1)']):
    rows[str(n)]={"name":f"Site {n}","parent":"g","method":"WEB","url":address}
rows['proxy']={"name":"Proxy","parent":"g","method":"WEB","moba issue":"Browser proxy settings require manual review"}
with tempfile.TemporaryDirectory() as work:
    path=Path(work)
    db=path/'test.sqlite3'
    source=path/'export.sqlite3'
    fresh=path/'restore.sqlite3'
    for dest in [db,source,fresh]:
        con=sqlite3.connect(dest)
        con.executescript(schema)
        con.close()
    def invoke(script,args,data):
        r=subprocess.run([sys.executable,'-I',src/script,*args],text=True,input=data,capture_output=True)
        assert r.returncode==0,(r.stdout,r.stderr)
        return r.stdout
    def moba(selection=''):
        return invoke('asbru.py',['import' if selection else 'preview',db,'example.mxtsessions','moba'],json.dumps(rows)+'\n'+selection)
    preview=moba()
    assert 'discard-me' not in preview and 'file:///' not in preview
    header,*lines=preview.splitlines()
    assert sum(line.startswith('fix') for line in lines)==4
    assert sum(line.startswith('review') for line in lines)==1
    assert 'Web · '+addresses[0] in preview
    ids=[line.split('\t')[1] for line in lines if line.startswith('host')]
    assert len(ids)==3
    repair=next(line.split('\t')[1] for line in lines if 'Browser proxy' in line)
    answer=moba(' '.join([header.split()[1],*ids,repair])+'\n'+repair+'\tWEB\thttps://direct.invalid/\t\t\t')
    assert '4 websites' in answer
    assert 'Existing name in TermForge' in moba()
    con=sqlite3.connect(db)
    saved=sorted('web:'+url for url in addresses+['https://direct.invalid/'])
    assert sorted(x[0] for x in con.execute('SELECT target FROM items WHERE target IS NOT NULL'))==saved
    assert con.execute('SELECT count(*) FROM profiles').fetchone()==(0,)
    con.execute("INSERT INTO profiles VALUES(2,?)",(json.dumps({'web_private':True}),))
    con.execute("INSERT INTO session_zoom VALUES('item-2',2,130)")
    con.commit()
    con.close()
    out=sqlite3.connect(source)
    out.execute('ATTACH DATABASE ? AS src',(str(db),))
    out.execute('BEGIN')
    out.execute('PRAGMA defer_foreign_keys=ON')
    out.execute(sql['ITEMS'],(0,))
    for stmt in sql['SESSIONS'].split(';'):
        if stmt.strip():out.execute(stmt)
    out.commit()
    out.close()
    def restore(req):
        return json.loads(invoke('restore.py',[fresh,source],json.dumps(req)))
    plan=restore(None)
    assert sum(line.startswith('Web ') for line,_ in plan['lines'])==4
    assert restore(dict(sessions=True,token=plan['token']))['added']==4
    c=sqlite3.connect(fresh)
    assert sorted(x[0] for x in c.execute('SELECT target FROM items WHERE target IS NOT NULL'))==saved
    assert c.execute('SELECT percent FROM session_zoom').fetchone()==(130,)
    assert any(json.loads(x[0]).get('web_private') for x in c.execute('SELECT settings FROM profiles'))
    c.close()
print('Web preview, duplicate review, exclusions, corrections, export, restore and zoom passed.')
