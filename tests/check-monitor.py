"""Offline route generation and real local Linux metrics. No server login."""
import os, pathlib, runpy, select, shlex, signal, subprocess, tempfile
src = pathlib.Path(__file__).resolve().parents[1] / "src"
gateway_args = runpy.run_path(str(src/"tunnel.py"))["gateway_args"]
chain = "ops@one:2022,two,me@last:2202"
gateway, args = gateway_args(chain, "ssh")
assert gateway == "me@last" and args[-4:] == ["-J","ops@one:2022,two","-p","2202"]
assert "-J" not in gateway_args("one","ssh")[1]
# A login with a domain, as session.rs accepts it for SSH.
gateway, args = gateway_args("first,user@example.org@gw:22", "ssh")
assert gateway == "user@example.org@gw" and args[-4:] == ["-J","first","-p","22"]
assert gateway_args("user@example.org@gw","ssh")[0] == "user@example.org@gw"
config = subprocess.check_output(["ssh","-G","-F","/dev/null","--","user@example.org@gw"],text=True)
assert "user user@example.org" in config and "hostname gw" in config
for route in ("x,", "x,,y", "x,-y", "x:0", "x:65536", "bad host", "user:secret@host", "a@b@c@host", "@host", "user@@host", "user@-x@host"):
    try:
        gateway_args(route, "ssh")
    except ValueError:
        continue
    raise AssertionError(route)
config = subprocess.check_output(["ssh","-G","-F","/dev/null","-T","-J",chain,"--","demo@192.0.2.123"],text=True)
assert "proxyjump "+chain in config
# OpenSSH 10.3+ builds may reject a backslash in a command-line login.
# Use the same literal User directives as domain.rs, without loading real profiles.
users={"one":r"CORP\Alice","two":r"LAB\Bob","last":r"DEV\Chris"}
with tempfile.TemporaryDirectory() as work:
    config_file=pathlib.Path(work)/"ssh_config"
    config_file.write_text("".join(f"Host {host}\n    User {user}\n" for host,user in users.items()))
    gateway_args.__globals__["CONFIG"]=str(config_file)
    try:
        gateway,argv=gateway_args("one,two,last:2222","ssh")
        assert gateway=="last"
        assert argv[-6:]==["-J","one,two","-F",str(config_file),"-p","2222"]
        for host,user in users.items():
            args=argv[1:] if host==gateway else ["-F",str(config_file)]
            cfg=subprocess.check_output(["ssh","-G","-T",*args,"--",host],text=True)
            assert "user "+user in cfg.splitlines(),(host,user)
            if host==gateway:
                assert "proxyjump one,two" in cfg.splitlines()
                assert "port 2222" in cfg.splitlines()
    finally:
        gateway_args.__globals__["CONFIG"]=None
script = (src/"monitor.sh").read_text()
for mask in (63, 1):
    with tempfile.TemporaryDirectory() as work:
        cmd = "sh -c " + shlex.quote(script) + " termforge 2 " + str(mask)
        proc = subprocess.Popen(["/bin/sh","-c",cmd],cwd=work,stdout=subprocess.PIPE,start_new_session=True)
        try:
            assert select.select([proc.stdout],[],[],10)[0], "collector timed out"
            fields = proc.stdout.readline().decode(errors="replace").rstrip("\n").split("\t")
            assert len(fields)==8 and fields[0]=="TF18" and fields[2].startswith("CPU ")
            if mask==1:
                assert fields[3:]==["-"]*5
            else:
                for value, prefix in zip(fields[3:],["RAM ","Down ","Uptime ","Users "]):
                    assert value.startswith(prefix)
                assert "%" in fields[7]
            assert not os.listdir(work)
        finally:
            try: os.killpg(proc.pid, signal.SIGTERM)
            except ProcessLookupError: pass
            proc.wait(timeout=3)
print("SSH and RDP jump route checks and Linux monitoring filters passed.")

