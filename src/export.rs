// Populate a fresh database. Copying the original database could include
// deleted records, wallet identifiers or tables unrelated to the selection.
use crate::{files, store, Ui};
use gtk::{gio, prelude::*, Orientation::Vertical};
use rusqlite::{Connection, params};
use std::{path::Path, rc::Rc};

#[derive(Clone,Copy)]
struct Options { sessions: bool, settings: bool, commands: bool }

const ITEMS: &str = r#"
INSERT INTO main.items(id,parent,name,target,port,favorite)
SELECT id,parent,name,target,port,favorite FROM src.items
WHERE target IS NULL OR (substr(target,1,6) <> 'asbru:' AND (?1 OR substr(target,1,4) <> 'cmd:'))
"#;
const SESSIONS: &str = r#"
INSERT INTO main.clusters(id,name) SELECT id,name FROM src.clusters;
INSERT INTO main.cluster_members(cluster,item)
SELECT cluster,item FROM src.cluster_members WHERE item IN (SELECT id FROM main.items);
INSERT INTO main.routes(item,rdp_login,jump)
SELECT item,rdp_login,jump FROM src.routes WHERE item IN (SELECT id FROM main.items);
INSERT INTO main.login_options(item,key_id,independent)
SELECT item,'',independent FROM src.login_options WHERE item IN (SELECT id FROM main.items);
INSERT INTO main.profiles(item,settings)
SELECT item,json_remove(settings,'$.hop_keys','$.ssh_start','$.rdp_options.shell') FROM src.profiles WHERE item IN (SELECT id FROM main.items);
INSERT INTO main.session_zoom(name,item,percent)
SELECT 'item-'||item,item,percent FROM src.session_zoom WHERE item IN (SELECT id FROM main.items);
"#;
const SETTINGS: &str = r#"
INSERT INTO main.preferences(key,value) SELECT key,value FROM src.preferences;
INSERT INTO main.appearance(key,value) SELECT key,value FROM src.appearance;
INSERT INTO main.shortcuts(action,accelerator) SELECT action,accelerator FROM src.shortcuts;
INSERT INTO main.session_zoom(name,item,percent)
SELECT name,NULL,percent FROM src.session_zoom WHERE item IS NULL AND name='local';
"#;

fn write(source:&Path, destination:&Path, opt:Options) -> Result<String,Box<dyn std::error::Error>> {
    if !opt.sessions && !opt.settings { return Err("Select sessions or settings.".into()); }
    if !source.is_file() { return Err("Cannot find the active database.".into()); }
    if destination.symlink_metadata().is_ok() { return Err("Choose a new filename. Existing files are protected.".into()); }
    let tmp = tempfile::NamedTempFile::new_in(destination.parent().ok_or("Choose a directory.")?)?;
    let mut db = Connection::open(tmp.path())?;
    store::init(&db)?;
    db.execute("ATTACH DATABASE ?1 AS src", [source.to_str().ok_or("Invalid source path.")?])?;
    let tx = db.transaction()?;
    tx.execute_batch("PRAGMA defer_foreign_keys=ON;")?;
    let mut parts = Vec::new();
    if opt.sessions {
        tx.execute(ITEMS,params![opt.commands])?;
        tx.execute_batch(SESSIONS)?;
        if opt.commands {
            tx.execute("UPDATE main.profiles SET settings=(SELECT json_remove(s.settings,'$.hop_keys') FROM src.profiles s WHERE s.item=main.profiles.item)",[])?;
        }
        let count:i64 = tx.query_row("SELECT count(target) FROM main.items",[],|row| row.get(0))?;
        let total:i64 = tx.query_row("SELECT count(target) FROM src.items",[],|row| row.get(0))?;
        parts.push(format!("{count} sessions ({} skipped)",total-count));
    }
    if opt.settings {
        tx.execute_batch(SETTINGS)?;
        parts.push("settings".to_string());
    }
    tx.commit()?;
    db.close().map_err(|(_,err)| err)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(destination)?;
    Ok(format!("Exported {} to {}",parts.join(" and "),destination.display()))
}

