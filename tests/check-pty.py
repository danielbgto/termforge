"""Exercise the actual Rust worker from a PTY without a display or network."""
from pathlib import Path
import os, select, signal, subprocess, tempfile, termios, time

root = Path(__file__).resolve().parents[1]
binary = Path(os.environ.get("CARGO_TARGET_DIR","target"))/os.environ.get("TF_TEST_PROFILE","debug")/"termforge"
master, slave = os.openpty()
termios.tcsetwinsize(slave,(27,92))
original = termios.tcgetattr(slave)
# A private home keeps the rules of the person who builds out of the check.
home = tempfile.TemporaryDirectory()
rules = Path(home.name)/'.chromaterm.yml'
rules.write_text("palette: {bad: '#ff0000'}\nrules:\n- {regex: ERROR|SUCCESS, color: f.bad}\n"
                 "- {regex: '192[.][0-9.]+', color: b#0000ff bold}\n- {regex: '(', color: bold, description: broken}\n")
env = dict(os.environ,TERMFORGE_KEY_ID="test-only",HOME=home.name,XDG_CONFIG_HOME=home.name)
script = r'''
test -t 0 && test -t 1 && test -t 2 && test "$1" = "two words" || exit 33
stty size
printf 'ERROR 192.0.2.1\n\033[?1049hDOWN\033[?1049l\n'
stty -echo
printf 'ready>'
IFS= read -r line
stty echo
test "$line" = 'dummy input!' || exit 34
stty size
printf 'SUCCESS'
exit 7
'''
proc = subprocess.Popen([binary,"--termforge-highlight","/bin/sh","-c",script,"worker","two words"],
                        stdin=slave,stdout=slave,stderr=slave,cwd=root,env=env)
data=bytearray()
def until(marker):
    deadline=time.monotonic()+10
    while marker not in data:
        if not select.select([master],[],[],max(0,deadline-time.monotonic()))[0]:
            raise AssertionError((marker,bytes(data),proc.poll()))
        data.extend(os.read(master,8192))
try:
    until(b'ready>')
    assert b'27 92' in data and b'\x1b[38;2;255;0;0mERROR\x1b[39m' in data, data
    assert b'\x1b[48;2;0;0;255m\x1b[1m192.0.2.1\x1b[49m\x1b[22m' in data, data
    assert 'rule “broken” is skipped'.encode() in data, data
    assert b'\x1b[?1049hDOWN\x1b[?1049l' in data, data
    termios.tcsetwinsize(slave,(39,120))
    os.write(master,b'dummy input!\n')
    until(b'\x1b[38;2;255;0;0mSUCCESS\x1b[39m')
    assert proc.wait(timeout=5)==7
    assert b'39 120' in data and b'dummy input!' not in data, data
    assert termios.tcgetattr(slave)==original
    print("Native highlighting, resize, hidden input, terminal restoration and exit status passed.")
finally:
    if proc.poll() is None:
        proc.kill()
        proc.wait()
    os.close(master)
    os.close(slave)

# Saved changes apply in an open terminal. A broken file leaves the old rules.
master, slave = os.openpty()
termios.tcsetwinsize(slave,(27,92))
data.clear()
proc = subprocess.Popen([binary,"--termforge-highlight","/bin/sh","-c","stty -echo; while read -r line; do echo \"$line\"; done"],
                        stdin=slave,stdout=slave,stderr=slave,cwd=root,env=env)
try:
    until(b'skipped')
    for text,colour in (("rules: [{regex: host, color: 'f#010203'}]\n",b'\x1b[38;2;1;2;3mhost\x1b[39m'),("rules: [oops\n",b'\x1b[38;2;1;2;3mhost\x1b[39m'),
                        ("rules: [{regex: host, color: underline}]\n",b'\x1b[4mhost\x1b[24m'),
                        # One rule with a mistake is skipped, as in a new tab.
                        ("rules: [{regex: host, color: bold}, {regex: '(', color: bold}]\n",b'\x1b[1mhost\x1b[22m')):
        rules.write_text(text)
        time.sleep(3.5)
        data.clear()
        os.write(master,b'host\n')
        until(colour)
    print("Highlighting rules, live changes and mistakes in the rules file passed.")
finally:
    proc.kill()
    proc.wait()
    os.close(master)
    os.close(slave)

