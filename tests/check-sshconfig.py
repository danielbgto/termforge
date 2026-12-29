"""SSH config import with the embedded helper, a fresh SQLite DB and a fictional config."""
from pathlib import Path
import tempfile, sqlite3, subprocess, sys
root=Path(__file__).resolve().parents[1]
script=(root/"src/asbru.py").read_text()
schema=(root/"src/store.rs").read_text().split('execute_batch("')[1].split('")')[0]
with tempfile.TemporaryDirectory() as t:
    folder=Path(t)
    (folder/"config.d").mkdir()
    (folder/"team").mkdir()
    db=folder/"connections.sqlite3"
    source=folder/"config"
    # OpenSSH reads relative Include paths from ~/.ssh, so -F needs full ones here.
    source.write_text(f"""# Personal hosts
Include {folder}/config.d/*.conf
Include team/config
Host *
    ServerAliveInterval 30
Host home nas
    HostName 192.0.2.10
    User me
Host = quoted "spaced name" bad/alias -option
Host *.corp !skip.corp
    User corp
Match originalhost home
    Port 2200
Host home
    Port 2201
""")
    (folder/"config.d/work.conf").write_text("""Host prod-db
    HostName db.example.org
    User ops
    ProxyJump jump.example.org
""")
    (folder/"team/config").write_text("Host build1\n    HostName build1.example.org\n    Port 2022\nHost home\n    User other\n")
    (folder/"config.d/empty.conf").write_text("# nothing here\n")
    conn=sqlite3.connect(db)
    conn.executescript(schema)
    conn.execute("INSERT INTO items(name,target) VALUES('Old NAS','nas')")
    conn.execute("INSERT INTO routes(item,rdp_login,jump) VALUES(1,NULL,'')")
    conn.commit()
    def run(selection=None,ok=True):
        result=subprocess.run([sys.executable,"-I","-c",script,"preview" if selection is None else "import",db,source,"sshconfig"],
            capture_output=True,text=True,input=selection)
        assert (result.returncode==0)==ok,(result.stdout,result.stderr)
        return result.stdout.strip()
    def preview():
        lines=run().splitlines()
        return lines[0].split()[1],[l.split("\t") for l in lines[1:]]
    token,rows=preview()
    shown={r[3]:r for r in rows}
    hosts=[r[3] for r in rows if r[0] in ("host","review")]
    assert sorted(hosts)==["build1","home","nas","prod-db","quoted"],rows
    assert [r[3] for r in rows if r[0]=="folder"]==["SSH config","team","work"],rows
    # A host goes where OpenSSH first reads it: home is in team/config, included first.
    assert (shown["prod-db"][2],shown["build1"][2],shown["home"][2],shown["nas"][2])==("2","2","2","1"),rows
    # OpenSSH resolves the values: the first match wins, Match rules apply.
    assert "ops@db.example.org:22 via jump.example.org" in shown["prod-db"][4],shown["prod-db"]
    assert "me@192.0.2.10:2200" in shown["home"][4],shown["home"]
    assert shown["nas"][0]=="review" and "repeated destination" in shown["nas"][4]
    skipped={r[3]:r[4] for r in rows if r[0]=="skip"}
    assert set(skipped)=={"spaced name","bad/alias","-option"},skipped
    assert not any("*" in r[3] for r in rows)
    picks=[r[1] for r in rows if r[0] in ("host","folder")]
    result=run(token+" "+" ".join(picks))
    assert "Imported 4 SSH aliases and 3 folders" in result,result
    got=conn.execute("SELECT p.name,i.name,i.target,i.port FROM items i LEFT JOIN items p ON p.id=i.parent WHERE i.target IS NOT NULL ORDER BY i.id").fetchall()
    assert got==[(None,"Old NAS","nas",None),("SSH config","quoted","quoted",None),("team","build1","build1",None),
                 ("team","home","home",None),("work","prod-db","prod-db",None)],got
    assert conn.execute("SELECT count(*) FROM routes WHERE rdp_login IS NULL AND jump=''").fetchone()==(5,)
    assert next(folder.glob("before-sshconfig-*")).stat().st_mode & 0o777==0o600
    # A second import offers only what is new.
    with source.open("a") as f: f.write("Host added\n    HostName 192.0.2.20\n")
    token,rows=preview()
    assert sorted(r[3] for r in rows if r[0]=="host")==["added"],rows
    assert sum(r[0]=="skip" and r[4]=="Existing name in TermForge" for r in rows)==4
    # A change after the preview needs a new one.
    with source.open("a") as f: f.write("Host later\n")
    run(token+" "+next(r[1] for r in rows if r[3]=="added"),False)
    # OpenSSH refuses a file with a mistake. The preview says where it is.
    source.write_text("Host broken\n    HostName 192.0.2.30\n    Prot 22\n")
    token,rows=preview()
    assert "OpenSSH reports: " in rows[-1][4] and "line 3" in rows[-1][4],rows
    # Not selected at first, and listed among the special entries.
    assert rows[-1][0]=="review" and "cannot connect" in rows[-1][4] and "repeated" not in rows[-1][4],rows
    # A long file is cut with a note, not silently.
    source.write_text("".join(f"Host n{i}\n" for i in range(6))+"Host n5\n")
    whole,script=script,script.replace("HOSTS=2000","HOSTS=4")
    token,rows=preview()
    assert sum(r[0]=="host" for r in rows)==4 and [r[3] for r in rows if r[0]=="skip"]==["2 more hosts"],rows
    script=whole
    source.write_text("Host *\n    User x\n")
    assert "No Host entries" in run(ok=False)
    source.unlink()
    assert "There is no file" in run(ok=False)
print("SSH config import: Includes, patterns, repeated names, OpenSSH values, folders and re-import passed.")
