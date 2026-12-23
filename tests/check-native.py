"""No external apps or connections used."""
import tempfile,sqlite3,sys,subprocess,runpy
from pathlib import Path
root=Path(__file__).resolve().parents[1]
helper=root/"src/asbru.py"
schema=(root/"src/store.rs").read_text().split('execute_batch("')[1].split('")')[0]
api=runpy.run_path(str(helper))
for raw in ("sdl-freerdp /p:example","rdesktop -p example host","echo 1; echo 2","echo <CMD:example>","sshpass -p anything ssh host","echo --password=x","cmd /gp:secret","cmd /pth:example","printf '\n'"):
    try: api["generic_args"](raw)
    except ValueError: pass
    else: raise AssertionError("Unexpected command accepted")
assert api["generic_args"]('/usr/bin/sdl-freerdp /v:lab /t:"two words"')==["/usr/bin/sdl-freerdp","/v:lab","/t:two words"]
with tempfile.TemporaryDirectory() as work:
    db=Path(work)/'db'
    c=sqlite3.connect(db)
    c.executescript(schema)
    y=Path(work)/'test.yml'
    y.write_text("""environments:
  g: {name: Work, _is_group: 1}
  11111111-2222-3333-4444-000000000001: {parent: g, name: Desk, method: Generic Command, ip: 'sdl-freerdp /v:desk /d:TEAM /custom:"two  words"'}
  11111111-2222-3333-4444-000000000002: {parent: g, name: Legacy, method: Generic Command, ip: 'xfreerdp /v:desktop /p:dummy-secret'}
  11111111-2222-3333-4444-000000000003: {parent: g, name: Dynamic, method: SSH, ip: 'host ; never-run', pass: dummy-secret}
  11111111-2222-3333-4444-000000000004: {name: Direct, method: SSH, ip: server, user: me, pass: dummy-secret}
""")
    def run(mode,data=None):
        out=subprocess.run([sys.executable,"-I",helper,"preview" if data is None else "import",db,y,mode],
                           input=data,text=True,capture_output=True,check=True)
        assert not any(w in out.stdout+out.stderr for w in ("dummy-secret","never-run","/custom:"))
        return out.stdout.splitlines()
    def apply(mode):
        header,*rows=run(mode)
        ids=[r.split("\t")[1] for r in rows if not r.startswith(("skip","fix"))]
        run(mode," ".join([header.split()[1]]+ids))
    c.execute("INSERT INTO items(name) VALUES('Work')")
    c.execute("INSERT INTO items(name,parent,target) VALUES('Legacy',1,'asbru:11111111-2222-3333-4444-000000000002')")
    c.execute("INSERT INTO routes(item,jump) VALUES(2,'')")
    c.commit()
    assert any("replaces disabled shortcut" in r for r in run("native"))
    apply("native")
    items=dict(c.execute("select name,target from items"))
    assert items["Desk"]=='cmd:sdl-freerdp /v:desk /d:TEAM /custom:"two  words"'
    assert items["Legacy"]=="cmd:xfreerdp /v:desktop"
    assert c.execute("select id from items where name='Legacy'").fetchone()==(2,)
    assert items["Direct"]=="me@server" and "Dynamic" not in items
    header,*rows=run("native")
    idx=next(r.split("\t")[1] for r in rows if r.startswith("fix"))
    run("native",header.split()[1]+" "+idx+"\n"+idx+"\tCMD\tprintf hello\t\t\t")
    assert c.execute("select target from items where name='Dynamic'").fetchone()==("cmd:printf hello",)
    assert c.execute("select count(*) from items where target like 'asbru:%'").fetchone()==(0,)
    assert len([r for r in run("native") if r.startswith("skip")])==4
    c.close()
    assert b"dummy-secret" not in db.read_bytes()
    assert b"never-run" not in db.read_bytes()
    cmd=api["standalone"]({"method":"SSH","ip":"-o KexAlgorithms=+example server","user":"me","jump ip":"gw","use proxy":"3"},{})
    assert cmd=="cmd:/usr/bin/ssh -J gw -o KexAlgorithms=+example -- me@server" or cmd=="cmd:/usr/bin/ssh -o KexAlgorithms=+example -J gw -- me@server",cmd
    cmd=api["standalone"]({"method":"Generic Command","ip":"sdl-freerdp /v:lab /p:'dummy password' /d:DOMAIN /cert:ignore /custom:flag"},{})
    assert cmd=="cmd:sdl-freerdp /v:lab /d:DOMAIN /custom:flag",cmd
    print("Standalone commands, repairs and old shortcut replacement passed.")
