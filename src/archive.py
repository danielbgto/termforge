"""TermForge log archive. Operates only on managed files below the chosen root."""
import contextlib, datetime, fcntl, gzip, hashlib, json, os, re, shutil, stat, sys, time, zipfile, zlib
from pathlib import Path
ANSI = re.compile(r'\x1b\[[0-9;:]*m')
STEM = re.compile(r'\d{4}-\d\d-\d\d_\d{6}-[a-f0-9-]{36}')
def file_ok(path):
    try:
        m = path.lstat()
        return stat.S_ISREG(m.st_mode) and m.st_uid==os.getuid() and m.st_nlink==1
    except FileNotFoundError:
        return False

def directory(path):
    m=path.lstat()
    return stat.S_ISDIR(m.st_mode) and m.st_uid==os.getuid() and not m.st_mode&0o077

def records(root):
    if not root.exists(): return
    if not directory(root): raise ValueError("Log directory must be private and owned by you")
    for d in root.iterdir():
        if not directory(d): continue
        for meta in d.glob("*.meta"):
            if not STEM.fullmatch(meta.stem) or not file_ok(meta): continue
            try:
                data=json.loads(meta.read_text(encoding="utf-8"))
                if not isinstance(data,dict) or data.get("format")!="termforge-1": continue
                if not all(isinstance(data.get(k),str) for k in ("title","host","start")): continue
                yield meta, data
            except (ValueError,OSError): continue

@contextlib.contextmanager
def locked(meta):
    with meta.open("rb") as f:
        try: fcntl.flock(f,fcntl.LOCK_EX|fcntl.LOCK_NB)
        except BlockingIOError: yield False
        else: yield True

def pack(path):
    dest=Path(str(path)+".gz")
    if dest.exists(): return
    with path.open("rb") as src, dest.open("xb") as dst:
        try:
            with gzip.GzipFile(fileobj=dst,mode="wb") as target: shutil.copyfileobj(src,target)
            dst.flush()
            os.fsync(dst.fileno())
        except BaseException:
            dest.unlink()
            raise
    stamp=path.stat().st_mtime
    os.utime(dest,(stamp,stamp))
    path.unlink()

def maintain(root,days,compress):
    for meta,_ in records(root):
        with locked(meta) as ok:
            if not ok: continue
            parts=[meta.with_suffix(ext) for ext in (".log",".cmd",".log.gz",".cmd.gz",".error",".pause")]
            parts=[p for p in parts if file_ok(p)]
            age=(time.time()-max(p.stat().st_mtime for p in [meta]+parts))/86400
            if days and age>=days:
                for p in parts: p.unlink()
                meta.unlink()
            elif compress and age>=7:
                for p in parts:
                    if p.suffix in (".cmd",".log"): pack(p)

def stream(path):
    return gzip.open(path,'rb') if path.suffix=='.gz' else path.open('rb')

def forget(meta,path,index,digest):
    import tempfile
    with locked(meta) as ok:
        if not ok: raise ValueError("Close the live session before deleting a history entry")
        found=False
        with tempfile.NamedTemporaryFile(dir=path.parent,delete=False) as tmp:
            name=Path(tmp.name)
        try:
            writer=gzip.open if path.suffix=='.gz' else open
            with stream(path) as src, writer(name,"wb") as dst:
                for i,line in enumerate(src):
                    if i==index and hashlib.sha256(line).hexdigest()==digest: found=True
                    else: dst.write(line)
            if not found: raise ValueError("History changed. Refresh first")
            stamp=path.stat().st_mtime
            os.utime(name,(stamp,stamp))
            os.replace(name,path)
        finally: name.unlink(missing_ok=True)

def doubtful(path):
    """The recorder could not write everything. It leaves this mark next to the log."""
    base=path.with_suffix("") if path.suffix==".gz" else path
    return base.with_suffix(".error").exists()

def export(root,entries):
    """Write the ZIP under a temporary name. Only a complete one gets its name."""
    import tempfile
    dest=root/("incident-"+datetime.datetime.now().strftime("%Y%m%d-%H%M%S-%f")+".zip")
    fd,name=tempfile.mkstemp(dir=root,prefix=".incident-",suffix=".part")
    part=Path(name)
    try:
        with os.fdopen(fd,"wb") as raw:
            with zipfile.ZipFile(raw,"w",zipfile.ZIP_DEFLATED) as archive:
                for path,inside in entries:
                    try:
                        # Python reads an empty file as an empty archive.
                        if path.suffix==".gz" and not path.stat().st_size: raise EOFError("the file is empty")
                        with stream(path) as src,archive.open(inside,"w") as dst:
                            shutil.copyfileobj(src,dst)
                    except (OSError,EOFError,zlib.error) as e:
                        raise ValueError(f"Export stopped. {inside} cannot be read ({e}). No ZIP was saved.") from e
                marked=[inside for path,inside in entries if doubtful(path)]
                if marked:
                    archive.writestr("INCOMPLETE.txt","TermForge could not write everything while it recorded these sessions.\n"
                        "Output or commands may be missing:\n\n"+"\n".join(marked)+"\n")
            raw.flush()
            os.fsync(raw.fileno())
        try: os.link(part,dest)
        except FileExistsError: raise
        except OSError:
            if dest.exists(): raise
            os.rename(part,dest)
    finally:
        part.unlink(missing_ok=True)
    return dest

