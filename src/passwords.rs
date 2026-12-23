// Secret Service metadata only. Password values never enter the inventory.
mod reveal;
use crate::{auth,files,store,session::Remote,Ui};
use gtk::{gio,glib,prelude::*,Orientation::{Horizontal,Vertical}};
use std::{collections::{HashMap,HashSet},rc::Rc};
use rusqlite::{Connection,params};

const SERVICE:&str="org.freedesktop.secrets";
const ROOT:&str="/org/freedesktop/secrets";
const API:&str="org.freedesktop.Secret.Service";
type ResultOf<T>=Result<T,String>;

struct Entry { login:String, port:String, key:String, label:String, locked:bool }
struct Inventory { status:String, entries:Vec<Entry>, unknown:usize }

fn scan()->ResultOf<Inventory> {
    let bus=gio::bus_get_sync(gio::BusType::Session,None::<&gio::Cancellable>)
        .map_err(|e|e.to_string())?;
    let call=|path:&str,interface:&str,method:&str,args:glib::Variant| {
        bus.call_sync(Some(SERVICE),path,interface,method,Some(&args),None,
            gio::DBusCallFlags::NONE,4000,None::<&gio::Cancellable>).map_err(|e|e.to_string())
    };
    let get=|path:&str,interface:&str,field:&str|->ResultOf<glib::Variant> {
        call(path,"org.freedesktop.DBus.Properties","Get",(interface,field).to_variant())?
            .child_value(0).as_variant().ok_or_else(||"Invalid wallet property".to_string())
    };
    let alias=call(ROOT,API,"ReadAlias",("default",).to_variant())?.child_value(0);
    let path=alias.str().ok_or("Unknown wallet path")?;
    let status=if path=="/" {"No default wallet".into()} else {
        let state=match get(path,"org.freedesktop.Secret.Collection","Locked").ok().and_then(|v|v.get::<bool>()) {
            Some(true)=>"Locked",Some(false)=>"Unlocked",None=>"Lock status unavailable"
        };
        format!("{} · {state}",path.rsplit('/').next().unwrap_or("Wallet"))
    };
    let attrs=HashMap::from([("application".to_string(),"termforge".to_string())]);
    let found=call(ROOT,API,"SearchItems",(attrs,).to_variant())?;
    if found.type_().as_str()!="(aoao)" {return Err("Invalid Secret Service response".into());}
    let mut result=Inventory{status,entries:Vec::new(),unknown:0};
    for group in 0..2 {
        let paths=found.child_value(group);
        for i in 0..paths.n_children() {
            let item=paths.child_value(i);
            let name=item.str().ok_or("Invalid wallet item path")?;
            let fields=get(name,"org.freedesktop.Secret.Item","Attributes").ok()
                .and_then(|v|v.get::<HashMap<String,String>>());
            let Some(fields)=fields.filter(|f| f.get("application").map(String::as_str)==Some("termforge"))
                else {result.unknown+=1;continue};
            let Some(key)=fields.get("profile").filter(|k|!k.is_empty()) else {result.unknown+=1;continue};
            let label=get(name,"org.freedesktop.Secret.Item","Label").ok()
                .and_then(|v|v.str().map(str::to_owned)).unwrap_or_else(||"TermForge entry".into());
            result.entries.push(Entry{login:fields.get("login").cloned().unwrap_or_default(),
                port:fields.get("port").cloned().unwrap_or_default(),key:key.clone(),label,locked:group==1});
        }
    }
    Ok(result)
}

#[derive(Clone,PartialEq,Debug)]
struct Link {id:i64, name:String, remote:Remote, hop:Option<String>, key:String}
impl Link {
    fn description(&self)->String {
        let dest=if let Some(h)=&self.hop {
            let pos=self.remote.jump.split(',').position(|s|s==h.as_str()).map(|i|i+1).unwrap_or(0);
            format!("Jump {pos} · {h}")
        } else if let Some(user)=&self.remote.rdp {
            format!("RDP · {user}@{}:{}",self.remote.target,self.remote.port.unwrap_or(3389))
        } else {
            let port=self.remote.port.map(|p|format!(":{p}")).unwrap_or_default();
            format!("SSH · {}{port}",self.remote.target)
        };
        format!("{}\n{dest}",self.name)
    }
    fn endpoint(&self)->ResultOf<Remote> {
        if let Some(h)=&self.hop {
            if !self.remote.jump.split(',').any(|s|s==h.as_str()) {return Err("Review the jump route in F2 first.".into());}
            Remote::hop(h).map_err(str::to_owned)
        } else {Ok(self.remote.clone())}
    }
}
fn links(db:&Connection)->ResultOf<Vec<Link>> {
    let all=store::load(db).map_err(|e|e.to_string())?;
    let mut out=vec![];
    for item in &all {
        let Some(r)=&item.remote else {continue};
        let mut add=|hop:Option<String>,key:&str| {
            if !key.is_empty() {
                out.push(Link{id:item.id,name:store::path(&all,item),remote:r.clone(),hop,key:key.into()});
            }
        };
        add(None,&r.key);
        for (h,key) in &r.profile.hop_keys {add(Some(h.clone()),key);}
    }
    Ok(out)
}