# OpenSSH config expansion only. No network or SSH server required.
def effective(args):
    result = subprocess.check_output(["ssh","-G","-F","/dev/null","-T",*args,"--","demo@host.invalid"],text=True)
    return dict(line.split(" ",1) for line in result.splitlines() if " " in line)
path="/tmp/tf-placeholder/s"
master=effective(["-o","ControlMaster=yes","-o","ControlPath="+path,"-o","ControlPersist=1s",
                  "-o","ControlMaster=no","-o","ControlPath=none","-J",chain])
assert master["controlmaster"] in ("true","yes") and master["controlpath"]==path
assert master["proxyjump"]==chain and master["controlpersist"]=="1"
monitor=effective(["-S",path,"-o","ControlMaster=no","-o","BatchMode=yes","-o","ProxyCommand=/usr/bin/false"])
assert monitor["controlpath"]==path and monitor["proxycommand"]=="/usr/bin/false"
assert monitor["batchmode"] in ("true","yes")
print("OpenSSH private socket and monitor fallback configuration passed.")

# Mount names with spaces, and what the script starts for each sample.
table="""Filesystem 1024-blocks Used Available Capacity Mounted on
/dev/sda1 100 10 90 10% /media/Data Disk
/dev/sdb1 100 80 20 80% /media/Data  Archive
//nas/my share 100 5 95 5% /mnt/100% full
/dev/sdc1 100 50 50 50% /
"""
import shutil, time
versions={name:command for name,command in (("mawk","mawk"),("gawk","gawk"),("busybox","busybox awk"),("original-awk","original-awk"),("awk","awk"))
          if shutil.which(name)}
for name,command in versions.items():
    with tempfile.TemporaryDirectory() as work:
        work=pathlib.Path(work)
        (work/"table").write_text(table)
        real=shutil.which(command.split()[0])+command[len(command.split()[0]):]
        for tool,body in (("df",f"cat {work}/table"),("who","printf 'ann pts/0\\nbob pts/1\\nann pts/2\\n'"),
                          ("sleep",f"echo x >> {work}/sleeps; exec /bin/sleep 0.05"),("awk",f'exec {real} "$@"')):
            (work/tool).write_text(f"#!/bin/sh\n[ {tool} = awk ] || echo {tool} >> {work}/started\n{body}\n")
            (work/tool).chmod(0o755)
        proc=subprocess.Popen(["/bin/sh",src/"monitor.sh","2","63"],stdout=subprocess.PIPE,env=dict(os.environ,PATH=f"{work}:"+os.environ["PATH"]))
        rows=[proc.stdout.readline().decode().rstrip("\n").split("\t") for _ in range(11)]
        proc.kill()
        proc.wait()
        assert all(r[7]=="/media/Data Disk 10%  /media/Data  Archive 80%  /mnt/100% full 5%  / 50%  " and r[6]=="Users ann bob" for r in rows),(name,rows)
        started=(work/"started").read_text().split()
        # Eleven samples: one process each to wait, and three times users and disks.
        assert started.count("df")==started.count("who")==3 and 11<=started.count("sleep")<=12 and len(set(started))==3,(name,started)
print("Disk names with spaces and few processes passed with "+", ".join(versions)+".")

# FreeRDP remembers a certificate by address and port. A tunnel keeps its port.
import socket
tunnel=runpy.run_path(str(src/"tunnel.py"))
local_port,ports=tunnel["local_port"],tunnel["PORTS"]
first=local_port("gw","desk","3389")
assert first==local_port("gw","desk","3389") and first in ports
assert len({local_port("gw",f"desk{n}","3389") for n in range(40)})>30
with socket.socket() as busy:
    busy.bind(("127.0.0.1",first))
    busy.listen()
    second=local_port("gw","desk","3389")
    assert second in ports and second!=first==local_port.__globals__["PORTS"].start+(first-ports.start)
assert local_port("gw","desk","3389")==first
print("Tunnels keep their local port.")
