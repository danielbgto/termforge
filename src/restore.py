"""TermForge portable SQLite import. Invoked in isolated Python, no shell."""
from pathlib import Path
import hashlib, json, os, sqlite3, sys, tempfile

TABLES = {
    'items':'id,parent,name,target,port,favorite',
    'profiles':'item,settings', 'routes':'item,rdp_login,jump',
    'login_options':'item,key_id,independent', 'session_zoom':'name,item,percent',
    'preferences':'key,value', 'appearance':'key,value', 'shortcuts':'action,accelerator'
}
GLOBAL = ('preferences','appearance','shortcuts')

def require(ok, msg='Invalid TermForge backup. Choose a database exported from TermForge.'):
    if not ok:
        raise ValueError(msg)

def read(db):
    db.execute('PRAGMA trusted_schema=OFF')
    require(db.execute('PRAGMA user_version').fetchone()[0] in (0,1),'Unsupported TermForge database version.')
    names = {r[1] for r in db.execute('PRAGMA main.table_list') if r[2]=='table'}
    require(names.issuperset(TABLES))
    data = {}
    for table,cols in TABLES.items():
        data[table] = db.execute(f'SELECT {cols} FROM main.{table} ORDER BY 1').fetchall()
    data['clusters']=db.execute('SELECT id,name FROM main.clusters ORDER BY id').fetchall() if 'clusters' in names else []
    data['members']=db.execute('SELECT cluster,item FROM main.cluster_members ORDER BY cluster,item').fetchall() if 'cluster_members' in names else []
    return data

def structure(data):
    items = {r[0]:r for r in data['items']}
    require(len(items)==len(data['items']))
    paths = {}
    for key in items:
        chain, node = [],key
        while node is not None and node not in paths:
            require(node in items and len(chain)<128, 'Invalid folder hierarchy or nesting exceeds 128 levels.')
            chain.append(node)
            node = items[node][1]
            require(node is None or (node in items and items[node][3] is None))
        for i in reversed(chain):
            paths[i] = paths.get(items[i][1],())+(items[i][2],)
    routes = {k:(u,j) for k,u,j in data['routes']}
    result = []
    for row in sorted(items.values(),key=lambda r:len(paths[r[0]])):
        key,parent,name,target,port,fav = row
        user,jump = routes.get(key,(None,''))
        signature = (paths[key],target,port,user,jump)
        result.append((row,signature))
    return result

def plain(settings):
    """A profile without what a backup never carries over, to compare two of them."""
    try: obj=json.loads(settings)
    except ValueError: return None
    if not isinstance(obj,dict): return None
    def clean(d): return {k:clean(v) if isinstance(v,dict) else v for k,v in d.items()
                          if k not in ('hop_keys','startup','review') and v not in (None,False,'',0,[],{})}
    return {k:v for k,v in clean(obj).items() if v!={}}

def twins(rows,data):
    """Rows by address. Several connections can share folder, name, address and login."""
    settings=dict(data['profiles'])
    out={}
    for row,sig in rows:
        out.setdefault(sig,[]).append((row[0],plain(settings.get(row[0],'{}'))))
    return out

def counterpart(sig,ident,incoming,existing):
    """The saved row for an incoming one. None if it is not clear which one it is."""
    saved=existing[sig]
    if sig[1] is None: return saved[-1][0]
    mine=dict(incoming[sig])[ident]
    same=[i for i,p in saved if p==mine]
    if same: return same[0]
    # A single connection may have been edited since the backup. It is still the one.
    alike=all(p==mine for _,p in incoming[sig])
    return saved[0][0] if len(saved)==1 and alike else None

