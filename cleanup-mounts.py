"""Preview or detach abandoned TermForge SSHFS mounts. Never delete remote files."""
import argparse, os, re, subprocess, sys
from pathlib import Path

def eligible(line,base,uid,exists):
    head,_,tail=line.partition(' - ')
    fields=tail.split()
    if len(fields)<3 or fields[0] not in ('fuse.sshfs','fuse.termforge'):
        return None
    if f'user_id={uid}' not in fields[2].split(','):
        return None
    path=Path(head.split()[4].replace(r'\040',' ').replace(r'\134','\\'))
    m=re.fullmatch(r'termforge-([1-9][0-9]*)-[0-9]+',path.name)
    if path.parent!=base or not m or exists(int(m[1])):
        return None
    return path

def candidates(base):
    with open('/proc/self/mountinfo',encoding='utf-8',errors='replace') as table:
        return {p for line in table if (p:=eligible(line,base,os.getuid(),lambda pid:Path(f'/proc/{pid}').exists()))}

if __name__=='__main__':
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--unmount',action='store_true',help="Unmount the listed entries, skipping busy mounts")
    args=parser.parse_args()
    base=Path(os.environ.get('XDG_RUNTIME_DIR','/'))
    if os.getuid()==0 or not base.is_absolute() or base==Path('/') or base.stat().st_uid!=os.getuid():
        sys.exit('Run as your regular user in a desktop terminal.')
    found=sorted(candidates(base))
    if not found:
        print('No abandoned TermForge mounts found.')
    for path in found:
        print(path,flush=True)
        if args.unmount and path in candidates(base):
            if subprocess.run(['fusermount3','-u',str(path)]).returncode:
                print('Still mounted. Close any open files and Dolphin tabs, then retry.')
            else:
                print('Unmounted.')
    if found and not args.unmount:
        print('Preview only. Close any open files first, then run again with --unmount.')
