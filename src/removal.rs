// Preview the complete subtree, even when the sidebar is filtered or collapsed.
// Foreign keys restrict parent deletion, so commit in reverse traversal order.
use rusqlite::Connection;
use std::collections::{BTreeSet,HashMap,HashSet};

#[derive(PartialEq,Debug)]
struct Entry {
    id:i64, parent:Option<i64>, name:String, target:Option<String>, key:String, hops:Vec<String>
}
#[derive(PartialEq,Debug)]
pub struct Plan {
    entries:Vec<Entry>,
    keys:BTreeSet<String>,
}
const LIST:&str="SELECT id,parent,name,target,COALESCE(key_id,''),COALESCE(profiles.settings,'{}') FROM items LEFT JOIN profiles ON profiles.item=items.id LEFT JOIN login_options ON login_options.item=items.id ORDER BY id";
const DELETE:&str="DELETE FROM items WHERE id=?1";
impl Plan {
    pub fn preview(db:&Connection,id:i64)->Result<Self,String> {
        let mut stmt=db.prepare(LIST).map_err(|e|e.to_string())?;
        let rows=stmt.query_map([],|row|Ok(Entry{id:row.get(0)?,parent:row.get(1)?,
            name:row.get(2)?,target:row.get(3)?,key:row.get(4)?,hops:crate::session::Profile::decode(&row.get::<_,String>(5)?)
                .map_err(|e|rusqlite::Error::FromSqlConversionFailure(5,rusqlite::types::Type::Text,Box::new(e)))?
                .hop_keys.into_values().filter(|s|!s.is_empty()).collect()})).map_err(|e|e.to_string())?;
        let mut all=HashMap::new();
        let mut children:HashMap<i64,Vec<i64>>=HashMap::new();
        for row in rows {
            let item=row.map_err(|e|e.to_string())?;
            if let Some(parent)=item.parent {children.entry(parent).or_default().push(item.id);}
            all.insert(item.id,item);
        }
        let mut pending=vec![id];
        let mut entries=Vec::new();
        let mut keys=BTreeSet::new();
        while let Some(next)=pending.pop() {
            let entry=all.remove(&next).ok_or("The folder tree has changed or is invalid. Refresh and retry.")?;
            if !entry.key.is_empty() {keys.insert(entry.key.clone());}
            keys.extend(entry.hops.iter().cloned());
            if let Some(ids)=children.remove(&next) {pending.extend(ids);}
            entries.push(entry);
        }
        for other in all.values() {keys.remove(&other.key);for k in &other.hops {keys.remove(k);}}
        Ok(Self{entries,keys})
    }
    pub fn title(&self)->&str {&self.entries[0].name}
    pub fn folder(&self)->bool {self.entries[0].target.is_none()}
    pub fn connections(&self)->usize {self.entries.iter().filter(|e|e.target.is_some()).count()}
    pub fn subfolders(&self)->usize {self.entries.iter().skip(1).filter(|e|e.target.is_none()).count()}
    pub fn passwords(&self)->usize {self.keys.len()}
    pub fn commit(&self,db:&Connection)->Result<(HashSet<i64>,Vec<String>),String> {
        let tx=db.unchecked_transaction().map_err(|e|e.to_string())?;
        let check=Self::preview(&tx,self.entries[0].id)?;
        if &check!=self {return Err("The contents changed. Cancel and review the selection again.".into());}
        let mut removed=HashSet::new();
        for entry in self.entries.iter().rev() {
            if tx.execute(DELETE,[entry.id]).map_err(|e|e.to_string())?!=1 {
                return Err("The selection changed during deletion.".into());
            }
            removed.insert(entry.id);
        }
        tx.commit().map_err(|e|e.to_string())?;
        Ok((removed,self.keys.iter().cloned().collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recheck_rollback_and_shared_key() {
        let db=Connection::open_in_memory().unwrap();
        crate::store::init(&db).unwrap();
        db.execute_batch("INSERT INTO items(id,parent,name,target) VALUES
            (1,NULL,'Root',NULL),(2,1,'Child',NULL),(3,2,'A','a'),(4,1,'B','b'),(5,NULL,'C','c');
            INSERT INTO login_options VALUES(3,'unique',0),(4,'shared',0),(5,'shared',0);").unwrap();
        db.execute_batch(r#"INSERT INTO profiles VALUES(3,'{"hop_keys":{"one":"hop-ref","two":"shared-hop"}}'),
            (5,'{"hop_keys":{"two":"shared-hop"}}');"#).unwrap();
        let plan=Plan::preview(&db,1).unwrap();
        assert_eq!((plan.connections(),plan.subfolders(),plan.passwords()),(2,1,2));
        db.execute("INSERT INTO items(parent,name) VALUES(1,'Added')",[]).unwrap();
        assert!(plan.commit(&db).is_err());
        let next=Plan::preview(&db,1).unwrap();
        db.execute_batch("CREATE TRIGGER blocked BEFORE DELETE ON items WHEN OLD.id=1 BEGIN SELECT RAISE(ABORT,'blocked'); END;").unwrap();
        assert!(next.commit(&db).is_err());
        assert_eq!(next,Plan::preview(&db,1).unwrap());
        db.execute_batch("DROP TRIGGER blocked;").unwrap();
        let (ids,keys)=next.commit(&db).unwrap();
        assert_eq!(ids.len(),5);
        assert_eq!(keys,vec!["hop-ref".to_string(),"unique".to_string()]);
        assert_eq!(Plan::preview(&db,5).unwrap().connections(),1);
    }
}
