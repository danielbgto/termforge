"""Only synthetic accounts. Import into disposable SQLite. Never start a client."""
import json,sqlite3,subprocess,sys,tempfile
from pathlib import Path
src=Path(__file__).resolve().parents[1]/'src'
schema=(src/'store.rs').read_text().split('execute_batch("')[1].split('")')[0]
rows={
"s0":{"name":"SSH","method":"SSH","ip":"lab","jump ip":"a__PIPE__b","jump port":"22__PIPE__22","jump user":"__PIPE__bob","remote command":"cd /tmp"},
"s1":{"name":"RDP","method":"RDP","ip":"desk","user":"[Finance]"},
"s2":{"name":"RDP blank","method":"RDP","ip":"other"},
"s3":{"name":"Share","method":"SMB","url":"smb://files/Team%20A"},
"s4":{"name":"Explicit","method":"SSH","ip":"box","user":"ann","remote command":"echo EXCLUDED"},
"s5":{"name":"Unresolved","method":"RDP","ip":"desk2","user":r"[EXAMPLE\name]"},
"s6":{"name":"Browser","method":"WEB","url":"https://lab.invalid/?key=value"},
"__tf_options":{"ssh":"demo","jump":r"EXAMPLE\relay","rdp":"default","labels":{"[Finance]":r"TEST\Student"},"commands":["s0"]}}
with tempfile.TemporaryDirectory() as work:
    db=Path(work)/'db'
    c=sqlite3.connect(db)
    c.executescript(schema)
    def run(selection="",ok=True):
        result=subprocess.run([sys.executable,"-I",src/"asbru.py","import" if selection else "preview",db,"bookmarks.mxtsessions","moba"],
            capture_output=True,text=True,input=json.dumps(rows)+"\n"+selection)
        assert (result.returncode==0)==ok,(result.stdout,result.stderr)
        return result.stdout
    header,*preview=run().splitlines()
    assert len(preview)==7 and all(x.startswith('host') for x in preview),preview
    assert not any('EXCLUDED' in x or 'cd /tmp' in x for x in preview)
    selection=" ".join([header.split()[1]]+[row.split("\t")[1] for row in preview])
    rows['__tf_options']['commands']=[]
    run(selection,False)
    rows['__tf_options']['commands']=['s0']
    summary=run(selection)
    assert '7 of 7' in summary and '1 startup commands saved' in summary and '1 SMB' in summary,summary
    stored={name:(target,user,jump) for name,target,user,jump in c.execute("SELECT name,target,rdp_login,jump FROM items JOIN routes ON id=item")}
    assert stored["SSH"]==("demo@lab",None,r"EXAMPLE\relay@a:22,bob@b:22")
    assert stored["Explicit"][0]=="ann@box"
    assert stored["RDP"][1]==r"TEST\Student"
    assert stored["RDP blank"][1]=="default" and stored["Unresolved"][1]==""
    assert stored['Share'][0]=='smb://files/Team%20A'
    assert stored["Browser"][0].endswith('key=value')
    assert [json.loads(v) for v, in c.execute("select settings from profiles")]==[dict(ssh_start="cd /tmp")]
    assert run().count("Existing name in TermForge")==7
    rows['__tf_options']['jump']='bad,login'
    run(ok=False)
print("Defaults, label mapping, optional startup commands, SMB, URL and import totals passed.")

# Logins with a domain work like in the rest of the app: account@domain.
rows={
"s0":{"name":"Mail","method":"SSH","ip":"lab","user":"ann@example.org","jump ip":"a__PIPE__b","jump port":"22__PIPE__22","jump user":"bob@example.org__PIPE__"},
"s1":{"name":"Desk","method":"RDP","ip":"desk","user":"ann@example.org","jump ip":"gw","jump user":"bob@example.org"},
"s2":{"name":"Default","method":"SSH","ip":"box"},
"s3":{"name":"Inline","method":"SSH","ip":"ann@example.org@inline:2222"},
"s4":{"name":"Wrong","method":"SSH","ip":"box2","user":"a@b@c"},
"__tf_options":{"ssh":"me@example.org","jump":"relay@example.org","rdp":"","labels":{},"commands":[]}}
with tempfile.TemporaryDirectory() as work:
    db=Path(work)/'db'
    c=sqlite3.connect(db)
    c.executescript(schema)
    header,*preview=run().splitlines()
    kinds={x.split("\t")[3]:x.split("\t")[0] for x in preview}
    assert kinds=={"Mail":"host","Desk":"host","Default":"host","Inline":"host","Wrong":"fix"},preview
    run(" ".join([header.split()[1]]+[x.split("\t")[1] for x in preview if x.startswith("host")]))
    stored={name:row for name,*row in c.execute("SELECT name,target,port,rdp_login,jump FROM items JOIN routes ON id=item")}
    assert stored["Mail"][0]=="ann@example.org@lab" and stored["Mail"][3]=="bob@example.org@a:22,relay@example.org@b:22",stored
    assert stored["Desk"][2:]==["ann@example.org","bob@example.org@gw:22"] or stored["Desk"][3].startswith("bob@example.org@gw"),stored
    assert stored["Default"][0]=="me@example.org@box" and stored["Inline"][:2]==["ann@example.org@inline",2222],stored
print("Logins of the form account@domain passed.")