// Re-read the selected account inside the transaction. Only drop the old
// wallet entry after commit and only if no other profile still references it.
fn change(db:&Connection,key:&str,link:Option<&Link>,new:&str)->ResultOf<bool> {
    let tx=db.unchecked_transaction().map_err(|e|e.to_string())?;
    let current=links(&tx)?;
    let count=current.iter().filter(|l|l.key==key).count();
    let stale="This entry changed. Refresh and review it again.";
    if let Some(l)=link {
        if l.key!=key || !current.contains(l) {return Err(stale.into());}
        let n=if let Some(h)=&l.hop {
            let mut profile=l.remote.profile.clone();
            if new.is_empty() {profile.hop_keys.remove(h);}
            else {profile.hop_keys.insert(h.clone(),new.into());}
            tx.execute("UPDATE profiles SET settings=?1 WHERE item=?2",params![profile.encode(),l.id])
        } else {
            tx.execute("UPDATE login_options SET key_id=?1 WHERE item=?2 AND key_id=?3",params![new,l.id,key])
        }.map_err(|e|e.to_string())?;
        if n!=1 {return Err(stale.into());}
    } else if count!=0 || !new.is_empty() {return Err(stale.into());}
    tx.commit().map_err(|e|e.to_string())?;
    Ok(count<=1)
}

