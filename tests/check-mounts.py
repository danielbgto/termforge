"""Simulate GUI exit. No FUSE, network or real mounts used."""
from pathlib import Path
import runpy,subprocess,sys,tempfile,time
root=Path(__file__).resolve().parents[1]
eligible=runpy.run_path(str(root/'cleanup-mounts.py'))['eligible']
base=Path('/run/user/1000')
line='1 2 0:44 / /run/user/1000/termforge-54321-0 rw - fuse.sshfs lab:/ rw,user_id=1000,group_id=1000'
assert eligible(line,base,1000,lambda _:False)==base/'termforge-54321-0'
assert not eligible(line,base,1000,lambda _:True)
for a,b in [('fuse.sshfs','ext4'),('user_id=1000','user_id=1001'),('termforge-','other-'),('/run/user','/tmp')]:
    assert not eligible(line.replace(a,b),base,1000,lambda _:False)
with tempfile.TemporaryDirectory() as work:
    child=Path(work)/'mount'
    child.mkdir()
    ready=Path(work)/'ready'
    stub='import time,sys,pathlib;pathlib.Path(sys.argv[1]).touch();time.sleep(20)'
    p=subprocess.Popen([sys.executable,'-I',root/'src/mount_guard.py',sys.executable,'-I','-c',stub,ready,child],stdin=subprocess.PIPE)
    try:
        for i in range(100):
            if ready.exists(): break
            time.sleep(.025)
        assert ready.exists()
    finally:
        p.stdin.close()
        assert p.wait(timeout=5)==0
    assert not child.exists()
print("Mount guard pipe closure and old mount selection passed.")
