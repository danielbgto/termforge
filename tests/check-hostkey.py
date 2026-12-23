"""Optional local integration test. No network, user keys or installed host config."""
import os, pathlib, shutil, subprocess, tempfile
if not pathlib.Path('/usr/sbin/sshd').exists() or not shutil.which("ssh-keygen") or os.getuid()==0:
    print('Local host-key test requires sshd and a non-root account. Skipped.')
    raise SystemExit
with tempfile.TemporaryDirectory() as tmp:
    root = pathlib.Path(tmp)
    for n in ('one','two'):
        subprocess.run(['ssh-keygen','-q','-t','ed25519','-N','','-f',str(root/n)],check=True)
    ask = root/'ask'
    ask.write_text("""#!/bin/sh
printf '%s\\n' "$1" >> "$LAB/prompts"
[ "$ANSWER" = accept ] || exit 1
printf '%s\\n' "$1" | sed -n '2s/.* is:* \\(SHA256:[a-zA-Z0-9+\\/]*\\)\\.*$/\\1/p'
""")
    ask.chmod(0o700)
    prompts, known = root/'prompts',root/'known'
    client=root/'client'
    def check(key, answer):
        (root/'config').write_text(f'HostKey {root/key}\nUsePAM no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\nPubkeyAuthentication no\n')
        p=subprocess.run(['ssh','-F',str(client),'-o','ProxyCommand=/usr/sbin/sshd -i -f "$LAB/config" -e',
            '-o',f'UserKnownHostsFile={known}','-o','GlobalKnownHostsFile=/dev/null',
            '-o','FingerprintHash=sha256','-o','PreferredAuthentications=none',
            'lab.invalid','true'],env=dict(os.environ,LAB=tmp,ANSWER=answer,SSH_ASKPASS=str(ask),
            SSH_ASKPASS_REQUIRE='force',LC_ALL='C'),stdin=subprocess.DEVNULL,capture_output=True,timeout=10)
        return p.stderr
    client.write_text("Host lab.invalid\n    StrictHostKeyChecking yes\n")
    strict=check('one','accept')
    assert b'Host key verification failed' in strict and not prompts.exists() and not known.exists(), strict
    client.write_text("")
    rejected=check('one','cancel')
    assert b'Host key verification failed' in rejected and not known.exists(), rejected
    accepted=check('one','accept')
    assert b'Permanently added' in accepted, accepted
    assert (root/'one.pub').read_bytes().split()[1] in known.read_bytes()
    previous=prompts.read_bytes(),known.read_bytes()
    assert b'Permission denied' in check('one','cancel')
    assert b'REMOTE HOST IDENTIFICATION HAS CHANGED' in check('two','accept')
    assert previous==(prompts.read_bytes(),known.read_bytes())
    print('OpenSSH strict refusal, default first use, cancellation, remembered key and changed key passed.')
