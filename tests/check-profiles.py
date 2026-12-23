"""No network connections or real credentials."""
import os,runpy,subprocess,tempfile
from pathlib import Path
from unittest.mock import patch
root=Path(__file__).resolve().parents[1]
api=runpy.run_path(str(root/'src/asbru.py'))
row=dict(method="SSH",ip="192.0.2.1 | /home/test/.local/bin/ct",user="demo",port="22")
assert api['resolve'](row,{})[0][:2]==('demo@192.0.2.1',22)
for bad in ['ct ; other','/tmp/ct','ct | more','ct --flag']:
    try: api['resolve'](dict(row,ip='lab | '+bad),{})
    except ValueError: pass
    else: raise AssertionError('unexpected pipeline accepted')
rdp=runpy.run_path(str(root/'src/tunnel.py'))
with tempfile.TemporaryDirectory() as work:
    stub=Path(work)/'desktop'
    stub.write_text(r'''#!/usr/bin/python3 -I
import os,sys
assert len(sys.argv)==2 and sys.argv[1].startswith("/args-from:fd:")
with os.fdopen(int(sys.argv[1].split(":")[-1]),"rb") as f:
    assert f.read().splitlines()==[b"/v:demo:3389",b"/u:user",b"/f",b"/p:synthetic test"]
''')
    stub.chmod(0o700)
    with patch('subprocess.run',return_value=subprocess.CompletedProcess([],0,b'synthetic test')) as lookup:
        assert rdp['protected']('ref','user','','demo','3389',str(stub),'/u:user','/f')==0
        assert lookup.call_args.args[0][-4:]==['login','rdp:user@demo','port','3389']
print("Legacy ct suffix and RDP password pipe passed with a substitute client.")
