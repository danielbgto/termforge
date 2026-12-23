// Keep zoom separate from the profile so saving an editor never rolls it back.
use crate::{Ui,session::Remote};
use rusqlite::{Connection,OptionalExtension,params};
use std::{cell::RefCell,rc::{Rc,Weak}};
use sha2::{Digest,Sha256};

thread_local! {
    static OWNER:RefCell<Weak<Ui>>=const {RefCell::new(Weak::new())};
}
pub fn bind(ui:&Rc<Ui>) {OWNER.with(|o|o.replace(Rc::downgrade(ui)));}
pub fn with_owner(f:impl Fn(&Ui)) {if let Some(ui)=OWNER.with(|o|o.borrow().upgrade()) {f(&ui);}}

#[derive(Clone,Debug,PartialEq)]
pub struct Key(String,Option<i64>);
impl Key {
    pub fn item(&self)->Option<i64>{self.1}
    pub fn new(id:i64,r:Option<&Remote>)->Self {
        if id>0 {return Self(format!("item-{id}"),Some(id));}
        let Some(r)=r else {return Self("local".into(),None)};
        // Do not store quick connection addresses or command lines as raw keys.
        let data=serde_json::to_vec(&(&r.target,r.port,&r.jump,&r.rdp)).unwrap();
        Self(format!("quick-{:x}",Sha256::digest(data)),None)
    }
    fn read(&self,db:&Connection)->rusqlite::Result<i32> {
        db.query_row("SELECT percent FROM session_zoom WHERE name=?1",[&self.0],
            |row|row.get::<_,i32>(0)).optional().map(|n|n.unwrap_or(100).clamp(50,300))
    }
    fn write(&self,db:&Connection,value:i32)->rusqlite::Result<()> {
        if value==100 {
            db.execute("DELETE FROM session_zoom WHERE name=?1",[&self.0])?;
        } else {
            db.execute("INSERT OR REPLACE INTO session_zoom(name,item,percent) VALUES(?1,?2,?3)",
                        params![self.0,self.1,value.clamp(50,300)])?;
        }
        Ok(())
    }
    pub fn scale(&self)->f64 {
        OWNER.with(|o|o.borrow().upgrade()).and_then(|u|self.read(&u.db).ok()).unwrap_or(100) as f64/100.
    }
    pub fn save(&self,value:i32) {
        if let Some(ui)=OWNER.with(|o|o.borrow().upgrade()) {
            match self.write(&ui.db,value) {
                Ok(())=>ui.note.set_text(&format!("Zoom · {value}%")),
                Err(e)=>ui.note.set_text(&format!("Zoom changed for this pane only · {e}")),
            }
        }
    }
}

#[test]
fn separate_sessions() {
    let db=Connection::open_in_memory().unwrap();
    crate::store::init(&db).unwrap();
    db.execute_batch("INSERT INTO items(name,target) VALUES('A','lab'),('B','lab');").unwrap();
    let a=Key::new(1,None);
    let b=Key::new(2,None);
    let local=Key::new(0,None);
    a.write(&db,150).unwrap();
    local.write(&db,90).unwrap();
    db.execute("UPDATE items SET name='Renamed' WHERE id=1",[]).unwrap();
    assert_eq!(Key::new(1,None).read(&db).unwrap(),150);
    assert_eq!(b.read(&db).unwrap(),100);
    assert_eq!(local.read(&db).unwrap(),90);
    local.write(&db,100).unwrap();
    db.execute("DELETE FROM items WHERE id=1",[]).unwrap();
    assert_eq!(a.read(&db).unwrap(),100);
    assert_eq!(db.query_row("SELECT count(*) FROM session_zoom",[],|row|row.get::<_,i32>(0)).unwrap(),0);
}
