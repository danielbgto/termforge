"""Log viewer, export and retention tests using temporary synthetic data only."""
import os, json, tempfile, time, uuid, subprocess, sys, zipfile, fcntl, gzip
from pathlib import Path
src=(Path(__file__).resolve().parents[1]/"src/archive.py").read_text()
def request(action="list",fail=False,**kw):
    result=subprocess.run([sys.executable,"-I","-c",src],input=json.dumps(dict(action=action,root=str(root),**kw)),
                          capture_output=True,text=True,timeout=10)
    assert bool(result.returncode)==fail, result.stderr
    if not fail: return json.loads(result.stdout)
with tempfile.TemporaryDirectory() as work:
    root=Path(work)
    folder=root/'Demo'
    folder.mkdir(mode=0o700)
    def make(day,age):
        base=folder/(f"2026-12-{day}_113300-"+str(uuid.uuid4()))
        stamp=f"2026-12-{day} 11:33:00"
        base.with_suffix(".meta").write_text(json.dumps(dict(format="termforge-1",start=stamp,title="Demo",host="demo@lab")))
        base.with_suffix(".log").write_text("\x1b[31mERROR\x1b[0m\nsample\n")
        base.with_suffix(".cmd").write_text(stamp+"\tdf -h\n"+stamp+"\tuptime\n")
        for ext in (".log",".cmd",".meta"):
            t=time.time()-age*86400
            os.utime(base.with_suffix(ext),(t,t))
        return base
    old=make("10",93)
    cold=make("11",9)
    active=make("12",99)
    other=folder/'unrelated.log';other.write_text('leave alone')
    with active.with_suffix(".meta").open() as f:
        fcntl.flock(f,fcntl.LOCK_EX)
        request("maintain",days=90,compress=True)
        assert not old.with_suffix(".meta").exists()
        assert active.with_suffix(".log").exists() and other.exists()
        assert cold.with_suffix(".log.gz").exists()
        assert cold.with_suffix(".cmd.gz").stat().st_mode&0o077==0
        assert request("preview",session=str(cold))["preview"]=="ERROR\nsample\n"
        criteria={"from":"2026-12-11","to":"2026-12-11","filter":"demo@","query":"error"}
        rows=request(**criteria)["rows"]
        assert len(rows)==1 and rows[0]["body"]=="ERROR"
        request("export",**criteria)
        z=next(root.glob("*.zip"))
        assert z.stat().st_mode&0o077==0
        with zipfile.ZipFile(z) as archive:
            assert len(archive.namelist())==1 and archive.namelist()[0].endswith(".log")
            assert b'sample' in archive.read(archive.namelist()[0])
        assert not request(query="unmatched")["rows"]
        rows=request(history=True,query="uptime")["rows"]
        assert len(rows)==2
        for row in rows:
            request("delete",history=True,fail=row['session']==str(active),**row)
        assert len(request(history=True)["rows"])==3
        request("delete",history=True,fail=True,**rows[1])
        request("list",fail=True,to="bad date")
        request("maintain",days=0,compress=False)
        assert cold.with_suffix(".log.gz").exists()
        request("maintain",days=8,compress=True)
        assert not cold.with_suffix(".log.gz").exists()
        assert z.exists() and other.exists()
print("Archive search, date filters, history deletion, active locks, ZIP, compression and expiry passed.")

# A log that cannot be read stops the export, and no ZIP is left behind. The
# newest commands come first, also within one second. Dates need one form.
with tempfile.TemporaryDirectory() as work:
    root=Path(work)
    folder=root/'Demo'
    folder.mkdir(mode=0o700)
    def make(day,log,history=""):
        base=folder/(f"2026-01-{day}_113300-"+str(uuid.uuid4()))
        base.with_suffix(".meta").write_text(json.dumps(dict(format="termforge-1",start=f"2026-01-{day} 11:33:00",title="Demo",host="demo@lab")))
        base.with_suffix(".log").write_bytes(log)
        base.with_suffix(".cmd").write_text(history)
        return base
    make("02",b"intact")
    broken=make("03",b"")
    whole=gzip.compress(b"x"*100000)
    broken.with_suffix(".log").unlink()
    broken.with_suffix(".log.gz").write_bytes(whole[:len(whole)//2])
    result=subprocess.run([sys.executable,"-I","-c",src],input=json.dumps(dict(action="export",root=str(root))),capture_output=True,text=True,timeout=10)
    assert result.returncode==1 and "No ZIP was saved" in result.stderr and broken.name in result.stderr, result.stderr
    assert not list(root.glob("*.zip")) and not list(root.glob(".incident-*")), list(root.iterdir())
    broken.with_suffix(".log.gz").write_bytes(whole)
    message=request("export")["message"]
    with zipfile.ZipFile(next(root.glob("*.zip"))) as archive:
        assert archive.testzip() is None and sorted(len(archive.read(n)) for n in archive.namelist())==[6,100000], message
    make("04",b"",history="".join(f"2026-01-04 09:00:00\tcmd-{i}\n" for i in range(1300)))
    rows=request(history=True,query="cmd-")["rows"]
    assert [r["body"] for r in rows]==[f"cmd-{i}" for i in range(1299,699,-1)], rows[:3]
    for bad in ("20260102","2026-1-2","2026-02-30"):
        result=subprocess.run([sys.executable,"-I","-c",src],input=json.dumps({"action":"list","root":str(root),"from":bad}),capture_output=True,text=True,timeout=10)
        assert result.returncode==1 and bad in result.stderr, result.stderr
    assert len(request(**{"from":"2026-01-02","to":"2026-01-02"})["rows"])==1
print("Export of a damaged log, command order within one second and date forms passed.")

# A recording that reported a write error is exported, but never as a complete one.
with tempfile.TemporaryDirectory() as work:
    root=Path(work)
    folder=root/'Demo'
    folder.mkdir(mode=0o700)
    def make(day,ext,data):
        base=folder/(f"2026-01-{day}_113300-"+str(uuid.uuid4()))
        base.with_suffix(".meta").write_text(json.dumps(dict(format="termforge-1",start=f"2026-01-{day} 11:33:00",title="Demo",host="demo@lab")))
        Path(str(base)+ext).write_bytes(data)
        return base
    make("02",".log",b"good")
    assert "incomplete" not in request("export")["message"]
    next(root.glob("*.zip")).unlink()
    bad=[make("03",".log",b"partial"),make("04",".log.gz",gzip.compress(b"partial"))]
    for base in bad: base.with_suffix(".error").touch()
    message=request("export")["message"]
    assert "Exported 3 transcripts" in message and "2 may be incomplete" in message,message
    with zipfile.ZipFile(next(root.glob("*.zip"))) as archive:
        text=archive.read("INCOMPLETE.txt").decode()
        assert all(b.name in text for b in bad) and text.count(".log")==2 and len(archive.namelist())==4,text
    assert sorted("incomplete" in r["title"] for r in request()["rows"])==[False,True,True]
    make("05",".log.gz",b"")
    result=subprocess.run([sys.executable,"-I","-c",src],input=json.dumps(dict(action="export",root=str(root))),capture_output=True,text=True,timeout=10)
    assert result.returncode==1 and "the file is empty" in result.stderr,result.stderr
print("Export marks recordings that may be incomplete.")
