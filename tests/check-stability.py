"""Offline regression checks for 0.27. No user database or live SSH login."""
from pathlib import Path
import tempfile, sqlite3, os, subprocess, sys, shutil, re, time
root=Path(__file__).resolve().parents[1]
src=root/'src'
store=(src/'store.rs').read_text()
schema=store.split('execute_batch("')[1].split('")')[0]
with tempfile.TemporaryDirectory() as work:
    folder=Path(work)
    # Verify lookup fields using the installed OpenSSH, without making a connection.
    config=folder/'config'
    config.write_text('Host demo\n HostName box.invalid\n HostKeyAlias alias.invalid\n User example\n Port 2222\n KbdInteractiveAuthentication yes\n PasswordAuthentication no\n')
    opts=subprocess.check_output(['ssh','-G','-T','-F',config,'demo'],text=True).splitlines()
    assert {'hostkeyalias alias.invalid','hostname box.invalid','user example','port 2222'}<=set(opts)
    assert any(line in opts for line in ['kbdinteractiveauthentication yes','kbdinteractiveauthentication true'])
    assert 'KbdInteractiveAuthentication=no' not in (src/'session.rs').read_text()
    # Exercise the migration SQL against a legacy database including a live WAL.
    db=sqlite3.connect(folder/'live')
    db.execute('pragma journal_mode=WAL')
    db.executescript(schema)
    db.executescript("""INSERT INTO items(id,name) VALUES(1,'lab');
      INSERT INTO folded_folders VALUES(1); INSERT INTO clusters VALUES(1,'demo');
      INSERT INTO preferences VALUES('sidebar',265);""")
    backup=folder/'before.sqlite3'
    backup.touch(mode=0o600)
    db.execute('VACUUM INTO ?1',(str(backup),))
    with sqlite3.connect(backup) as copy:
        assert copy.execute('SELECT name FROM items').fetchone()==('lab',)
        assert copy.execute('PRAGMA user_version').fetchone()==(0,)
        assert copy.execute('PRAGMA integrity_check').fetchone()==('ok',)
    db.executescript('BEGIN;'+schema+'PRAGMA user_version=1;ROLLBACK;')
    assert db.execute('PRAGMA user_version').fetchone()==(0,)
    db.executescript('BEGIN;'+schema+'PRAGMA user_version=1;COMMIT;')
    assert db.execute('PRAGMA user_version').fetchone()==(1,)
    assert db.execute('SELECT * FROM folded_folders').fetchall()==[(1,)]
    assert not db.execute('PRAGMA foreign_key_check').fetchall()
    width_sql=re.search(r'"(INSERT INTO preferences\(key,value\) VALUES\(\'sidebar\'.*?)"',(src/'main.rs').read_text(),re.S)[1]
    before=db.total_changes
    for value in (265,400,400):
        db.execute(width_sql,(value,))
    assert db.total_changes==before+1
    db.close()
    # Test the release gate with synthetic lockfiles.
    packaging=folder/'packaging'
    packaging.mkdir()
    verifier=packaging/'verify-lock.py'
    shutil.copyfile(root/'packaging/verify-lock.py',verifier)
    for version,ok in [('0.38.2',False),('0.39.0',True),('0.39.1',True)]:
        (folder/'Cargo.lock').write_text(f'[[package]]\nname="libsqlite3-sys"\nversion="{version}"\n')
        check=subprocess.run([sys.executable,'-I',verifier],capture_output=True)
        assert (check.returncode==0)==ok
    # Feed the production sampler a bond and its slaves, bridge, veth and loopback.
    (folder/'ip').write_text('#!/bin/sh\ncase "$*" in *"route get"*) echo "peer dev lo";; *) echo "default dev docker0 metric 200"; echo "default dev bond0 metric 5";; esac\n')
    (folder/'ip').chmod(0o700)
    for nic in ('eno1','eno2'):
        (folder/'net'/nic/'device').mkdir(parents=True)
    # The program that waits between two samples moves all counters on, by one second.
    nics=[('lo',555),('eno1',30),('eno2',70),('bond0',100),('docker0',101),('veth0',100)]
    counters=lambda k:''.join(f'{name}: {5+k*(n<<20)} 0 0 0 0 0 0 0 {7+k*(2*n<<20)} 0 0 0 0 0 0 0\n' for name,n in nics)
    (folder/'later').write_text(counters(1))
    (folder/'sleep').write_text(f'#!/bin/sh\ncp {work}/later "$RUN/dev"\necho "11.00 1" > "$RUN/uptime"\nexec /bin/sleep 0.1\n')
    (folder/'sleep').chmod(0o700)
    for mode,name,n,used in [(0,'-',100,'bond0'),(1,'-',100,'eno1 eno2'),(2,'eno1',30,'eno1'),(2,'missing',0,'missing'),(3,'-',401,'ALL'),(4,'-',555,'lo')]:
        run=Path(tempfile.mkdtemp(dir=folder))
        (run/'dev').write_text(counters(0))
        (run/'uptime').write_text('10.00 1\n')
        script=(src/'monitor.sh').read_text()
        for path,copy in (('/proc/net/dev',run/'dev'),('/sys/class/net',folder/'net'),('/proc/uptime',run/'uptime')):
            assert path in script
            script=script.replace(path,str(copy))
        env=dict(os.environ,RUN=str(run),PATH=work+':'+os.environ['PATH'],SSH_CONNECTION='192.0.2.1 12 192.0.2.2 22')
        sampler=subprocess.Popen(['sh','-c',script,'test','2','4',str(mode),name],env=env,text=True,stdout=subprocess.PIPE)
        try:
            shown=sampler.stdout.readline().split('\t')[4]
        finally:
            sampler.kill()
            sampler.wait()
        assert shown==(f'Down {n:.2f}  Up {2*n:.2f} MiB/s' if n else 'Down —  Up —')+' · '+used,(mode,name,shown)
    # A leftover stub may still write.
    time.sleep(0.3)
print('SSH alias, WAL snapshot, schema rollback, width SQL, SQLite release gate and network selection passed.')