def query(root,q):
    action=q["action"]
    if action=="maintain":
        maintain(root,q["days"],q["compress"])
        return {}
    low,high=q.get("from",""),q.get("to","")
    for date in (low,high):
        if not date: continue
        # Dates are compared as text, so only one form can work.
        if not re.fullmatch(r"\d{4}-\d\d-\d\d",date): raise ValueError(f"Use dates like 2026-01-31, not {date}")
        try: datetime.date.fromisoformat(date)
        except ValueError: raise ValueError(f"{date} is not a valid date") from None
    if low and high and low>high: raise ValueError("Start date is after end date")
    def inrange(date): return (not low or date>=low) and (not high or date<=high)
    needle=q.get("query","").casefold()
    filt=q.get("filter","").casefold()
    specific=q.get("session","")
    rows=[]
    entries=[]
    # Newest first. Within one second, later lines are newer.
    def newest(row): return (row["date"],row["session"],row.get("index",-1))
    history=q.get("history",False)
    with contextlib.ExitStack() as stack:
        for meta,m in sorted(records(root),key=lambda x:x[0].stem,reverse=True):
            session=str(meta.with_suffix(""))
            if specific and session!=specific: continue
            label=m["title"]+" · "+m["host"]
            if filt not in label.casefold(): continue
            path=meta.with_suffix(".cmd" if history else ".log")
            if not file_ok(path): path=Path(str(path)+".gz")
            if not file_ok(path): continue
            if action=="delete" and history and specific:
                forget(meta,path,q["index"],q["digest"])
                return {"message":"History entry deleted. Session transcripts are unchanged."}
            if not history and not inrange(m["start"][:10]): continue
            if action=="preview" and specific and not history:
                with stream(path) as f:
                    if needle:
                        for line in f:
                            if needle in ANSI.sub("",line.decode(errors="replace")).casefold():
                                data=line+f.read(1024*1024+1)
                                break
                        else: data=b"No matching text"
                    else:
                        data=f.read(1024*1024+1)
                return {"preview":ANSI.sub("",data[:1024*1024].decode(errors="replace")).replace("\x00","")+
                        ("\n[Preview limited to 1 MiB. Export to read the entire session.]" if len(data)>1024*1024 else "")}
            if history:
                with stream(path) as f:
                    for i,line in enumerate(f):
                        stamp,_,cmd=line.decode(errors="replace").rstrip("\n").partition("\t")
                        if not cmd or not inrange(stamp[:10]) or needle not in cmd.casefold(): continue
                        if any(not c.isprintable() for c in cmd): continue
                        rows.append(dict(session=session,title=label,date=stamp,body=cmd,index=i,digest=hashlib.sha256(line).hexdigest()))
                        if len(rows)>1200: rows=sorted(rows,key=newest,reverse=True)[:601]
                continue
            sample=""
            if needle:
                with stream(path) as f:
                    for raw in f:
                        line=ANSI.sub("",raw.decode(errors="replace")).strip()
                        pos=line.casefold().find(needle)
                        if pos>=0:
                            sample=line[max(0,pos-80):pos+160]
                            break
                    else: continue
            if action=="export": entries.append((path,str(meta.relative_to(root).with_suffix(".log"))))
            if doubtful(path): label+=" · may be incomplete"
            rows.append(dict(session=session,title=label,date=m["start"],body=sample))
            if action=="list" and len(rows)>600: break
        if action=="delete": raise ValueError("Entry no longer available")
        if action=="export":
            if not entries: return {"message":"No matching transcripts"}
            marked=sum(doubtful(path) for path,_ in entries)
            note=f". {marked} may be incomplete, see INCOMPLETE.txt in the ZIP" if marked else ""
            return {"message":f"Exported {len(rows)} transcripts to {export(root,entries)}{note}"}
    return {"rows":sorted(rows,key=newest,reverse=True)[:600],"more":len(rows)>600}

if __name__=="__main__":
    os.umask(0o077)
    try:
        request=json.load(sys.stdin)
        print(json.dumps(query(Path(request["root"]),request)))
    except Exception as e:
        print(str(e),file=sys.stderr)
        sys.exit(1)
