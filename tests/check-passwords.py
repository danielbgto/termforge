"""Use production SQL against disposable references. No desktop wallet access."""
from pathlib import Path
import json,re,sqlite3
root=Path(__file__).resolve().parents[1]
src=(root/'src/passwords.rs').read_text()
store=(root/'src/store.rs').read_text()
db=sqlite3.connect(':memory:')
db.executescript(store.split('execute_batch("')[1].split('")')[0])
db.executescript(src.split('db.execute_batch(r#"')[1].split('"#')[0])
update_hop,update_dest=re.findall(r'tx.execute\("(UPDATE [^"]+)"',src)
query=store.split('db.prepare("')[1].split('")')[0]
def links():
    values=[]
    for row in db.execute(query):
        if row[6]: values.append(row[6])
        values.extend(json.loads(row[10]).get("hop_keys",{}).values())
    return sorted(values)
assert links()==['second','shared','shared','win']
profile=json.loads(db.execute('SELECT settings FROM profiles WHERE item=1').fetchone()[0])
profile['hop_keys']['gw']='new'
with db:
    assert db.execute(update_hop,(json.dumps(profile),1)).rowcount==1
    assert db.execute(update_dest,('new-win',1,'win')).rowcount==1
    assert db.execute(update_dest,('',1,'win')).rowcount==0
assert links()==['new','new-win','second','shared']
with db:
    del profile['hop_keys']['gw']
    db.execute(update_hop,(json.dumps(profile),1))
    db.execute(update_dest,('',1,'new-win'))
assert links()==['second','shared']
assert json.loads(db.execute('SELECT settings FROM profiles WHERE item=1').fetchone()[0])['interval']==8
assert db.execute('SELECT count(*) FROM items').fetchone()==(2,)
assert db.execute('SELECT jump FROM routes WHERE item=1').fetchone()==('gw,gw2',)
assert not any(op in src for op in ('GetSecret','secret-tool','"lookup"','"Unlock"'))
print('Password manager database checks passed with synthetic SSH, RDP and jump references.')
