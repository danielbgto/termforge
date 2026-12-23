"""Standalone import coverage, fixed categories only."""
import sys,runpy,re
from collections import Counter
from pathlib import Path
if len(sys.argv)!=2:
    raise SystemExit("Usage: python3 -I check-asbru.py /path/to/asbru.yml")
api=runpy.run_path(str(Path(__file__).resolve().parent/"src"/"asbru.py"))
try:
    _,env,defaults=api["parse"](Path(sys.argv[1]))
except Exception:
    raise SystemExit("Cannot read export. Check file access and python3-pyyaml.")
counts=Counter()
issues=Counter()
def shape(row):
    raw=api["field"](row,"ip")
    markers=[name for chars,name in [(";","semicolon"),("|","pipe"),("&","ampersand"),("<>","angle brackets"),
        ("()","parentheses"),("{}","braces"),("$","dollar"),(chr(96),"backtick")] if any(c in raw for c in chars)]
    for pattern,label in [(r"(?i)proxycommand","ProxyCommand"),(r"(?i)proxyjump|(?:^|\s)-J","jump option"),
                          (r"(?:^|\s)-o","SSH option"),(r"(?:^|\s)/[gG]?[pP]:","credential switch"),
                          (r"(?i)(?:^|\s)(?:/usr/bin/)?ssh\s","ssh executable")]:
        if re.search(pattern,raw): markers.append(label)
    return ", ".join(markers) or "no special markers"
for uid,row in env.items():
    if uid in api["ROOT"] or uid=="__PAC_SHELL__": continue
    if not isinstance(row,dict) or api["flag"](row,"_is_group","is_group"): continue
    if not api["field"](row,"name","title") or not ("method" in row or "protocol" in row): continue
    label=api["protocol"](row) or ("Generic" if "generic" in api["field"](row,"method").lower() else "Other")
    try:
        special=api["standalone"](row,defaults)
        if special:
            counts["Generic Command" if label=="Generic" else "SSH via Generic Command"]+=1
        else:
            (_,_,_,jump),_=api["resolve"](row,defaults)
            counts[label+(" with recognized jump" if jump else " without recognized jump")]+=1
    except ValueError as exc:
        reason=str(exc) if type(exc)==ValueError and str(exc) else "Invalid field"
        issues[label+" · "+reason+" · "+shape(row)]+=1
print("Standalone format check before folder and duplicate checks")
print(sum(counts.values()),"recognized,",sum(issues.values()),"need review")
for key,n in sorted(counts.items()): print(n,key)
for key,n in sorted(issues.items()): print(n,"Review",key)
