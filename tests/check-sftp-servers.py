"""Exercise SFTP v3 on local disposable files. No login, network or SSHFS."""
import itertools
from pathlib import Path
import struct
import subprocess
import tempfile

server=next((p for p in ("/usr/libexec/openssh/sftp-server","/usr/lib/openssh/sftp-server")
             if Path(p).is_file()),None)
if not server:
    print("Restricted SFTP protocol test skipped (openssh-server unavailable).")
    raise SystemExit(0)

def u32(n):
    return struct.pack(">I",n)

def string(data):
    return u32(len(data))+data

with tempfile.TemporaryDirectory() as work:
    root=Path(work)
    proc=subprocess.Popen([server,"-P","hardlink,posix-rename,setstat,fsetstat"],
                          cwd=work,stdin=subprocess.PIPE,stdout=subprocess.PIPE)
    seq=itertools.count(1)
    def exchange(packet):
        proc.stdin.write(string(packet))
        proc.stdin.flush()
        size=struct.unpack(">I",proc.stdout.read(4))[0]
        assert 0<size<1024*1024
        reply=proc.stdout.read(size)
        assert len(reply)==size
        return reply
    def request(kind,body,ok=True):
        ident=u32(next(seq))
        reply=exchange(bytes([kind])+ident+body)
        assert reply[1:5]==ident
        if kind==3 and ok:
            assert reply[0]==102,reply
            return reply[5:]
        assert reply[0]==101,reply
        status=struct.unpack(">I",reply[5:9])[0]
        assert (status==0)==ok,(kind,status,reply)
    try:
        assert exchange(b"\x01"+u32(3))[:5]==b"\x02"+u32(3)
        part=string(b".upload.part")
        target=string(b"out")
        create=u32(2|8|32)+u32(4)+u32(0o600)
        handle=request(3,part+create)
        request(6,handle+bytes(8)+string(b"complete"))
        request(10,handle+u32(4)+u32(0o644),False)
        request(4,handle)
        request(9,part+u32(4)+u32(0o644),False)
        assert (root/".upload.part").stat().st_mode & 0o077==0
        for ext in (b"hardlink@openssh.com",b"posix-rename@openssh.com"):
            request(200,string(ext)+part+target,False)
        request(4,request(3,target+create))
        request(18,part+target,False)
        assert (root/"out").read_bytes()==b""
        request(13,target)
        # Another writer claims the name between lookup and plain rename.
        (root/"out").write_bytes(b"other")
        request(18,part+target,False)
        assert (root/"out").read_bytes()==b"other"
        request(18,part+string(b"out (1)"))
        assert (root/"out (1)").read_bytes()==b"complete"
        assert not (root/".upload.part").exists()
    finally:
        proc.stdin.close()
        proc.wait(timeout=5)
print("Restricted OpenSSH SFTP v3 server passed permission, collision and plain rename checks.")
