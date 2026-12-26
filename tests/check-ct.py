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
# An erased line is written together with its new text, at the latest after the limit.
import io
class Screen:
    def __init__(self):
        self.buffer=io.BytesIO()
    def flush(self):
        pass
answers=[]
def wait(*fds,timeout=None):
    answer=answers.pop(0)
    if not answer:
        time.sleep(timeout)
    return answer
screen=Screen()
both=module["Together"](screen,wait)
shown=screen.buffer.getvalue
both.buffer.write(b"\r\x1b[K")
both.flush()
answers[:]=[[5],[5]]
assert both.read_ready(5,timeout=1/64)==[5] and both.read_ready(5)==[5] and shown()==b""
answers[:]=[[]]
assert both.read_ready(5,timeout=1)==[] and shown()==b""
assert both.read_ready(5,timeout=1)==[]
both.buffer.write(b"12 of 200")
answers[:]=[[5]]
assert both.read_ready(5)==[5] and shown()==b"\r\x1b[K12 of 200"
# Ordinary output is not delayed.
both.buffer.write(b"\x1b[1mtext\r\n")
answers[:]=[[5]]
assert both.read_ready(5,timeout=1/64)==[5] and shown().endswith(b"text\r\n")
print("ChromaTerm progress lines passed.")
