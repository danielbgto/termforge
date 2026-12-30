"""One dedicated OpenSSH process per RDP tab. Run inside VTE for SSH prompts."""
import hashlib
import os
import signal
import socket
import subprocess
import sys
import select
import time


def stop(child):
    if child is not None and child.poll() is None:
        child.terminate()
        try:
            child.wait(timeout=3)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()

def start_desktop(client, args, secret=None):
    env=os.environ.copy()
    prefix=[client] if NATIVE_VIEW is None else [client,"--native-rdp",NATIVE_VIEW]
    if secret is None:
        return subprocess.Popen([*prefix,*args],env=env)
    if any(any(c in arg for c in "\n\r\0") for arg in args):
        raise ValueError("Invalid FreeRDP argument")
    result=subprocess.run(["/usr/bin/secret-tool","lookup",*secret],stdout=subprocess.PIPE)
    password=result.stdout
    if result.returncode or not password or any(c in password for c in (b"\n",b"\r",b"\0")):
        raise RuntimeError("Cannot load RDP password. Unlock the desktop keyring or update this connection.")
    # FreeRDP 3 reads one argument per line. Keep stdin attached to VTE.
    read,write=os.pipe()
    try:
        proc=subprocess.Popen([*prefix,f"/args-from:fd:{read}"],pass_fds=(read,),env=env)
    except BaseException:
        os.close(write)
        raise
    finally:
        os.close(read)
    try:
        with os.fdopen(write,"wb") as stream:
            for arg in args:
                stream.write(arg.encode()+b"\n")
            stream.write(b"/p:"+password+b"\n")
    except BaseException:
        stop(proc)
        raise
    return proc

def protected(key,user,jump,host,port,client,*args):
    secret=("application","termforge","profile",key,"login",f"rdp:{user}@{host}","port",port)
    if jump:
        return run(jump,host,port,client,*args,secret=secret)
    dest=f"[{host}]" if ":" in host else host
    proc=start_desktop(client,[f"/v:{dest}:{port}",*args],secret)
    try:
        return proc.wait()
    finally:
        stop(proc)

CONFIG=None
# Below the ports that Linux gives to outgoing connections.
PORTS=range(28200,32200)
NATIVE_VIEW=None

def gateway_args(jump,ssh):
    import re
    chain=jump.split(",")
    for hop in chain:
        # Same as session.rs: a login can be user@domain or DOMAIN\\user.
        # OpenSSH takes the last @ as the start of the host.
        name=r"[a-zA-Z0-9_.][a-zA-Z0-9_.-]*"
        if not re.fullmatch(rf"(?:{name}(?:[@\\]{name})?@)?{name}(?::[0-9]{{1,5}})?",hop):
            raise ValueError("Invalid jump route")
        if ":" in hop and not 1 <= int(hop.split(":")[1]) <= 65535:
            raise ValueError("Invalid jump port")
    gateway,sep,gport=chain[-1].partition(":")
    base=[ssh,"-S","none","-o","ControlMaster=no"]
    if len(chain)>1:
        base.extend(["-J",",".join(chain[:-1])])
    if CONFIG:
        base.extend(["-F",CONFIG])
    if sep:
        base.extend(["-p",gport])
    return gateway,base

def local_port(jump,host,port):
    """The same free port for the same desktop each time, if possible.

    FreeRDP remembers a certificate by address and port. With another port for
    each connection it would ask again and again, also after a real change.
    """
    first=int.from_bytes(hashlib.sha256("\n".join((jump,host,str(port))).encode()).digest()[:4],"big")
    for n in range(20):
        port=PORTS.start+(first+n)%len(PORTS)
        with socket.socket() as sock:
            # As OpenSSH does: connections that just ended do not block the port.
            sock.setsockopt(socket.SOL_SOCKET,socket.SO_REUSEADDR,1)
            try:
                sock.bind(("127.0.0.1",port))
                sock.listen(1)
                return port
            except OSError:
                pass
    with socket.socket() as sock:
        sock.bind(("127.0.0.1",0))
        return sock.getsockname()[1]

def run(jump,host,port,client,*login,ssh="/usr/bin/ssh",secret=None):
    gateway,base=gateway_args(jump,ssh)
    dest=f"[{host}]" if ":" in host else host
    local=local_port(jump,host,port)
    forward=f"127.0.0.1:{local}:{dest}:{port}"
    master=desktop=None
    try:
        print("Opening SSH tunnel…",flush=True)
        # OpenSSH runs this fixed local marker after authentication and bind.
        # No profile values are interpolated into the local command.
        master=subprocess.Popen(base+["-N","-o","ControlPersist=no",
            "-o","ForkAfterAuthentication=no","-o","ExitOnForwardFailure=yes",
            "-o","PermitLocalCommand=yes","-o","LocalCommand=echo TERMFORGE_READY",
            "-L",forward,"--",gateway],stdout=subprocess.PIPE)
        if not select.select([master.stdout],[],[],180)[0]:
            raise RuntimeError("SSH authentication timed out")
        if master.stdout.readline().strip()!=b"TERMFORGE_READY":
            raise RuntimeError("SSH tunnel failed. Check gateway and forwarding permissions.")
        if master.poll() is not None:
            raise RuntimeError("SSH tunnel failed. Check gateway and forwarding permissions.")
        for name in ("TERMFORGE_KEY_ID","SSH_ASKPASS","SSH_ASKPASS_REQUIRE"):
            os.environ.pop(name,None)
        desktop=start_desktop(client,[f"/v:127.0.0.1:{local}",f"/server-name:{host}",*login],secret)
        while desktop.poll() is None:
            if master.poll() is not None:
                raise RuntimeError("SSH tunnel disconnected")
            time.sleep(.25)
        return desktop.returncode
    finally:
        stop(desktop)
        stop(master)
if __name__=="__main__":
    def interrupted(*_):
        raise SystemExit(130)
    for sig in (signal.SIGHUP,signal.SIGTERM,signal.SIGINT):
        signal.signal(sig,interrupted)
    try:
        if sys.argv[1]=="--native-view":
            NATIVE_VIEW=sys.argv[2]
            del sys.argv[1:3]
        if sys.argv[1]=="--config":
            CONFIG=sys.argv[2]
            del sys.argv[1:3]
        if sys.argv[1]=="--keyring":
            sys.exit(protected(*sys.argv[2:]))
        sys.exit(run(*sys.argv[1:]))
    except (OSError,ValueError,RuntimeError) as exc:
        sys.exit(str(exc))
