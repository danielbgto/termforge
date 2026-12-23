"""Preview and import real Ásbrú switch patterns without any network connections."""
import json, sqlite3, subprocess, sys, tempfile
from pathlib import Path
root=Path(__file__).resolve().parents[1]
src=(root/'src/asbru.py').read_text()
schema=(root/'src/store.rs').read_text().split('execute_batch("')[1].split('")')[0]
with tempfile.TemporaryDirectory() as work:
    y=Path(work)/'export.yml'
    y.write_text(r"""environments:
  a: {name: Desk, method: RDP (xfreerdp), ip: desk, user: alice, options: ' /bpp:24 +compression /size:99% /d:TEAM +clipboard /dynamic-resolution +fonts /sec:tls'}
  b: {name: Private, method: RDP (xfreerdp), ip: test, user: bob, options: '/bpp:32 /admin /sound:sys:alsa /p:dummy-secret'}
  c: {name: Fixed, method: RDP (xfreerdp), ip: lab, user: eve, options: '/size:1440x900 /kbd:0x409 /shell:C:\Apps\my tool.exe /drive:Work,/tmp/Work%20Files /tls-seclevel:2'}
  d: {name: Full, method: RDP (xfreerdp), ip: full, user: joe, options: '/f -fast-path -sec-nla /rfx /nsc'}
  e: {name: Basic, method: RDP (xfreerdp), ip: basic, user: john, options: '/bpp:24 +compression'}
""")
    for mode in ('native','convert'):
        db=Path(work)/mode
        c=sqlite3.connect(db)
        c.executescript(schema)
        def run(selection=None):
            p=subprocess.run([sys.executable,'-I','-c',src,'preview' if selection is None else 'import',db,y,mode],
                             input=selection,capture_output=True,text=True)
            assert p.returncode==0,(p.stdout,p.stderr)
            assert 'dummy-secret' not in p.stdout+p.stderr
            return p.stdout
        preview=run()
        assert 'embedded desktop' in preview and '99%' in preview and 'unsupported options omitted' in preview,preview
        header,*rows=preview.splitlines()
        run(header.split()[1]+' '+' '.join(row.split('\t')[1] for row in rows))
        saved={name:json.loads(s) for name,s in c.execute('SELECT name,settings FROM items JOIN profiles ON item=id')}
        assert len(saved)==5,saved
        assert c.execute("SELECT rdp_login FROM routes JOIN items ON item=id WHERE name='Desk'").fetchone()==(r'TEAM\alice',)
        p=saved['Desk'];o=p['rdp_options']
        assert p['display']==7 and p['clipboard'] and o['percent']==99 and o['fonts'] and o['compress'] and o['dynamic']
        assert o['extra']=='/sec:tls' and o['review'] and o['bpp']==24
        p=saved['Private']
        assert p['display']==8 and p['admin'] and p['sound'] and p['rdp_options']['review']
        p=saved['Fixed'];o=p['rdp_options']
        assert p['display']==6 and (o['width'],o['height'])==(1440,900) and o['layout']=='0x409'
        assert o['shell']==r'C:\Apps\my tool.exe' and o['drives']==[['Work','/tmp/Work Files']] and o['tls']==2 and o['review']
        assert saved['Full']['display']==2 and saved['Full']['rdp_options']['no_nla']
        assert saved['Basic']['display']==8 and not saved['Basic']['rdp_options'].get('review')
        assert b'dummy-secret' not in db.read_bytes()
        assert 'Existing name' in run()
        c.close()
print('Ásbrú RDP preview, profile import and duplicate protection passed.')