def validate(data):
    ids=set()
    for i,p,n,t,port,f in data['items']:
        require(isinstance(i,int) and i>0 and (p is None or isinstance(p,int)))
        require(isinstance(n,str) and n.strip() and f in (0,1))
        require(port is None or isinstance(port,int) and 1<=port<=65535)
        if t is not None:
            require(isinstance(t,str) and t and not t.startswith('asbru:'))
            ids.add(i)
    clusters=set()
    for key,name in data['clusters']:
        require(isinstance(key,int) and key>0 and key not in clusters)
        require(isinstance(name,str) and name.isprintable() and name.strip() and len(name)<=100)
        clusters.add(key)
    for key,item in data['members']:
        require(key in clusters and item in ids)
    for table in ('routes','login_options','profiles'):
        keys=[r[0] for r in data[table]]
        require(len(set(keys))==len(keys) and ids.issuperset(keys))
    for k,u,j in data['routes']:
        require((u is None or isinstance(u,str)) and isinstance(j,str))
    for k,key,independent in data['login_options']:
        require(independent in (0,1))
    for table in GLOBAL:
        for key,v in data[table]:
            require(isinstance(key,str) and (isinstance(v,int) and -2147483648<=v<=2147483647
                    if table=='preferences' else isinstance(v,str)))
    for n,i,z in data['session_zoom']:
        require(isinstance(z,int) and 50<=z<=300 and (i in ids or i is None))
    for rows in data.values():
        for row in rows:
            require(all(not isinstance(x,str) or ('\0' not in x and len(x)<=65536) for x in row))

def snapshot(path):
    fd,name=tempfile.mkstemp(prefix='before-restore-',suffix='.sqlite3',dir=path.parent)
    os.close(fd)
    try:
        from contextlib import closing
        with closing(sqlite3.connect(path.as_uri()+'?mode=ro',uri=True)) as src, closing(sqlite3.connect(name)) as dest:
            src.backup(dest)
            require(dest.execute('PRAGMA integrity_check').fetchall()==[('ok',)],'Backup verification failed.')
        return name
    except Exception:
        os.unlink(name)
        raise