# A saved change also reaches a terminal whose output never pauses.
rules.write_text("rules: [{regex: host, color: 'f#010203'}]\n")
master, slave = os.openpty()
termios.tcsetwinsize(slave,(27,92))
data.clear()
proc = subprocess.Popen([binary,"--termforge-highlight","/bin/sh","-c","while :; do echo host; done"],
                        stdin=slave,stdout=slave,stderr=slave,cwd=root,env=env)
try:
    until(b'\x1b[38;2;1;2;3mhost')
    rules.write_text("rules: [{regex: host, color: underline}, {regex: unused, color: bold}]\n")
    data.clear()
    deadline=time.monotonic()+10
    while b'\x1b[4mhost' not in data[-4096:]:
        assert time.monotonic()<deadline, "rules not reloaded during output"
        select.select([master],[],[],1)
        data.extend(os.read(master,65536))
        del data[:-8192]
    print("Rules reload during nonstop output passed.")
finally:
    proc.kill()
    proc.wait()
    os.close(master)
    os.close(slave)

# The toolbar turns highlighting off and on in an open session. The same program
# keeps running, all output arrives, and it does not see the private variable.
# The signal is the one for a new window size, which can never end a program.
rules.write_text("rules: [{regex: host, color: 'f#010203'}]\n")
switch = Path(home.name)/'switch'
switch.write_text('1')
master, slave = os.openpty()
termios.tcsetwinsize(slave,(27,92))
data.clear()
script = 'stty -echo -onlcr; echo "$$ <$TERMFORGE_HIGHLIGHT_SWITCH>"; while read -r line; do echo "$$ $line"; done'
proc = subprocess.Popen([binary,"--termforge-highlight","/bin/sh","-c",script],stdin=slave,stdout=slave,stderr=slave,cwd=root,
                        env=dict(env,TERMFORGE_HIGHLIGHT_SWITCH=str(switch)))
try:
    until(b' <>\n')
    pid = bytes(data).split()[-2]
    colour = b'\x1b[38;2;1;2;3mhost\x1b[39m'
    # An empty or missing file changes nothing.
    for text,word in (('1',colour),('0',b'host'),('',b'host'),('1',colour),('',colour),(None,colour)):
        switch.unlink() if text is None else switch.write_text(text)
        proc.send_signal(signal.SIGWINCH)
        time.sleep(0.2)
        data.clear()
        os.write(master,b'host\n')
        until(b'\n')
        assert bytes(data)==pid+b' '+word+b'\n', (text,data)
finally:
    proc.kill()
    proc.wait()
    os.close(master)
    os.close(slave)
master, slave = os.openpty()
termios.tcsetwinsize(slave,(27,92))
data.clear()
switch.write_text('1')
script = 'stty -onlcr; i=0; while [ $i -lt 60000 ]; do i=$((i+1)); echo "$i host"; done; echo done'
proc = subprocess.Popen([binary,"--termforge-highlight","/bin/sh","-c",script],stdin=slave,stdout=slave,stderr=slave,cwd=root,
                        env=dict(env,TERMFORGE_HIGHLIGHT_SWITCH=str(switch)))
try:
    flips = 0
    while b'\ndone\n' not in data[-200:]:
        if select.select([master],[],[],10)[0]:
            data.extend(os.read(master,8192))
        if len(data)>flips*20000:
            flips += 1
            switch.write_text(str(flips%2))
            proc.send_signal(signal.SIGWINCH)
    assert b'\x1b[4' not in data and 5000<data.count(b'\x1b[39m')<55000, data.count(b'\x1b[39m')
    plain = bytes(data).replace(b'\x1b[38;2;1;2;3m',b'').replace(b'\x1b[39m',b'')
    assert plain==b''.join(b'%d host\n'%i for i in range(1,60001))+b'done\n'
    print("Highlighting off and on in an open session passed.")
finally:
    proc.kill()
    proc.wait()
    os.close(master)
    os.close(slave)

# A quiet session uses no processor time. The program inside starts without blocked
# signals. The end of the program counts, even if something in the background goes on.
def switches(pid):
    return int(Path(f'/proc/{pid}/status').read_text().split('\nvoluntary_ctxt_switches:')[1].split()[0])
master, slave = os.openpty()
termios.tcsetwinsize(slave,(27,92))
data.clear()
script = "grep SigBlk /proc/self/status; sleep 30 & echo quiet; read -r line; echo bye; exit 5"
proc = subprocess.Popen([binary,"--termforge-highlight","/bin/sh","-c",script],stdin=slave,stdout=slave,stderr=slave,cwd=root,
                        env=dict(env,TERMFORGE_HIGHLIGHT_SWITCH=str(switch)))
