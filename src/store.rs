use rusqlite::{Connection, Result, params};
use crate::session::Remote;
use std::collections::HashSet;

#[derive(Clone, Debug)]
pub struct Item {
    pub id: i64,
    pub parent: Option<i64>,
    pub name: String,
    pub remote: Option<Remote>,
    pub favorite: bool,
}

fn schema(db: &Connection) -> Result<()> {
    db.execute_batch("PRAGMA foreign_keys=ON;
        CREATE TABLE IF NOT EXISTS items(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            parent INTEGER REFERENCES items(id) ON DELETE RESTRICT,
            name TEXT NOT NULL, target TEXT, port INTEGER,
            favorite INTEGER NOT NULL DEFAULT 0);
        CREATE TABLE IF NOT EXISTS folded_folders(
            item INTEGER PRIMARY KEY REFERENCES items(id) ON DELETE CASCADE);
        CREATE TABLE IF NOT EXISTS clusters(
            id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT UNIQUE COLLATE NOCASE NOT NULL CHECK(length(trim(name))>0));
        CREATE TABLE IF NOT EXISTS cluster_members(
            cluster INTEGER NOT NULL REFERENCES clusters(id) ON DELETE CASCADE,
            item INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE, PRIMARY KEY(cluster,item));
        CREATE TABLE IF NOT EXISTS login_options(
            item INTEGER PRIMARY KEY REFERENCES items(id) ON DELETE CASCADE,
            key_id TEXT NOT NULL, independent INTEGER NOT NULL);
        CREATE TABLE IF NOT EXISTS asbru_info(
            item INTEGER PRIMARY KEY REFERENCES items(id) ON DELETE CASCADE,
            description TEXT NOT NULL, key_path TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS routes(
            item INTEGER PRIMARY KEY REFERENCES items(id) ON DELETE CASCADE,
            rdp_login TEXT, jump TEXT NOT NULL DEFAULT '');
        CREATE TABLE IF NOT EXISTS appearance(key TEXT PRIMARY KEY, value TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS session_zoom(name TEXT PRIMARY KEY, item INTEGER REFERENCES items(id) ON DELETE CASCADE, percent INTEGER NOT NULL CHECK(percent BETWEEN 50 AND 300));
        CREATE TABLE IF NOT EXISTS profiles(item INTEGER PRIMARY KEY REFERENCES items(id) ON DELETE CASCADE, settings TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS shortcuts(action TEXT PRIMARY KEY, accelerator TEXT NOT NULL);
        CREATE TABLE IF NOT EXISTS preferences(key TEXT PRIMARY KEY, value INTEGER NOT NULL);")
}

const VERSION:i64=1;
fn revision(db:&Connection)->Result<i64>{
    db.query_row("PRAGMA user_version",[],|row|row.get(0))
}

// VACUUM INTO includes committed WAL data. A failed snapshot aborts startup.
pub fn open(path:&std::path::Path)->std::result::Result<Connection,Box<dyn std::error::Error>>{
    let db=Connection::open(path)?;
    let v=revision(&db)?;
    if !(0..=VERSION).contains(&v){
        return Err(format!("Unsupported database version {v}. This build supports up to {VERSION}.").into())
    }
    if v<VERSION && db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table')",[],|row|row.get::<_,bool>(0))? {
        let dir=path.parent().ok_or("Missing database folder")?;
        let file=tempfile::Builder::new().prefix(".before-schema-").tempfile_in(dir)?;
        db.execute("VACUUM INTO ?1",[file.path().to_str().ok_or("Invalid backup path")?])?;
        file.as_file().sync_all()?;
        // Equal snapshots share one backup. Never replace a different backup.
        let digest=snapshot_hash(file.path())?;
        let backup=dir.join(format!("before-schema-{v}-{digest}.sqlite3"));
        match file.persist_noclobber(&backup) {
            Ok(_)=>(),
            Err(e) if e.error.kind()==std::io::ErrorKind::AlreadyExists=>{
                if !backup.symlink_metadata()?.is_file() || snapshot_hash(&backup)?!=digest {
                    return Err(format!("Check damaged or unexpected backup at {}",backup.display()).into())
                }
            }
            Err(e)=>return Err(e.error.into()),
        }
        if let Err(e)=init(&db){
            return Err(format!("Upgrade stopped. {e}\nBackup saved at {}",backup.display()).into())
        }
    } else {
        init(&db)?;
    }
    Ok(db)
}

fn snapshot_hash(path:&std::path::Path)->std::io::Result<String>{
    use sha2::{Digest,Sha256};
    use std::io::Read;
    let mut input=std::fs::File::open(path)?;
    let mut hash=Sha256::new();
    let mut buf=[0;65536];
    loop {
        let n=input.read(&mut buf)?;
        if n==0 {break}
        hash.update(&buf[..n]);
    }
    Ok(format!("{:x}",hash.finalize()))
}

pub fn init(db:&Connection)->Result<()> {
    db.execute_batch("PRAGMA foreign_keys=ON;")?;
    match revision(db)? {
        VERSION=>return Ok(()),
        0=>(),
        _=>return Err(rusqlite::Error::InvalidQuery),
    }
    let tx=db.unchecked_transaction()?;
    schema(&tx)?;
    tx.prepare("SELECT id,parent,name,target,port,favorite FROM items LIMIT 0")?;
    let integrity:String=tx.query_row("PRAGMA integrity_check",[],|r|r.get(0))?;
    if integrity!="ok" {
        return Err(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
            Some(format!("Database integrity check failed · {integrity}"))))
    }
    {
        let mut check=tx.prepare("PRAGMA foreign_key_check")?;
        let mut violations=check.query([])?;
        if let Some(row)=violations.next()? {
            let table:String=row.get(0)?;
            let id:Option<i64>=row.get(1)?;
            let parent:String=row.get(2)?;
            let location=id.map_or(table.clone(),|i|format!("{table} row {i}"));
            let reason=if table=="items" && parent=="items" {
                let folder:i64=tx.query_row("SELECT parent FROM items WHERE id=?1",[id],|r|r.get(0))?;
                format!("{location} references missing parent folder {folder}")
            } else {format!("{location} references a missing record in {parent}")};
            return Err(rusqlite::Error::SqliteFailure(
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CONSTRAINT_FOREIGNKEY),
                Some(format!("{reason}. Repair the link or restore a known-good database."))))
        }
    }
    tx.pragma_update(None,"user_version",VERSION)?;
    tx.commit()
}

#[test]
fn broken_folder_keeps_one_backup(){
    let dir=tempfile::tempdir().unwrap();
    let path=dir.path().join("live.db");
    let old=Connection::open(&path).unwrap();
    schema(&old).unwrap();
    old.execute_batch("PRAGMA foreign_keys=OFF; INSERT INTO items(parent,name) VALUES(99,'orphan');").unwrap();
    drop(old);
    for _ in 0..2 {
        let msg=open(&path).err().unwrap().to_string();
        assert!(msg.contains("missing parent folder 99"),"{msg}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(),2);
    }
    let old=Connection::open(&path).unwrap();
    assert_eq!(revision(&old).unwrap(),0);
    old.execute("UPDATE items SET name='changed'",[]).unwrap();
    drop(old);
    assert!(open(&path).is_err());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(),3);
}

#[test]
fn upgrade_database(){
    let dir=tempfile::tempdir().unwrap();
    let path=dir.path().join("live.db");
    let old=Connection::open(&path).unwrap();
    schema(&old).unwrap();
    old.execute("INSERT INTO items(name) VALUES('keep')",[]).unwrap();
    drop(old);
    let db=open(&path).unwrap();
    assert_eq!(revision(&db).unwrap(),1);
    assert_eq!(load(&db).unwrap()[0].name,"keep");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(),2);
    db.pragma_update(None,"user_version",99).unwrap();
    drop(db);
    assert!(open(&path).is_err());
    assert!(rusqlite::version_number()>=3_054_000);
}