def process(path,source,request):
    path,source=path.resolve(),source.resolve()
    require(source.is_file() and not source.samefile(path),'Choose an exported file, not the active database.')
    require(source.stat().st_size>0,'Choose a TermForge export. This file is empty.')
    require(source.stat().st_size<=64*1024*1024,'Backup exceeds 64 MiB.')
    src=sqlite3.connect(':memory:')
    try:
        src.deserialize(source.read_bytes())
        src.execute('PRAGMA query_only=ON')
        data=read(src)
    finally:
        src.close()
    validate(data)
    db=sqlite3.connect(path.as_uri()+'?mode=rw',uri=True,timeout=4)
    try:
        db.execute('PRAGMA foreign_keys=ON')
        db.execute('BEGIN IMMEDIATE' if request else 'BEGIN')
        live=read(db)
        token=hashlib.sha256(json.dumps([data,live],separators=(',',':')).encode()).hexdigest()
        existing=twins(structure(live),live)
        incoming=structure(data)
        group=twins(incoming,data)
        profiles={}
        for i,s in data['profiles']:
            obj=json.loads(s)
            require(isinstance(obj,dict))
            obj.pop('hop_keys',None)
            obj['startup']=False
            opts=obj.get('rdp_options',{})
            require(isinstance(opts,dict))
            if any(opts.get(k) for k in ('no_auth','no_tls','no_rdp','no_nla','ignore_cert','drives','shell','extra')) or opts.get('tls') is not None:
                opts['review']=True
            profiles[i]=json.dumps(obj,allow_nan=False)
        settings=[f'{table} · {k} = {v}' for table in GLOBAL for k,v in data[table]]
        for n,i,z in data['session_zoom']:
            if n=='local' and i is None: settings.append(f'Local zoom · {z}%')
        lines,checks=[],[]
        for row,sig in incoming:
            i,p,name,target,port,fav=row
            parts,_,_,user,jump=sig
            kind='Folder' if target is None else 'Local' if target=='local-shell:' else 'SMB' if target.startswith('smb://') else 'VNC' if target.startswith('vnc:') else 'Web' if target.startswith('web:') else 'Command' if target.startswith('cmd:') else 'RDP' if user is not None else 'SSH'
            desc=' / '.join(parts)
            if target:
                checks.append([target,port,user,jump,profiles.get(i,'{}')])
                if kind=='SMB': desc+='  ·  '+target
                if kind=='VNC': desc+=f'  ·  {target[4:]}:{port or 5900}'
                if kind=='Web': desc+='  ·  '+target[4:]
                if kind=='RDP' and json.loads(profiles.get(i,'{}')).get('rdp_options',{}).get('review'):
                    desc+='  ·  Review options in F2 before first use'
                if kind in ('SSH','RDP'):
                    desc+='  ·  '+((user+'@') if user else '')+target+(f':{port}' if port else '')+(' via '+jump if jump else '')
            lines.append([kind+'   '+desc,sig in existing])
        if not request:
            return dict(token=token,lines=lines,settings=settings,checks=checks,
                        count=len(live['items']))
        require(request.get('token')==token,'Backup or current data changed. Close this preview and reopen the backup.')
        sessions,global_opts,replace=[request.get(k) is True for k in ('sessions','settings','replace')]
        require((sessions or global_opts) and (not sessions or incoming) and (not global_opts or settings))
        require(not replace or (sessions and request.get('confirmed') is True),'Confirm replacement first.')
        backup=snapshot(path)
        added=skipped=unclear=0
        if sessions:
            if replace:
                db.execute('DELETE FROM clusters')
                db.execute('UPDATE items SET parent=NULL')
                db.execute('DELETE FROM items')
                existing.clear()
            mapping={}
            for row,sig in incoming:
                i,parent,name,target,port,fav=row
                if sig in existing:
                    if target is not None: skipped+=1
                    mapping[i]=counterpart(sig,i,group,existing)
                    continue
                new=db.execute('INSERT INTO items(parent,name,target,port,favorite) VALUES(?,?,?,?,?)',
                    (mapping[parent] if parent is not None else None,name,target,port,fav)).lastrowid
                mapping[i]=new
                if target is None: continue
                added+=1
                db.execute('INSERT INTO routes VALUES(?,?,?)',(new,sig[3],sig[4]))
                db.execute('INSERT INTO profiles VALUES(?,?)',(new,profiles.get(i,'{}')))
            # Keep same-name local clusters unchanged on merge.
            cluster_map={}
            for key,name in data['clusters']:
                if not db.execute("SELECT id FROM clusters WHERE name=?",(name,)).fetchone():
                    cluster_map[key]=db.execute("INSERT INTO clusters(name) VALUES(?)",(name,)).lastrowid
            for key,item in data['members']:
                if key in cluster_map and mapping[item] is None: unclear+=1
                elif key in cluster_map:
                    # Two saved copies of one connection can map to the same row.
                    db.execute("INSERT OR IGNORE INTO cluster_members VALUES(?,?)",(cluster_map[key],mapping[item]))
            # Only newly inserted rows may receive options. Never rewrite a merged profile.
            fresh={row[0]:mapping[row[0]] for row,sig in incoming if sig not in existing and row[3] is not None}
            for i,_,ind in data['login_options']:
                if i in fresh: db.execute("INSERT INTO login_options VALUES(?,'',?)",(fresh[i],ind))
            for _,i,z in data['session_zoom']:
                if i in fresh: db.execute('INSERT INTO session_zoom VALUES(?,?,?)',(f'item-{fresh[i]}',fresh[i],z))
        if global_opts:
            for table in GLOBAL:
                db.executemany(f'INSERT OR REPLACE INTO {table} VALUES(?,?)',data[table])
            for n,i,z in data['session_zoom']:
                if n=='local' and i is None: db.execute("INSERT OR REPLACE INTO session_zoom VALUES('local',NULL,?)",(z,))
        require(not db.execute('PRAGMA foreign_key_check').fetchone(),'Integrity check failed. Import rolled back.')
        db.commit()
        return dict(backup=backup,added=added,skipped=skipped,unclear=unclear)
    finally:
        db.close()

if __name__=='__main__':
    try:
        arg=json.load(sys.stdin)
        print(json.dumps(process(Path(sys.argv[1]),Path(sys.argv[2]),arg)))
    except (ValueError,TypeError,KeyError,AttributeError,RecursionError) as e:
        print(str(e) if type(e) is ValueError and str(e).startswith(('Choose ','Invalid ','Confirm ','Backup ','Integrity ')) else 'Invalid TermForge backup.')
        sys.exit(1)
    except (OSError,sqlite3.Error):
        print('Cannot read this database or save a verified backup. Check the file, permissions, free space and other running instances.')
        sys.exit(1)