try:
    until(b'quiet')
    assert b'SigBlk:\t0000000000000000' in data, data
    time.sleep(0.5)
    before = switches(proc.pid)
    time.sleep(2)
    assert switches(proc.pid)-before<=2, switches(proc.pid)-before
    os.write(master,b'\n')
    until(b'bye')
    assert proc.wait(timeout=5)==5
    # A signal can come before the session is ready for it.
    for _ in range(25):
        early = subprocess.Popen([binary,"--termforge-highlight","/bin/sh","-c","exit 6"],stdin=slave,stdout=slave,stderr=slave,cwd=root,env=env)
        early.send_signal(signal.SIGWINCH)
        assert early.wait(timeout=5)==6
    print("Quiet sessions, the end of a program and early signals passed.")
finally:
    proc.kill()
    proc.wait()
    os.close(master)
    os.close(slave)

# Exercise the real recorder on the Fedora build. Inputs use disposable data.
import json, tempfile, uuid
with tempfile.TemporaryDirectory() as work:
    base=Path(work)/("2026-12-13_101500-"+str(uuid.uuid4()))
    plan=dict(base=str(base),title="Example",host="demo@lab",logs=True,commands=True,ansi=False,stamps=True,exclude="omitme")
    master,slave=os.openpty()
    termios.tcsetwinsize(slave,(27,92))
    data.clear()
    script=r'''
stty -echo
printf '\033[32m[demo@lab ~]$ df -h\033[0m\n'
printf '[demo@lab ~]$ \033(B\033[mls -la\n'
printf 'omitme synthetic\nPassword: '
read -r hidden
printf '\nready-to-pause\n'
read -r step
printf 'paused-output\n'
read -r step
printf 'normal-output\n'
'''
    proc=subprocess.Popen([binary,"--termforge-record",json.dumps(plan),"0","/bin/sh","-c",script],
                          stdin=slave,stdout=slave,stderr=slave,cwd=root)
    try:
        until(b'Password: ')
        os.write(master,b'synthetic-hidden-input\n')
        until(b'ready-to-pause')
        base.with_suffix('.pause').touch()
        os.write(master,b'continue\n')
        until(b'paused-output')
        base.with_suffix('.pause').unlink()
        os.write(master,b'continue\n')
        until(b'normal-output')
        assert proc.wait(timeout=6)==0
        transcript=base.with_suffix('.log').read_text()
        assert 'normal-output' in transcript and 'df -h' in transcript
        assert all(term not in transcript for term in ('synthetic-hidden-input','omitme','paused-output','\x1b'))
        assert '[demo@lab ~]$ ls -la' in transcript and 'Bls -la' not in transcript
        commands = base.with_suffix('.cmd').read_text().splitlines()
        assert [line.split('\t',1)[1] for line in commands] == ['df -h','ls -la']
        assert all(p.stat().st_mode&0o077==0 for p in Path(work).iterdir())
        print('Recorder PTY, command detection, pause, hidden input and permissions passed.')
    finally:
        if proc.poll() is None: proc.kill();proc.wait()
        os.close(slave);os.close(master)

# A progress line is never shown empty between "erase the line" and its new text.
master, slave = os.openpty()
termios.tcsetwinsize(slave,(27,92))
rate = """import os,time
for i in range(200):
    os.write(1,b'\\r\\x1b[K%3d of 200 packages' % i)
    time.sleep(1/120)
os.write(1,b' complete')"""
proc = subprocess.Popen([binary,"--termforge-highlight","/usr/bin/python3","-I","-c",rate],
                        stdin=slave,stdout=slave,stderr=slave,cwd=root,env=env)
pictures=[]
try:
    data.clear()
    while b'complete' not in data:
        assert select.select([master],[],[],10)[0], bytes(data)
        part=os.read(master,8192)
        data.extend(part)
        if b'\x1b[K' in part: pictures.append(part.endswith(b'\x1b[K'))
    # The old way showed an empty line every time.
    assert len(pictures)>40 and sum(pictures)<len(pictures)/5, (len(pictures),sum(pictures))
    print("Fast progress lines stay visible.")
finally:
    if proc.poll() is None:
        proc.kill()
    proc.wait()
    os.close(master)
    os.close(slave)
