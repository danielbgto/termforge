"""Offline diagnostic. Only counts and fixed category names are printed."""
from collections import Counter
import sys
import re
from pathlib import Path
if len(sys.argv)!=2:
    raise SystemExit("Usage: python3 -I asbru-report.py ~/asbru.yml")
try:
    import yaml
    with Path(sys.argv[1]).expanduser().open("rb") as f:
        data=f.read(32*1024*1024+1)
    if len(data)>32*1024*1024:
        raise ValueError()
    doc=yaml.load(data, Loader=getattr(yaml,"CBaseLoader",yaml.BaseLoader))
    records=doc.get("environments",doc)
    if not isinstance(records,dict):
        raise ValueError()
except Exception:
    raise SystemExit("Could not read the YAML export. Check the path and python3-pyyaml.")

def field(row,*keys):
    for k in keys:
        v=row.get(k)
        if isinstance(v,str) and v.strip().lower() not in ("","~","null","undef"):
            return v.strip()
    return ""

def method(s):
    if s in ("ssh","ssh2","secure shell"):
        return "SSH"
    if re.match(r"^(?:rdp|freerdp|xfreerdp|rdesktop|remote desktop)(?:$|[ (/-])",s):
        return "RDP"
    if not s:
        return "Missing method"
    for token in ("rdp","rdesktop","ssh","vnc","telnet","sftp","ftp","generic","serial","shell","mosh","spice","web"):
        if token in s:
            return "Other method containing "+token.upper()
    return "Other method"

def pattern(host):
    if not host:
        return "Empty address"
    h=host.upper()
    for prefix in ("NAME","TITLE","ASK","GV","ENV","CMD","KPX","KEEPASS","IP","USER"):
        if "<"+prefix+">" in h or "<"+prefix+":" in h:
            return "Substitution "+prefix
    if "<" in host or "$" in host or "{" in host:
        return "Other substitution"
    if "://" in host:
        return "URI"
    if re.fullmatch(r"(?:[\w.-]+@)?(?:[\w.-]+|\[[0-9A-Fa-f:]+\]):[0-9]+",host):
        return "Inline port"
    if re.fullmatch(r"(?:[\w.-]+@)?[\w.-]+",host,re.ASCII):
        return "Plain host"
    if ":" in host:
        return "IPv6 or other colon form"
    if any(c.isspace() for c in host):
        return "Whitespace"
    return "Other address syntax"

counts=Counter()
for uid,row in records.items():
    if uid in ("__PAC__ROOT__","__ASBRU__ROOT__","__ROOT__","__PAC_SHELL__") or not isinstance(row,dict):
        continue
    if field(row,"_is_group","is_group").lower() in ("1","yes","true","on") or not field(row,"name","title"):
        continue
    proto=method(field(row,"method","protocol").lower())
    host=pattern(field(row,"ip","host","hostname","address"))
    counts[(proto,host)]+=1
print("Ásbrú format counts (before duplicate checks)")
for (proto,host),count in sorted(counts.items()):
    print(f"{count:4}  {proto} / {host}")
