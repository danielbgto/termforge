"""Integration test using the embedded helper, a fresh SQLite DB and fictional profiles."""
from pathlib import Path
import tempfile, sqlite3, subprocess, sys
root=Path(__file__).resolve().parents[1]
script=(root/"src/asbru.py").read_text()
schema=(root/"src/store.rs").read_text().split('execute_batch("')[1].split('")')[0]
with tempfile.TemporaryDirectory() as t:
    folder=Path(t)
    db=folder/"connections.sqlite3"
    source=folder/"data.yml"
    source.write_bytes((root/"tests/asbru-sample.yml").read_bytes())
    conn=sqlite3.connect(db)
    conn.executescript(schema)
    def run(selection=None,ok=True):
        result=subprocess.run([sys.executable,"-I","-c",script,"preview" if selection is None else "import",db,source],
            capture_output=True,text=True,input=selection)
        assert (result.returncode==0)==ok,(result.stdout,result.stderr)
        assert "not-a-real-secret" not in result.stdout+result.stderr
        assert "forbidden-example" not in result.stdout+result.stderr
        return result.stdout.strip()
    def preview():
        lines=run().splitlines()
        return lines[0].split()[1], [l.split("\t") for l in lines[1:]]
    token,rows=preview()
    assert [r[0] for r in rows].count("fix")==2
    assert [r[0] for r in rows].count("review")==1
    assert not list(folder.glob("before-*"))
    assert conn.execute("select count(*) from items").fetchone()==(0,)
    web=next(r[1] for r in rows if r[3]=="Web demo")
    result=run(token+" "+web)
    assert "1 SSH, 0 RDP and 2 folders" in result,result
    assert conn.execute("select parent,name,target,port,favorite from items order by id").fetchall()==[
        (None,"Labs",None,None,0),(1,"Budapest",None,None,0),(2,"Web demo","demo@web.example.invalid",2222,1)]
    assert conn.execute("select description from asbru_info").fetchone()==("Example only",)
    backup=next(folder.glob("before-*"))
    assert backup.stat().st_mode & 0o777==0o600
    with sqlite3.connect(backup) as copy:
        assert copy.execute("select count(*) from items").fetchone()==(0,)
    run(token+" "+web,False)
    token,rows=preview()
    assert any(r[0]=="skip" and "Web demo" in r[3] for r in rows)
    tools=next(r[1] for r in rows if r[3]=="Tools")
    request=token+" "+tools
    conn.execute("create trigger fail before insert on asbru_info begin select raise(abort,'test'); end")
    conn.commit()
    run(request,False)
    assert conn.execute("select count(*) from items").fetchone()==(3,)
    conn.execute("drop trigger fail")
    conn.commit()
    run(request)
    assert any(sqlite3.connect(p).execute("select count(*) from items").fetchone()==(3,)
               for p in folder.glob("before-*"))
    assert conn.execute("select target from items where name='Tools'").fetchone()==("operator@2001:db8::23",)
    assert conn.execute("select key_path from asbru_info where item=4").fetchone()==("~/.ssh/demo",)
    assert b"not-a-real-secret" not in db.read_bytes()
    token,rows=preview()
    source.write_text(source.read_text()+"\n# changed after preview\n")
    run(token+" 0",False)
    source.write_text("environments: {x: {name: Loop, parent: x, _is_group: 1}}")
    assert "circular" in run()
    source.write_text("""environments:
  rdp: {method: RDP (xfreerdp), name: Desktop, ip: pc.example.invalid, user: test, domain: LAB}
  ssh: {method: SSH, name: Jumped, ip: internal, jump host: gw, jump user: me, jump port: 2222}
  r2: {method: RDP (rdesktop), name: Lab, ip: 192.0.2.1, port: 3391}
  broken: {method: SSH, name: Blocked, ip: app, jump host: '-bad'}
  r3: {method: RDP, name: Tunnel, ip: desktop, jump host: jump}
""")
    token,rows=preview()
    assert len([r for r in rows if r[0]=="fix"])==1,rows
    assert any("via me@gw:2222" in r[4] for r in rows)
    selection=" ".join(r[1] for r in rows if r[0]=="host")
    assert "1 SSH, 3 RDP" in run(token+" "+selection)
    routes=conn.execute("select name,port,rdp_login,jump from items join routes on routes.item=items.id order by name").fetchall()
    assert ("Desktop",3389,"LAB\\test","") in routes
    assert ("Lab",3391,"","") in routes
    assert ("Jumped",None,None,"me@gw:2222") in routes
    source.write_text("""environments:
  a: {name: demo, method: SSH, ip: '<NAME>.example.invalid:2201'}
  b: {name: desk, method: wlfreerdp, ip: 'rdp://pc.invalid:3392'}
  c: {name: test, method: SSH, ip: 'ssh://user@[2001:db8::1]:2200'}
  d: {name: runtime, method: SSH, ip: '<CMD:ignored>'}
  e: {name: conflict, method: SSH, ip: 'host:123', port: 456}
""")
    token,rows=preview()
    assert len([r for r in rows if r[0]=="host"])==3,rows
    assert any("demo.example.invalid · 2201" in r[4] for r in rows)
    assert any("RDP · pc.invalid · 3392" in r[4] for r in rows)
    assert any("user@2001:db8::1 · 2200" in r[4] for r in rows)
    assert any("Conflicting" in r[4] for r in rows)
    assert any("Dynamic" in r[4] for r in rows)
    source.write_bytes((root/"tests/routes.yml").read_bytes())
    token,rows=preview()
    byname={r[3]:r for r in rows}
    assert "via ops@gw.invalid:2222" in byname["Inherited SSH"][4]
    assert "via bob@bastion:22" in byname["Explicit RDP"][4]
    assert "via" not in byname["Direct"][4]
    for name in ("Script","Dynamic","Proxy","Sequential","Bad jump","Custom","Missing"):
        assert byname[name][0]=="fix",byname[name]
    for name in ("Windows","Older","Wayland","CLI","Flags"):
        assert byname[name][0]=="extracted",byname[name]
    missing=byname["Missing"][1]
    command=token+" "+" ".join(r[1] for r in rows if r[0] in ("host","extracted"))+" "+missing
    run(command,False)
    run(command+f"\n{missing}\tSSH\t-bad\t22\tme\tgw",False)
    assert not conn.execute("select 1 from items where name='Inherited SSH'").fetchall()
    run(command+f"\n{missing}\tRDP\tfix.invalid\t\t\t")
    routes=conn.execute("select name,target,port,rdp_login,jump from items join routes on routes.item=items.id").fetchall()
    assert ("Missing","fix.invalid",3389,"","") in routes
    assert ("Windows","pc.invalid",3399,"LAB\\alice","") in routes
    assert ("Wayland","desk.invalid",3389,"LAB\\alice","") in routes
    assert ("Older","old.invalid",3398,"alice","") in routes
    assert ("Flags","admin@app.invalid",None,None,"") in routes
    assert ("CLI","bob@web",2222,None,"ops@gw:2200") in routes
    assert ("Explicit RDP","desk",3389,"","bob@bastion:22") in routes
    assert all(v not in db.read_bytes() for v in (b"not-a-real-secret",b"forbidden-example",b"/cert:ignore"))
    source.write_text("invalid: [")
    run(None,False)
    conn.close()
print("Ásbrú sample import checks passed.")
