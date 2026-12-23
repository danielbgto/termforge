"""Opt-in local migration from an explicitly selected CSV to desktop Secret Service."""
import argparse
import csv
import os
from pathlib import Path
import sqlite3
import stat
import subprocess
import sys
import uuid
from urllib.parse import urlsplit

def matches(db,stream):
    profiles={}
    for ident,target,port in db.execute("""SELECT items.id,target,port FROM items
        LEFT JOIN routes r ON r.item=items.id LEFT JOIN login_options l ON l.item=items.id
        WHERE target IS NOT NULL AND r.rdp_login IS NULL AND COALESCE(l.key_id,'')=''
        AND COALESCE(r.jump,'')=''"""):
        if target.startswith(("cmd:","asbru:")) or target.count("@")!=1:
            continue
        user,host=target.split("@")
        if user and host:
            profiles.setdefault((user,host.lower(),port or 22),[]).append(ident)
    rows=csv.DictReader(stream)
    columns={k.lower().replace(" ",""):k for k in rows.fieldnames or []}
    if not {"username","password","url"}<=columns.keys():
        raise ValueError("CSV needs URL, Username and Password columns.")
    found={}
    for row in rows:
        try:
            url=urlsplit(row[columns["url"]] or "")
            user=row[columns["username"]]
            password=row[columns["password"]]
            if url.scheme!="ssh" or not url.hostname or url.password is not None or url.query or url.fragment or url.path not in ("","/"):
                continue
            if url.username and url.username!=user: continue
            key=user,url.hostname,url.port or 22
            ids=profiles.get(key,[])
            if len(ids)!=1: continue
            ident=ids[0]
            if ident in found or not password or any(ch in password for ch in "\0\r\n"):
                found[ident]=None
            else:
                found[ident]=(key,password)
        except (ValueError,TypeError):
            continue
    return {i:v for i,v in found.items() if v}

def save(db,ident,key,password,tool="/usr/bin/secret-tool"):
    user,host,port=key
    login=f"{user}@{host}"
    token=str(uuid.uuid4())
    db.execute("BEGIN IMMEDIATE")
    try:
        db.execute("""INSERT INTO login_options(item,key_id,independent) VALUES(?,?,0)
            ON CONFLICT(item) DO UPDATE SET key_id=excluded.key_id WHERE login_options.key_id=''""",
            (ident,token))
        if db.execute("SELECT changes()").fetchone()!=(1,):
            raise RuntimeError("Profile already has a password.")
        result=subprocess.run([tool,"store",f"--label=TermForge · {login}:{port}",
                         "application","termforge","profile",token,"login",login,"port",str(port)],
                         input=password.encode(),stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
        if result.returncode:
            raise RuntimeError("Secret Service declined the entry. Check the desktop keyring.")
        db.commit()
    except Exception:
        db.rollback()
        raise

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("csv",type=Path)
    parser.add_argument("--apply",action="store_true",help="Review each direct SSH login before saving")
    args=parser.parse_args()
    base=Path(os.environ.get("XDG_DATA_HOME") or Path.home()/".local/share")
    dbfile=(base/"termforge/connections.sqlite3").resolve()
    mode="rw" if args.apply else "ro"
    if args.apply and not sys.stdin.isatty():
        raise ValueError("Run interactively in Konsole.")
    db=sqlite3.connect(dbfile.as_uri()+"?mode="+mode,uri=True)
    db.execute("PRAGMA foreign_keys=ON")
    db.execute("PRAGMA locking_mode=EXCLUSIVE" if args.apply else "PRAGMA query_only=ON")
    if args.apply:
        db.execute("BEGIN EXCLUSIVE")
        db.commit()
    with args.csv.open(encoding="utf-8-sig",newline="") as stream:
        info=os.fstat(stream.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_uid!=os.getuid() or info.st_mode&0o077:
            raise ValueError("Choose your own private regular file with mode 600.")
        found=matches(db,stream)
    print(f"{len(found)} unique direct SSH matches. Existing keyring references are skipped.")
    if not args.apply:
        print("Dry run complete. No changes.")
        return
    for ident,(key,password) in found.items():
        user,host,port=key
        if input(f"Store in desktop keyring for {user!r}@{host!r} port {port}? [y/N] ").strip().lower()=="y":
            save(db,ident,key,password)
            print("Saved.")
    db.close()

if __name__=="__main__":
    try:
        main()
    except (OSError,ValueError,RuntimeError,sqlite3.Error,csv.Error,EOFError,KeyboardInterrupt) as error:
        sys.exit(str(error) if type(error) in (ValueError,RuntimeError) else "Stopped. Check file permissions, database and Secret Service.")