pub fn load(db: &Connection) -> Result<Vec<Item>> {
    let mut stmt = db.prepare("SELECT id,parent,name,target,port,favorite,
        COALESCE(key_id,''),COALESCE(independent,0),rdp_login,COALESCE(jump,''),COALESCE(settings,'{}') FROM items
        LEFT JOIN profiles ON profiles.item=items.id
        LEFT JOIN routes ON routes.item=items.id
        LEFT JOIN login_options ON login_options.item=items.id
        ORDER BY target IS NOT NULL, name COLLATE NOCASE,id")?;
    let rows = stmt.query_map([], |row| {
        let target: Option<String> = row.get(3)?;
        let port: Option<u16> = row.get(4)?;
        let key:String=row.get(6)?;
        let independent:bool=row.get(7)?;
        let rdp:Option<String>=row.get(8)?;
        let jump:String=row.get(9)?;
        let profile=crate::session::Profile::decode(&row.get::<_,String>(10)?)
            .map_err(|e|rusqlite::Error::FromSqlConversionFailure(10,rusqlite::types::Type::Text,Box::new(e)))?;
        Ok(Item { id: row.get(0)?, parent: row.get(1)?, name: row.get(2)?,
            remote: target.map(|target| Remote {profile,target,port,key,independent,rdp,jump}), favorite: row.get(5)? })
    })?;
    rows.collect()
}

pub fn save(db: &Connection, item: &Item) -> Result<i64> {
    let tx=db.unchecked_transaction()?;
    let target = item.remote.as_ref().map(|r| r.target.as_str());
    let port = item.remote.as_ref().and_then(|r| r.port);
    let args = params![item.parent,item.name,target,port,item.favorite,item.id];
    let id=if item.id == 0 {
        db.execute("INSERT INTO items(parent,name,target,port,favorite,id)
            VALUES(?1,?2,?3,?4,?5,NULLIF(?6,0))", args)?;
        db.last_insert_rowid()
    } else {
        db.execute("UPDATE items SET parent=?1,name=?2,target=?3,port=?4,favorite=?5 WHERE id=?6", args)?;
        item.id
    };
    if let Some(remote)=&item.remote {
        tx.execute("INSERT OR REPLACE INTO profiles(item,settings) VALUES(?1,?2)",params![id,remote.profile.encode()])?;
        tx.execute("INSERT OR REPLACE INTO routes(item,rdp_login,jump) VALUES(?1,?2,?3)",
                   params![id,remote.rdp,remote.jump])?;
        tx.execute("INSERT OR REPLACE INTO login_options(item,key_id,independent) VALUES(?1,?2,?3)",
                   params![id,remote.key,remote.independent])?;
    }
    tx.commit()?;
    Ok(id)
}

pub fn path(all: &[Item], item: &Item) -> String {
    let mut parts = vec![item.name.clone()];
    let mut parent = item.parent;
    while let Some(p) = all.iter().find(|x| Some(x.id)==parent) {
        if parts.len() > all.len() { break; }
        parts.push(p.name.clone());
        parent = p.parent;
    }
    parts.reverse();
    parts.join(" / ")
}

// Expansion is local UI state. Stable item IDs survive renames and moves.
pub fn folded(db:&Connection)->Result<HashSet<i64>> {
    let mut stmt=db.prepare("SELECT item FROM folded_folders")?;
    let rows=stmt.query_map([],|row|row.get(0))?;
    rows.collect()
}

pub fn fold_all(db:&Connection,collapse:bool)->Result<()> {
    let sql=if collapse {
        "INSERT OR IGNORE INTO folded_folders(item) SELECT id FROM items WHERE target IS NULL"
    } else {"DELETE FROM folded_folders"};
    db.execute(sql,[])?;
    Ok(())
}

pub fn toggle_folder(db:&Connection,id:i64)->Result<()> {
    let tx=db.unchecked_transaction()?;
    if tx.execute("DELETE FROM folded_folders WHERE item=?1",[id])?==0 {
        tx.execute("INSERT INTO folded_folders(item) SELECT id FROM items WHERE id=?1 AND target IS NULL",[id])?;
    }
    tx.commit()
}

// A search result opens the selected folder. Saving only reveals its parents.
pub fn reveal(db:&Connection,id:i64,open_folder:bool)->Result<()> {
    let tx=db.unchecked_transaction()?;
    let before=folded(&tx)?;
    let mut after=before.clone();
    if open_folder {after.remove(&id);}
    reveal_parents(&load(&tx)?,&mut after,id);
    for key in before.difference(&after) {
        tx.execute("DELETE FROM folded_folders WHERE item=?1",[*key])?;
    }
    tx.commit()
}

// Only open ancestors, so renaming a folded folder preserves its state.
pub fn reveal_parents(all: &[Item], folded: &mut HashSet<i64>, mut id: i64) {
    let mut seen = HashSet::new();
    while seen.insert(id) {
        let Some(parent) = all.iter().find(|x| x.id == id).and_then(|x| x.parent) else { break };
        folded.remove(&parent);
        id = parent;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reveal_only_saved_path() {
        let folder = |id, parent| Item { id, parent, name: format!("F{id}"), remote: None, favorite: false };
        let all = [folder(1,None),folder(2,Some(1)),folder(3,Some(2)),folder(4,None),folder(5,Some(1))];
        let mut folded = HashSet::from([1,2,3,4,5]);
        reveal_parents(&all,&mut folded,3);
        assert_eq!(folded,HashSet::from([3,4,5]));
        reveal_parents(&all,&mut folded,4);
        assert_eq!(folded,HashSet::from([3,4,5]));
    }

    #[test]
    fn nested_folders_survive_restart() -> Result<()> {
        let file=tempfile::NamedTempFile::new().unwrap();
        {
            let db=Connection::open(file.path())?;
            init(&db)?;
            db.execute_batch("INSERT INTO items(id,parent,name,target) VALUES
                (1,NULL,'A',NULL),(2,1,'Child',NULL),(3,2,'SSH','demo'),(4,NULL,'B',NULL)")?;
            toggle_folder(&db,2)?;
            toggle_folder(&db,1)?;
            db.execute("UPDATE items SET name='Renamed' WHERE id=2",[])?;
        }
        let db=Connection::open(file.path())?;
        init(&db)?;
        assert_eq!(folded(&db)?,HashSet::from([1,2]));
        toggle_folder(&db,1)?;
        reveal(&db,2,false)?;
        assert_eq!(folded(&db)?,HashSet::from([2]));
        fold_all(&db,true)?;
        assert_eq!(folded(&db)?,HashSet::from([1,2,4]));
        reveal(&db,3,false)?;
        assert_eq!(folded(&db)?,HashSet::from([4]));
        db.execute("DELETE FROM items WHERE id=4",[])?;
        assert!(folded(&db)?.is_empty());
        fold_all(&db,true)?;
        fold_all(&db,false)?;
        assert!(folded(&db)?.is_empty());
        Ok(())
    }

    #[test]
    fn folders_and_hosts() -> Result<()> {
        let db = Connection::open_in_memory()?;
        init(&db)?;
        let mut f = Item { id:0,parent:None,name:"Labs".into(),remote:None,favorite:false };
        f.id = save(&db,&f)?;
        let mut h = Item { id:0,parent:Some(f.id),name:"Test".into(),
            remote:Some(Remote::parse("me@host","22").unwrap()),favorite:true };
        h.id = save(&db,&h)?;
        let all = load(&db)?;
        assert_eq!(path(&all,&all[1]), "Labs / Test");
        assert_eq!(crate::catalog::Catalog::new(all.clone(),HashSet::from([f.id])).filter("",false,None).len(),1);
        assert!(db.execute("DELETE FROM items WHERE id=?1",[f.id]).is_err());
        h.remote.as_mut().unwrap().key="test-ref".into();
        h.remote.as_mut().unwrap().independent=true;
        h.remote.as_mut().unwrap().profile.title="Custom title".into();
        h.remote.as_mut().unwrap().profile.highlight=2;
        h.name = "Renamed".into();
        save(&db,&h)?;
        assert_eq!(load(&db)?[1].name,"Renamed");
        assert_eq!(load(&db)?[1].remote,h.remote);
        db.execute("DELETE FROM items WHERE id=?1",[h.id])?;
        assert_eq!(db.query_row("SELECT COUNT(*) FROM login_options",[],|row|row.get::<_,i64>(0))?,0);
        Ok(())
    }
}
