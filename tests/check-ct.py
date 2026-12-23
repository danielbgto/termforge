"""Check Linux window-size forwarding without requiring a ChromaTerm install."""
import fcntl
import os
import pty
import runpy
import struct
import termios
from pathlib import Path
module=runpy.run_path(str(Path(__file__).resolve().parents[1]/"src/ct.py"))
adapter=module["WindowSizeIO"]()
master,slave=pty.openpty()
other,other_slave=pty.openpty()
try:
    for size in [(24,80,640,480),(42,125,1000,800)]:
        expected=struct.pack("@HHHH",*size)
        fcntl.ioctl(slave,termios.TIOCSWINSZ,expected)
        for arg in ("0000",b"0000",bytes(8)):
            actual=adapter.ioctl(slave,termios.TIOCGWINSZ,arg)
            assert actual==expected
            adapter.ioctl(other,termios.TIOCSWINSZ,actual)
            assert fcntl.ioctl(other_slave,termios.TIOCGWINSZ,bytes(8))==expected
finally:
    for fd in (master,slave,other,other_slave):
        os.close(fd)
partial=module["PARTIAL"]
for tail in (b"\x1b",b"\x1b[",b"\x1b[4",b"\x1b[38;5;1",b"\x1b[?10",b"\x1b("):
    assert partial.search(b"text"+tail),tail
for whole in (b"",b"text",b"\x1b[40m",b"\x1b[2K",b"\x1b(B",b"\x1b[40mtext"):
    assert not partial.search(whole),whole
# Split a colour code and a screen switch across writes, as a slow link does.
import threading,time
output=module["OutputOS"]()
read,write=os.pipe()
def send():
    for part in (b"\x1b[?10",b"49hPods\x1b[",b"40m 1/1"):
        os.write(write,part)
        time.sleep(0.05)
    os.close(write)
sender=threading.Thread(target=send)
sender.start()
parts=[]
while part:=output.read(read,8192):
    parts.append(part)
sender.join()
os.close(read)
assert b"".join(parts)==b"\x1b[?1049hPods\x1b[40m 1/1",parts
assert not any(partial.search(part) for part in parts),parts
assert output.fullscreen
print("ChromaTerm split sequences and full-screen detection passed.")
print("ChromaTerm PTY size forwarding passed.")
