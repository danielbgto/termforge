"""One supervisor per Files tab. Pipe EOF also covers abrupt application exit."""
import os
import select
import subprocess
import sys

def mounted(path):
    with open('/proc/self/mountinfo',encoding='utf-8',errors='replace') as table:
        for line in table:
            head,_,tail=line.partition(' - ')
            if tail.startswith(('fuse.termforge ','fuse.sshfs ')):
                target=head.split()[4].replace(r'\040',' ').replace(r'\134','\\')
                if target==path:
                    return True
    return False

def run(args):
    path=args[-1]
    poll=select.poll()
    poll.register(0,select.POLLIN|select.POLLHUP|select.POLLERR)
    child=subprocess.Popen(args,stdin=subprocess.DEVNULL)
    # The end of either side wakes this up. Look regularly only on old kernels.
    wait=None
    try:
        poll.register(os.pidfd_open(child.pid),select.POLLIN)
    except (AttributeError,OSError):
        wait=200
    try:
        while child.poll() is None:
            if any(fd==0 for fd,_ in poll.poll(wait)):
                break
        return child.returncode or 0
    finally:
        if mounted(path):
            subprocess.run(['fusermount3','-uz',path],stdin=subprocess.DEVNULL)
        if child.poll() is None:
            child.terminate()
            try:
                child.wait(timeout=2)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()
        if mounted(path):
            subprocess.run(['fusermount3','-uz',path],stdin=subprocess.DEVNULL)
        if not mounted(path):
            try:
                os.rmdir(path)
            except OSError:
                pass

if __name__=='__main__':
    sys.exit(run(sys.argv[1:]))