pub fn choose(ui:&Rc<Ui>,parent:&gtk::ApplicationWindow) {
    let win=gtk::Window::builder().title("Export sessions and settings").transient_for(parent)
        .modal(true).destroy_with_parent(true).default_width(480).build();
    crate::icons::window(&win);
    let body=crate::padded(Vertical,10,16);
    win.set_child(Some(&body));
    let sessions=gtk::CheckButton::with_label("Saved sessions, folders, favourites and zoom");
    let commands=gtk::CheckButton::with_label("Include Generic Commands, SSH startup commands and RDP shells (may contain secrets)");
    commands.set_margin_start(24);
    let settings=gtk::CheckButton::with_label("Global settings, appearance and shortcuts");
    sessions.set_active(true);
    settings.set_active(true);
    for button in [&sessions,&commands,&settings] { body.append(button); }
    let info=gtk::Label::new(Some("Save a new, unencrypted TermForge database. Hostnames, usernames and paths can be sensitive. Wallet passwords, private key files, logs and command history are excluded."));
    info.set_wrap(true);
    info.set_max_width_chars(55);
    info.set_xalign(0.0);
    body.append(&info);
    let actions=gtk::Box::new(gtk::Orientation::Horizontal,8);
    actions.set_halign(gtk::Align::End);
    let cancel=gtk::Button::with_label("Cancel");
    let save=gtk::Button::with_label("Export…");
    save.add_css_class("suggested-action");
    actions.append(&cancel);
    actions.append(&save);
    body.append(&actions);
    crate::escape_cancels(&win,&cancel);
    let weak=win.downgrade();
    cancel.connect_clicked(move |_|if let Some(w)=weak.upgrade(){w.close();});
    for (a,b) in [(&sessions,&settings),(&settings,&sessions)] {
        let other=b.downgrade();
        let button=save.downgrade();
        a.connect_toggled(move |x|if let Some(btn)=button.upgrade(){
            btn.set_sensitive(x.is_active() || other.upgrade().is_some_and(|y|y.is_active()));
        });
    }
    let cmd=commands.clone();
    sessions.connect_toggled(move |s|{
        cmd.set_sensitive(s.is_active());
        if !s.is_active(){cmd.set_active(false);}
    });
    let owner=ui.clone();
    let weak=win.downgrade();
    save.connect_clicked(move |_|{
        let Some(w)=weak.upgrade() else { return };
        let opt=Options{sessions:sessions.is_active(),settings:settings.is_active(),commands:commands.is_active()};
        let name=match (opt.sessions,opt.settings) {
            (true,true)=>"termforge-backup.sqlite3",
            (true,false)=>"termforge-sessions.sqlite3",
            _=>"termforge-settings.sqlite3"
        };
        let (owner,info,weak)=(owner.clone(),info.clone(),weak.clone());
        gtk::FileDialog::builder().title("Export to a new file").initial_name(name).build()
            .save(Some(&w),None::<&gio::Cancellable>,move |result|{
                let Ok(file)=result else {return};
                let Some(w)=weak.upgrade() else {return};
                let Some(path)=file.path() else {info.set_text("Choose a local file.");return};
                let Some(source)=owner.db.path().map(std::path::PathBuf::from) else {info.set_text("Database unavailable.");return};
                w.set_sensitive(false);
                w.set_deletable(false);
                info.set_text("Exporting…");
                files::worker(move || write(&source,&path,opt).map_err(|e|e.to_string()),move |result|{
                    w.set_sensitive(true);
                    w.set_deletable(true);
                    match result {
                        Ok(message)=>{owner.note.set_text(&message);w.close();}
                        Err(e)=>info.set_text(&e),
                    }
                });
            });
    });
    win.present();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn export_never_replaces_files() {
        let dir=tempfile::tempdir().unwrap();
        let source=dir.path().join("live.db");
        let target=dir.path().join("backup.db");
        let db=Connection::open(&source).unwrap();
        store::init(&db).unwrap();
        db.execute_batch("INSERT INTO items(name,target) VALUES('Demo','host');
            INSERT INTO login_options VALUES(1,'fake-key',1);").unwrap();
        let opt=Options{sessions:true,settings:true,commands:false};
        write(&source,&target,opt).unwrap();
        assert!(write(&source,&target,opt).is_err());
        assert!(write(&source,&source,opt).is_err());
        let copy=Connection::open(target).unwrap();
        assert_eq!(store::load(&copy).unwrap()[0].remote.as_ref().unwrap().key,"");
        assert_eq!(store::load(&db).unwrap()[0].remote.as_ref().unwrap().key,"fake-key");
    }
}
