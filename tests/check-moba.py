"""Verify the boundary between the Rust bookmark reader and SQLite importer."""
import json,sqlite3,subprocess,sys,tempfile
from pathlib import Path
root=Path(__file__).resolve().parents[1]
schema=(root/"src/store.rs").read_text().split('execute_batch("')[1].split('")')[0]
rows={
 "g0":{"_is_group":"1","name":"Lab","parent":""},
 "g1":{"_is_group":"1","name":"Linux","parent":"g0"},
 "s0":{"name":"Server","parent":"g1","method":"SSH","ip":"server.invalid","port":"22","user":"demo","use proxy":"3","jump ip":"relay.invalid","jump user":"ops","jump port":"2222"},
 "s1":{"name":"Desktop","parent":"g0","method":"RDP","ip":"pc.invalid","port":"3389","user":"LAB\\demo"},
 "s2":{"name":"Review","parent":"g0","method":"SSH","moba issue":"Gateway or proxy needs manual setup"},
}
with tempfile.TemporaryDirectory() as work:
    db=Path(work)/'db'
    c=sqlite3.connect(db)
    c.executescript(schema)
    def run(selection="",ok=True):
        result=subprocess.run([sys.executable,"-I",root/"src/asbru.py","import" if selection else "preview",db,"bookmarks.mxtsessions","moba"],
            capture_output=True,text=True,input=json.dumps(rows)+"\n"+selection)
        assert (result.returncode==0)==ok,(result.stdout,result.stderr)
        return result.stdout.splitlines()
    rows["s0"]["jump user"]=r"CORP\Alice"
    rows["s0"]["user"]=r"DEV\Dirk"
    rows["s1"].update({"use proxy":"3","jump ip":"bastion.invalid","jump user":r"CORP\Bob","jump port":"22"})
    for bad in [r"\Alice","AD\\",r"AD\A\B",r"AD\-x",r"AD\bad;name"]:
        rows["s0"]["jump user"]=bad
        assert any("Invalid jump username" in row for row in run())
    rows["s0"]["jump user"]=r"CORP\Alice"
    header,*preview=run()
    assert any(r"via CORP\Bob@bastion.invalid:22" in row for row in preview)
    assert any("via CORP\\Alice@relay.invalid:2222" in row for row in preview)
    assert any("Gateway or proxy" in row and row.startswith("fix") for row in preview)
    selection=" ".join([header.split()[1]]+[row.split("\t")[1] for row in preview if row.startswith("host")])
    rows["s0"]["port"]="23"
    run(selection,False)
    rows["s0"]["port"]="22"
    run(selection)
    assert c.execute("SELECT COUNT(*) FROM items").fetchone()==(4,)
    assert c.execute("SELECT jump FROM routes WHERE rdp_login IS NULL").fetchone()==("CORP\\Alice@relay.invalid:2222",)
    assert c.execute("SELECT rdp_login FROM routes WHERE rdp_login IS NOT NULL").fetchone()==("LAB\\demo",)
    assert c.execute("SELECT jump FROM routes WHERE rdp_login IS NOT NULL").fetchone()==(r"CORP\Bob@bastion.invalid:22",)
    assert c.execute("SELECT target FROM items WHERE name='Server'").fetchone()==(r"DEV\Dirk@server.invalid",)
    assert len(list(Path(work).glob("before-moba-*")))==1
    assert len([r for r in run() if r.startswith("skip")])==2
print("MobaXterm preview and SQLite import checks passed.")

with tempfile.TemporaryDirectory() as work:
    db=Path(work)/'db'
    c=sqlite3.connect(db)
    c.executescript(schema)
    chain={"jump ip":"a__PIPE__b","jump user":r"LAB\Ann__PIPE__bob","jump port":"22__PIPE__2200","use proxy":"3"}
    rows={
      "s":{"name":"Server","method":"SSH","ip":"server.invalid","user":"root",**chain},
      "copy":{"name":"Server alias","method":"SSH","ip":"server.invalid","user":"root",**chain},
      "d":{"name":"Windows","method":"RDP","ip":"pc.invalid","user":r"ORG\User",**chain},
      "v":{"name":"Display","method":"VNC","ip":"display.invalid","port":"5901"},
      "unsafe":{"name":"Review","method":"VNC","moba issue":"SSL tunnel required"},
      "bad":{"name":"Malformed","method":"SSH","ip":"app.invalid",**chain,"jump port":"22"},
      "missing":{"name":"Missing","method":"SSH","ip":"app.invalid",**chain,"jump ip":"a__PIPE__"},
    }
    header,*preview=run()
    assert sum(x.startswith("review") and "tick to keep" in x for x in preview)==1,preview
    assert sum(x.startswith("fix") for x in preview)==3,preview
    assert sum(r"LAB\Ann@a:22,bob@b:2200" in x for x in preview)==3
    assert any("VNC · display.invalid · 5901" in x for x in preview)
    run(" ".join([header.split()[1]]+[row.split("\t")[1] for row in preview if row.startswith(("host","review"))]))
    assert c.execute("SELECT COUNT(*) FROM routes WHERE jump=?",(r"LAB\Ann@a:22,bob@b:2200",)).fetchone()==(3,)
    assert c.execute("SELECT target,port FROM items WHERE name='Display'").fetchone()==("vnc:display.invalid",5901)
    assert c.execute("SELECT COUNT(*) FROM items").fetchone()==(4,)
print("Multiple gateways, repeated destinations and VNC checks passed.")

import runpy
parse_vnc=runpy.run_path(str(root/'src/asbru.py'))['vnc']
for host,port,expected in [
    ('lab:1','5900',('vnc:lab',5901)),('lab:0','',('vnc:lab',5900)),
    ('192.0.2.3:1','5901',('vnc:192.0.2.3',5901)),
    ('lab:5912','5900',('vnc:lab',5912)),('lab','6001',('vnc:lab',6001)),
    ('2001:db8::1','5900',('vnc:2001:db8::1',5900)),
    ('[2001:db8::1]:2','5900',('vnc:2001:db8::1',5902))]:
    assert parse_vnc(host,port)==expected
for bad,port in [('lab:1','5910'),('lab:65536',''),('lab:',''),(':1',''),('lab:-1',''),('user@lab:1','')]:
    try: parse_vnc(bad,port)
    except ValueError: continue
    raise AssertionError(bad)
with tempfile.TemporaryDirectory() as work:
    db=Path(work)/'db'
    c=sqlite3.connect(db)
    c.executescript(schema)
    rows={str(i):dict(name=f"VNC {i}",method="VNC",ip=host,port="5900")
          for i,host in enumerate(["lab-a:1","lab-b.test:1","192.0.2.3:1"])}
    header,*preview=run()
    assert len(preview)==3 and all(x.startswith("host") and " · 5901 · direct" in x for x in preview)
    run(" ".join([header.split()[1]]+[row.split("\t")[1] for row in preview]))
    assert c.execute("SELECT COUNT(*) FROM items WHERE port=5901 AND target NOT LIKE '%:1'").fetchone()==(3,)
print("VNC display, IPv6, port conflict and SQLite preview checks passed.")