struct Panel {
    ui:Rc<Ui>, win:glib::WeakRef<gtk::Window>, list:gtk::Box, status:gtk::Label,
    notice:gtk::Label, refresh:glib::WeakRef<gtk::Button>,
}
fn text(s:&str)->gtk::Label {
    let label=gtk::Label::new(Some(s));
    label.set_xalign(0.);
    label.set_hexpand(true);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_max_width_chars(55);
    label
}
pub fn page(win:&gtk::Window,ui:Rc<Ui>)->gtk::Box {
    let page=crate::padded(Vertical,10,12);
    let head=gtk::Box::new(Horizontal,8);
    let status=text("Desktop wallet");
    status.add_css_class("heading");
    let refresh=gtk::Button::with_label("Refresh");
    head.append(&status);head.append(&refresh);page.append(&head);
    page.append(&text("Changes apply immediately to future logins. Closing Preferences without saving does not undo password changes."));
    let notice=text("");
    page.append(&notice);
    let list=gtk::Box::new(Vertical,7);
    let scroll=gtk::ScrolledWindow::builder().child(&list).vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never).build();
    page.append(&scroll);
    let panel=Rc::new(Panel{ui,win:win.downgrade(),list,status,notice,refresh:refresh.downgrade()});
    let p=panel.clone();
    refresh.connect_clicked(move |_|p.load(""));
    page.connect_map(move |_|panel.load(""));
    page
}
impl Panel {
    fn load(self:&Rc<Self>,notice:&str) {
        let Some(refresh)=self.refresh.upgrade() else {return};
        if !refresh.is_sensitive() {return;}
        refresh.set_sensitive(false);
        self.notice.set_text(notice);
        self.status.set_text("Checking wallet…");
        while let Some(w)=self.list.first_child() {self.list.remove(&w);}
        let panel=self.clone();
        files::worker(scan,move |result|{
            refresh.set_sensitive(true);
            if panel.win.upgrade().is_none() {return;}
            let refs=match links(&panel.ui.db) {
                Ok(v)=>v,Err(e)=>{panel.status.set_text(&format!("Cannot read profiles · {e}"));return;}
            };
            let wallet=match result {
                Ok(w)=>w,Err(e)=>{
                    panel.status.set_text(&format!("Wallet unavailable · {e}"));
                    for l in refs {panel.list.append(&text(&l.description()));}
                    return;
                }
            };
            let used:HashSet<_>=refs.iter().map(|l|l.key.clone()).collect();
            let orphan=wallet.entries.iter().filter(|e|!used.contains(&e.key)).count();
            let locked=wallet.entries.iter().filter(|e|e.locked).count();
            panel.status.set_text(&format!("{} · {} linked · {locked} locked · {orphan} unlinked",wallet.status,refs.len()));
            if wallet.unknown>0 {panel.list.append(&text(&format!("{} entries could not be checked. Unlock the wallet and refresh.",wallet.unknown)));}
            for l in refs {
                let found:Vec<_>=wallet.entries.iter().filter(|e|e.key==l.key).collect();
                let (state,enabled)=match found.as_slice() {
                    [] if wallet.unknown>0=>("Unverified",false),
                    []=>("Missing from wallet",true),
                    [e] if e.locked=>("Locked",false),
                    [_]=>("Saved",true),
                    _=>("Duplicate wallet reference",false)
                };
                panel.row(&l.description(),state,&l.key,Some(l.clone()),enabled,!found.is_empty());
            }
            if orphan>0 {
                panel.list.append(&text("Unlinked entries may belong to a backup or another database. Check before removing."));
                for e in &wallet.entries {
                    if used.contains(&e.key) {continue;}
                    let unique=wallet.entries.iter().filter(|x|x.key==e.key).count()==1;
                    let id:String=e.key.chars().take(8).collect();
                    panel.row(&format!("{} · {id}",e.label),if e.locked {"Unlinked · locked"} else {"Unlinked"},&e.key,None,unique && !e.locked,true);
                }
            } else if used.is_empty() && wallet.unknown==0 {
                panel.list.append(&text("No saved TermForge passwords. Use F2 to save a destination or jump password."));
            }
        });
    }
    fn row(self:&Rc<Self>,title:&str,state:&str,key:&str,link:Option<Link>,enabled:bool,exists:bool) {
        let line=gtk::Box::new(Horizontal,8);
        line.append(&text(title));
        line.append(&gtk::Label::new(Some(state)));
        if let Some(target)=link.clone() {
            let button=gtk::Button::with_label("Show…");
            button.set_sensitive(enabled && exists);
            button.set_tooltip_text(Some("Authenticate to view this password for 15 seconds"));
            let weak=Rc::downgrade(self);
            button.connect_clicked(move |_|if let Some(panel)=weak.upgrade() {
                reveal::show(&panel,target.clone());
            });
            line.append(&button);
        }
        for update in [true,false] {
            if update && link.is_none() {continue;}
            let button=gtk::Button::with_label(if update {"Update…"} else {"Remove…"});
            button.set_sensitive(enabled);
            let weak=Rc::downgrade(self);
            let (name,id,target)=(title.to_string(),key.to_string(),link.clone());
            button.connect_clicked(move |_|if let Some(p)=weak.upgrade() {
                p.dialog(&name,&id,target.clone(),update,exists);
            });
            line.append(&button);
        }
        self.list.append(&line);
        self.list.append(&gtk::Separator::new(Horizontal));
    }
    fn dialog(self:&Rc<Self>,name:&str,key:&str,link:Option<Link>,update:bool,exists:bool) {
        let Some(win)=self.win.upgrade() else {return};
        let dialog=gtk::Window::builder().transient_for(&win).modal(true).destroy_with_parent(true)
            .title(if update {"Update password"} else {"Remove password?"}).default_width(460).build();
        crate::icons::window(&dialog);
        let body=crate::padded(Vertical,10,16);
        dialog.set_child(Some(&body));
        let title=text(name);
        title.add_css_class("heading");
        body.append(&title);
        let pass=gtk::PasswordEntry::new();
        let confirm=gtk::CheckButton::with_label("I confirm removal of this password");
        if update {
            body.append(&text("Enter the new password for TermForge to remember. This does not change the account on the server."));
            body.append(&pass);
        } else {
            body.append(&text(if link.is_none() {"Delete this unlinked wallet entry? A backup may still need it."}
                else if exists {"Forget this password and keep the connection. Other profiles using this entry will keep access."}
                else {"Remove the missing wallet reference from this connection?"}));
            body.append(&confirm);
        }
        let info=text("");
        body.append(&info);
        let buttons=gtk::Box::new(Horizontal,8);
        buttons.set_halign(gtk::Align::End);
        let cancel=gtk::Button::with_label("Cancel");
        let ok=gtk::Button::with_label(if update {"Save password"} else {"Remove"});
        ok.add_css_class(if update {"suggested-action"} else {"destructive-action"});
        if !update {
            ok.set_sensitive(false);
            let weak=ok.downgrade();
            confirm.connect_toggled(move |c|if let Some(b)=weak.upgrade(){b.set_sensitive(c.is_active());});
        }
        crate::escape_cancels(&dialog,&cancel);
        buttons.append(&cancel);buttons.append(&ok);body.append(&buttons);
        let weak=dialog.downgrade();
        cancel.connect_clicked(move |_|if let Some(d)=weak.upgrade(){d.close();});
        let weak=dialog.downgrade();
        let panel=self.clone();
        let key=key.to_owned();
        ok.connect_clicked(move |_| {
            let Some(d)=weak.upgrade() else {return};
            let pending=if update {
                let Some(l)=link.as_ref() else {return};
                let mut remote=match l.endpoint() {Ok(r)=>r,Err(e)=>{info.set_text(&e);return;}};
                let value=pass.text();
                if value.is_empty() || value.contains(['\n','\r']) {
                    info.set_text("Enter a nonempty single-line password.");return;
                }
                remote.key=glib::uuid_string_random().to_string();
                let bytes=value.as_bytes().to_vec();
                pass.set_text("");
                Some(crate::hops::Pending(remote,bytes))
            } else {
                if !confirm.is_active() {return;}
                None
            };
            info.set_text("Checking wallet…");
            d.set_sensitive(false);
            d.set_deletable(false);
            let (p,l,old,msg)=(panel.clone(),link.clone(),key.clone(),info.clone());
            let check=old.clone();
            files::worker(move || {
                let inventory=scan()?;
                let matches:Vec<_>=inventory.entries.iter().filter(|e|e.key==check).collect();
                if matches.len()!=(exists as usize) || matches.iter().any(|e|e.locked) ||
                    (!exists && inventory.unknown>0) {
                    return Err("Wallet changed or locked. Cancel, unlock and refresh.".into());
                }
                if let Some(data)=pending {
                    auth::store(&data.0,&data.1)?;
                    Ok(data.0.key.clone())
                } else {Ok(String::new())}
            },move |result|{
                let new=match result {
                    Ok(v)=>v,
                    Err(e)=>{d.set_sensitive(true);d.set_deletable(true);msg.set_text(&e);return;}
                };
                let (cleanup,message)=match change(&p.ui.db,&old,l.as_ref(),&new) {
                    Ok(last)=>{
                        let selected=p.ui.selected().map(|s|s.id);
                        p.ui.refresh(selected);
                        let message=if update {"Saved password updated."} else {"Password reference removed."};
                        (if last && exists {Some(old)} else {None},message.to_string())
                    }
                    Err(e)=>(if new.is_empty(){None}else{Some(new)},format!("Profile unchanged · {e}"))
                };
                if let Some(id)=cleanup {
                    msg.set_text("Finishing wallet changes…");
                    files::worker(move ||auth::clear(&id),move |done|{
                        let note=match done {
                            Ok(()) if l.is_none()=>"Unlinked password removed.".to_string(),
                            Ok(())=>message,
                            Err(e)=>format!("{message} {e} Review unlinked entries."),
                        };
                        d.set_deletable(true);
                        d.close();
                        p.load(&note);
                    });
                } else {
                    d.set_deletable(true);
                    d.close();
                    p.load(&message);
                }
            });
        });
        dialog.present();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn change_one_reference_and_protect_shared_entries() {
        let db=Connection::open_in_memory().unwrap();
        store::init(&db).unwrap();
        db.execute_batch(r#"INSERT INTO items(id,name,target) VALUES (1,'Desktop','desk'),(2,'Server','lab');
            INSERT INTO login_options VALUES(1,'win',0),(2,'shared',1);
            INSERT INTO routes VALUES(1,'demo','gw,gw2');
            INSERT INTO profiles VALUES(1,'{"interval":8,"hop_keys":{"gw":"shared","gw2":"second"}}');"#).unwrap();
        let all=links(&db).unwrap();
        assert_eq!(all.len(),4);
        let hop=all.iter().find(|l|l.hop.as_deref()==Some("gw")).unwrap();
        assert!(hop.endpoint().unwrap().rdp.is_none());
        assert!(change(&db,"shared",None,"").is_err());
        assert!(!change(&db,"shared",Some(hop),"fresh").unwrap());
        assert!(change(&db,"shared",Some(hop),"").is_err());
        let next=links(&db).unwrap();
        let dest=next.iter().find(|l|l.key=="win").unwrap();
        assert_eq!(dest.remote.profile.interval,8);
        assert_eq!(dest.remote.profile.hop_keys["gw2"],"second");
        assert_eq!(dest.remote.profile.hop_keys["gw"],"fresh");
        assert!(change(&db,"win",Some(dest),"").unwrap());
        assert!(change(&db,"orphan",None,"").unwrap());
        assert_eq!(links(&db).unwrap().len(),3);
    }
}
