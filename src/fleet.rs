// SSH panes are tracked weakly. A reconnect always gets a new identity.
use super::{Leaf,State};
use crate::{Ui,store::{self,Item},padded};
use gtk::{glib,gio,prelude::*,Orientation::{Horizontal,Vertical}};
use vte4::prelude::*;
use std::{cell::{Cell,RefCell},rc::{Rc,Weak},collections::HashSet,time::Duration};
use rusqlite::{Connection,params};

thread_local! {
    static PANES:RefCell<Vec<Weak<Leaf>>>=RefCell::new(Vec::new());
    static OPEN:RefCell<Weak<Panel>>=RefCell::new(Weak::new());
}
fn ssh(r:&crate::session::Remote)->bool {r.rdp.is_none() && !r.custom()}
pub(super) fn track(p:&Rc<Leaf>){
    if p.spec.remote.as_ref().is_some_and(ssh) {
        PANES.with(|v|{
            let mut list=v.borrow_mut();
            list.retain(|w|w.strong_count()>0);
            list.push(Rc::downgrade(p));
        });
    }
}
fn panes()->Vec<Rc<Leaf>>{
    PANES.with(|v|v.borrow().iter().filter_map(Weak::upgrade).filter(|p|{
        p.owner.upgrade().and_then(|w|w.page.upgrade()).is_some_and(|page|
            crate::detach::home(&page).is_some() && p.view.is_ancestor(&page))
    }).collect())
}
fn groups(db:&Connection)->rusqlite::Result<Vec<(i64,String)>>{
    let mut q=db.prepare("SELECT id,name FROM clusters ORDER BY name COLLATE NOCASE")?;
    let rows=q.query_map([],|r|Ok((r.get(0)?,r.get(1)?)))?;
    rows.collect()
}
fn members(db:&Connection,id:i64)->rusqlite::Result<HashSet<i64>>{
    let mut q=db.prepare("SELECT item FROM cluster_members WHERE cluster=?1")?;
    let rows=q.query_map([id],|r|r.get(0))?;
    rows.collect()
}
fn save(db:&Connection,id:i64,name:&str,items:&[i64])->rusqlite::Result<i64>{
    let tx=db.unchecked_transaction()?;
    let key=if id==0 {
        tx.execute("INSERT INTO clusters(name) VALUES(?)",[name])?;
        tx.last_insert_rowid()
    }else{
        if tx.execute("UPDATE clusters SET name=? WHERE id=?",params![name,id])?!=1 {
            return Err(rusqlite::Error::QueryReturnedNoRows)
        }
        id
    };
    tx.execute("DELETE FROM cluster_members WHERE cluster=?",[key])?;
    for item in items {
        tx.execute("INSERT INTO cluster_members(cluster,item) VALUES(?,?)",params![key,item])?;
    }
    tx.commit()?;
    Ok(key)
}
fn path(item:&Item,all:&[Item])->Vec<(i64,String)>{
    let mut chain=Vec::new();
    let mut parent=item.parent;
    let mut seen=HashSet::new();
    while let Some(id)=parent {
        if !seen.insert(id){break}
        let Some(f)=all.iter().find(|f|f.id==id) else {break};
        chain.push((id,f.name.clone()));
        parent=f.parent;
    }
    chain.reverse();
    chain
}
fn button(row:&gtk::Box,text:&str)->gtk::Button{
    let b=gtk::Button::with_label(text);
    row.append(&b);
    b
}
fn label(text:&str)->gtk::Label{
    let l=gtk::Label::new(Some(text));
    l.set_xalign(0.);
    l.set_hexpand(true);
    l.set_ellipsize(gtk::pango::EllipsizeMode::End);
    l
}
fn ask(parent:&gtk::Window,title:&str,detail:&str,action:&str,yes:impl FnOnce()+'static){
    let d=gtk::AlertDialog::builder().message(title).detail(detail).cancel_button(0).default_button(0).build();
    d.set_buttons(&["Cancel",action]);
    d.choose(Some(parent),None::<&gio::Cancellable>,move |result|if let Ok(1)=result {yes()});
}

struct Row {
    pane:Weak<Leaf>, generation:u64, check:gtk::CheckButton, stats:gtk::Label, state:State,
}
impl Row {
    fn valid(&self,p:&Rc<Leaf>)->bool {
        self.pane.as_ptr()==Rc::as_ptr(p) && self.generation==p.generation.get() && p.state.get()==self.state
    }
}
struct Panel {
    ui:Rc<Ui>,window:glib::WeakRef<gtk::Window>,picker:gtk::DropDown,ids:RefCell<Vec<i64>>,
    group:Cell<i64>,members:RefCell<HashSet<i64>>, list:gtk::Box,rows:RefCell<Vec<Row>>,
    arm:gtk::ToggleButton, banner:gtk::Label, input:gtk::TextView,note:gtk::Label,
    edit:gtk::Button,delete:gtk::Button,connect:gtk::Button,send:gtk::Button,interrupt:gtk::Button,
}
impl Panel {
    fn reload(self:&Rc<Self>,id:i64){
        let groups=match groups(&self.ui.db){Ok(v)=>v,Err(e)=>{self.note.set_text(&e.to_string());return}};
        self.ids.borrow_mut().clear();
        let mut names=vec!["Temporary · open SSH panes"];
        names.extend(groups.iter().map(|g|g.1.as_str()));
        self.picker.set_model(Some(&gtk::StringList::new(&names)));
        let index=groups.iter().position(|g|g.0==id).map_or(0,|i|i+1);
        self.picker.set_selected(index as u32);
        self.ids.replace(std::iter::once(0).chain(groups.iter().map(|g|g.0)).collect());
        self.select();
    }
    fn select(self:&Rc<Self>){
        let Some(id)=self.ids.borrow().get(self.picker.selected() as usize).copied() else{return};
        self.arm.set_active(false);
        self.input.buffer().set_text("");
        self.group.set(id);
        self.rows.borrow_mut().clear();
        self.edit.set_sensitive(id!=0);
        self.delete.set_sensitive(id!=0);
        self.connect.set_sensitive(id!=0);
        self.note.set_text("Authenticate each session and verify its shell prompt before selecting it.");
        self.refresh(true);
    }
    fn current(&self)->Vec<Rc<Leaf>>{
        let ids=self.members.borrow();
        panes().into_iter().filter(|p|self.group.get()==0 ||
            p.spec.zoom.item().is_some_and(|id|ids.contains(&id))).collect()
    }
    fn refresh(self:&Rc<Self>,force:bool){
        let ids=match members(&self.ui.db,self.group.get()){
            Ok(v)=>v,Err(e)=>{self.arm.set_active(false);self.note.set_text(&e.to_string());return}
        };
        let changed=ids!=*self.members.borrow();
        self.members.replace(ids);
        let live=self.current();
        let same={
            let rows=self.rows.borrow();
            rows.len()==live.len() && rows.iter().zip(&live).all(|(r,p)|r.valid(p))
        };
        if force || changed || !same {
            self.arm.set_active(false);
            self.rows.borrow_mut().clear();
            while let Some(child)=self.list.first_child(){self.list.remove(&child);}
            let mut active=HashSet::new();
            for p in &live {
                if let Some(id)=p.spec.zoom.item(){active.insert(id);}
                let row=padded(Horizontal,10,5);
                let check=gtk::CheckButton::new();
                check.set_sensitive(p.state.get()==State::Running);
                check.set_tooltip_text(Some("Include this pane in broadcast and disconnect actions"));
                row.append(&check);
                let col=gtk::Box::new(Vertical,3);
                let title=label(&describe(p));
                title.add_css_class("heading");
                col.append(&title);
                let stats=label("");
                col.append(&stats);
                row.append(&col);
                let go=button(&row,"Show");
                let weak=Rc::downgrade(p);
                go.connect_clicked(move |_|{
                    let Some(p)=weak.upgrade() else{return};
                    let Some(ws)=p.owner.upgrade() else{return};
                    if let (Some(t),Some(page))=(ws.book(),ws.page.upgrade()){
                        if let Some(n)=t.page_num(&page){
                            t.set_current_page(Some(n));ws.select(&p);
                            if let Some(win)=t.root().and_then(|v|v.downcast::<gtk::Window>().ok()){win.present();}
                            p.term.grab_focus();
                        }
                    }
                });
                let weak=Rc::downgrade(self);
                check.connect_toggled(move |_|if let Some(s)=weak.upgrade(){
                    s.arm.set_active(false);s.indicate();
                });
                self.rows.borrow_mut().push(Row{pane:Rc::downgrade(p),generation:p.generation.get(),check,stats,state:p.state.get()});
                self.list.append(&row);
            }
            if self.group.get()!=0 {
                if let Ok(all)=store::load(&self.ui.db){
                    for i in all.iter().filter(|i|self.members.borrow().contains(&i.id) && !active.contains(&i.id)){
                        self.list.append(&label(&format!("○  {}   ·   Disconnected",i.name)));
                    }
                }
            }
            if self.list.first_child().is_none(){
                self.list.append(&label("No SSH panes here. Open an SSH session or create a saved cluster."));
            }
            self.indicate();
        }
        for (r,p) in self.rows.borrow().iter().zip(live){
            let text=match p.state.get(){
                State::Ended=>"Ended".to_owned(),State::Starting=>"Starting…".to_owned(),
                State::Running=>p.monitor.as_ref().map(|m|m.snapshot()).unwrap_or_else(||"Running · monitoring off".into()),
            };
            if r.stats.text().as_str()!=text.as_str(){
                r.stats.set_text(&text);r.stats.set_tooltip_text(Some(&text));
            }
        }
    }
    fn indicate(&self){
        let all=panes();
        for p in &all {
            p.view.remove_css_class("tf-broadcast");
            if let Some(h)=header(p){h.remove_css_class("tf-broadcast");}
        }
        let armed=self.arm.is_active();
        let mut n=0;
        for r in self.rows.borrow().iter().filter(|r|r.check.is_active()){
            n+=1;
            if armed {
                if let Some(p)=r.pane.upgrade(){
                    p.view.add_css_class("tf-broadcast");
                    if let Some(h)=header(&p){h.add_css_class("tf-broadcast");}
                }
            }
        }
        self.arm.set_sensitive(n>0);
        self.send.set_sensitive(armed && n>0);
        self.interrupt.set_sensitive(armed && n>0);
        if armed {
            self.banner.add_css_class("tf-live");
            self.banner.set_text(&format!("BROADCAST ACTIVE · {n} panes · Esc to stop"));
        }else{
            self.banner.remove_css_class("tf-live");
            self.banner.set_text(&format!("Broadcast off · {n} selected"));
        }
    }
    fn targets(&self,all:bool)->Option<Vec<Rc<Leaf>>>{
        if members(&self.ui.db,self.group.get()).ok().as_ref()!=Some(&*self.members.borrow()){return None}
        let live=self.current();
        let rows=self.rows.borrow();
        if live.len()!=rows.len() || !rows.iter().zip(&live).all(|(r,p)|r.valid(p)){return None}
        let targets:Vec<_>=rows.iter().zip(live).filter(|(r,_)|
            if all {r.state!=State::Ended}else{r.check.is_active() && r.state==State::Running}
        ).map(|(_,p)|p).collect();
        (!targets.is_empty()).then_some(targets)
    }
    fn dispatch(self:&Rc<Self>,close:bool,all:bool,interrupt:bool){
        if !close && !self.arm.is_active(){return}
        let Some(win)=self.window.upgrade() else{return};
        let Some(targets)=self.targets(all) else{
            self.arm.set_active(false);self.note.set_text("No matching live panes or sessions changed. Check the list again.");return
        };
        let buffer=self.input.buffer();
        let command=buffer.text(&buffer.start_iter(),&buffer.end_iter(),false);
        let payload=if close {vec![]} else if interrupt {vec![3]} else {
            let Some(data)=encode(command.as_str()) else{self.note.set_text("Enter a command up to 16 KiB without control characters.");return};
            data
        };
        let names=targets.iter().map(describe).collect::<Vec<_>>().join("\n");
        let ids:Vec<_>=targets.iter().map(|p|(Rc::downgrade(p),p.generation.get())).collect();
        let weak=Rc::downgrade(self);
        let apply=move ||{
            let Some(s)=weak.upgrade() else{return};
            if !close && !s.arm.is_active(){return}
            let valid=s.targets(all).filter(|list|list.len()==ids.len() && list.iter().zip(&ids).all(|(p,(w,g))|
                Rc::as_ptr(p)==w.as_ptr() && p.generation.get()==*g));
            let Some(list)=valid else{s.arm.set_active(false);s.note.set_text("Recipients changed. Action cancelled.");return};
            if close {s.arm.set_active(false);}
            let count=list.len();
            for p in list {
                if close {
                    if let Some(ws)=p.owner.upgrade(){
                        if p.view.parent().is_some_and(|v|v.is::<gtk::Paned>()){ws.remove_pane(&p);}
                        else if let Some(page)=ws.page.upgrade(){
                            if let Some(book)=crate::detach::home(&page){book.remove_page(book.page_num(&page));}
                        }
                    }
                } else {p.term.feed_child(&payload);}
            }
            if !close && !interrupt {s.input.buffer().set_text("");}
            s.note.set_text(&format!("{} · {count} panes",if close {"Closed"}else{"Input sent"}));
            s.refresh(false);
        };
        if close {ask(&win,"Disconnect these SSH panes?",&names,"Disconnect",apply);}
        else if !interrupt && command.contains('\n'){
            ask(&win,"Send multiple lines to these panes?",&format!("{names}\n\n{command}"),"Send",apply);
        }else{apply();}
    }
}
fn encode(command:&str)->Option<Vec<u8>>{
    if command.trim().is_empty() || command.len()>16384 ||
        command.chars().any(|c|c.is_control() && c!='\n'){return None}
    let mut data=command.trim_end_matches('\n').replace('\n',"\r").into_bytes();
    data.push(13);
    Some(data)
}
fn header(p:&Leaf)->Option<gtk::Widget>{
    let ws=p.owner.upgrade()?;
    ws.book()?.tab_label(&ws.page.upgrade()?)
}
fn describe(p:&Rc<Leaf>)->String{
    let host=p.spec.remote.as_ref().map(|r|r.title()).unwrap_or_default();
    format!("{}   ·   {}",p.spec.title,host)
}

impl Panel {
    fn editor(self:&Rc<Self>,new:bool){
        self.arm.set_active(false);
        let Some(win)=self.window.upgrade() else{return};
        let id=if new {0}else{self.group.get()};
        let all=match store::load(&self.ui.db){Ok(v)=>v,Err(e)=>{self.note.set_text(&e.to_string());return}};
        let dialog=gtk::Window::builder().title(if new {"New SSH cluster"}else{"Edit SSH cluster"})
            .transient_for(&win).modal(true).destroy_with_parent(true).default_width(570).default_height(530).build();
        let body=padded(Vertical,10,14);
        let name=gtk::Entry::new();
        name.set_placeholder_text(Some("Cluster name"));
        name.set_max_length(100);
        if id!=0 {
            if let Ok(n)=self.ui.db.query_row("SELECT name FROM clusters WHERE id=?",[id],|r|r.get::<_,String>(0)){name.set_text(&n);}
        }
        body.append(&name);
        let search=gtk::SearchEntry::new();
        search.set_placeholder_text(Some("Filter by folder, profile or host"));
        body.append(&search);
        let list=padded(Vertical,5,6);
        let mut choices=Vec::new();
        let chosen:HashSet<_>=self.rows.borrow().iter().filter(|r|r.check.is_active())
            .filter_map(|r|r.pane.upgrade()?.spec.zoom.item()).collect();
        for i in &all {
            let Some(r)=i.remote.as_ref().filter(|r|ssh(r)) else{continue};
            let chain=path(i,&all);
            let mut names:Vec<_>=chain.iter().map(|(_,n)|n.as_str()).collect();
            names.push(&i.name);
            let text=format!("{}   ·   {}",names.join(" / "),r.title());
            let check=gtk::CheckButton::with_label(&text);
            check.set_active(if new {chosen.contains(&i.id)}else{self.members.borrow().contains(&i.id)});
            list.append(&check);
            choices.push((i.id,check,text.to_lowercase(),chain));
        }
        let choices=Rc::new(choices);
        let filters=choices.clone();
        search.connect_search_changed(move |s|{
            let q=s.text().to_lowercase();
            for (_,b,text,_) in filters.iter(){b.set_visible(text.contains(&q));}
        });
        let folders:Vec<_>=all.iter().filter(|f|f.remote.is_none()).collect();
        if !folders.is_empty(){
            let row=gtk::Box::new(Horizontal,6);
            let labels:Vec<_>=folders.iter().map(|f|{
                let mut names=path(f,&all).into_iter().map(|(_,name)|name).collect::<Vec<_>>();
                names.push(f.name.clone());names.join(" / ")
            }).collect();
            let ids:Vec<_>=folders.iter().map(|f|f.id).collect();
            let picker=gtk::DropDown::from_strings(&labels.iter().map(String::as_str).collect::<Vec<_>>());
            picker.set_hexpand(true);
            row.append(&picker);
            let add=button(&row,"Add folder");
            add.set_tooltip_text(Some("Include current SSH profiles in this folder and its subfolders"));
            let c=choices.clone();
            add.connect_clicked(move |_|if let Some(folder)=ids.get(picker.selected() as usize){
                for (_,b,_,ancestors) in c.iter(){
                    if ancestors.iter().any(|(i,_)|i==folder){b.set_active(true);}
                }
            });
            body.append(&row);
        }
        body.append(&gtk::ScrolledWindow::builder().child(&list).vexpand(true).build());
        let error=label("");
        body.append(&error);
        let row=gtk::Box::new(Horizontal,6);
        row.set_halign(gtk::Align::End);
        let cancel=button(&row,"Cancel");
        let commit=button(&row,"Save cluster");
        commit.add_css_class("suggested-action");
        body.append(&row);
        dialog.set_child(Some(&body));
        crate::escape_cancels(&dialog,&cancel);
        let w=dialog.downgrade();
        cancel.connect_clicked(move |_|if let Some(w)=w.upgrade(){w.close();});
        let w=dialog.downgrade();
        let s=self.clone();
        commit.connect_clicked(move |_|{
            let text=name.text();
            if text.trim().is_empty() || text.chars().any(char::is_control){error.set_text("Enter a cluster name.");return}
            let ids=choices.iter().filter(|(_,b,_,_)|b.is_active()).map(|v|v.0).collect::<Vec<_>>();
            match save(&s.ui.db,id,text.trim(),&ids){
                Ok(key)=>{s.reload(key);if let Some(w)=w.upgrade(){w.close();}}
                Err(e)=>error.set_text(&e.to_string()),
            }
        });
        dialog.present();
    }
    fn connect_missing(self:&Rc<Self>){
        self.arm.set_active(false);
        let existing:HashSet<_>=self.current().iter().filter(|p|p.state.get()!=State::Ended)
            .filter_map(|p|p.spec.zoom.item()).collect();
        let all=match store::load(&self.ui.db){Ok(v)=>v,Err(e)=>{self.note.set_text(&e.to_string());return}};
        let mut n=0;
        for i in all {
            if !self.members.borrow().contains(&i.id) || existing.contains(&i.id){continue}
            if let Some(r)=i.remote.filter(ssh){
                super::ssh(&self.ui.tabs,&format!("SSH · {}",i.name),&r,i.id);
                n+=1;
            }
        }
        self.refresh(false);
        self.note.set_text(&format!("Opened {n} SSH tabs. Complete login in each terminal before selecting recipients."));
        if n>0 {if let Some(w)=self.ui.window.upgrade(){w.present();}}
    }
    fn delete_group(self:&Rc<Self>){
        self.arm.set_active(false);
        let Some(w)=self.window.upgrade() else{return};
        let id=self.group.get();
        let s=self.clone();
        ask(&w,"Delete this cluster?","Saved profiles and open sessions will be kept.","Delete",move ||{
            match s.ui.db.execute("DELETE FROM clusters WHERE id=?",[id]){
                Ok(_)=>s.reload(0),Err(e)=>s.note.set_text(&e.to_string())
            }
        });
    }
}
pub fn bind_escape(parent:&gtk::ApplicationWindow){
    let keys=gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(|_,key,_,_|{
        if key==gtk::gdk::Key::Escape {
            if let Some(s)=OPEN.with(|o|o.borrow().upgrade()).filter(|p|p.arm.is_active()){
                s.arm.set_active(false);
                return glib::Propagation::Stop
            }
        }
        glib::Propagation::Proceed
    });
    parent.add_controller(keys);
}
pub fn show(ui:&Rc<Ui>,parent:&gtk::ApplicationWindow){
    if let Some(w)=OPEN.with(|o|o.borrow().upgrade()).and_then(|s|s.window.upgrade()){w.present();return}
    let win=gtk::Window::builder().title("SSH clusters · TermForge").transient_for(parent)
        .destroy_with_parent(true).default_width(860).default_height(570).build();
    crate::icons::window(&win);
    let body=padded(Vertical,10,14);
    let top=gtk::Box::new(Horizontal,6);
    let picker=gtk::DropDown::from_strings(&["Temporary · open SSH panes"]);
    picker.set_hexpand(true);
    top.append(&picker);
    let new=button(&top,"New");
    let edit=button(&top,"Edit");
    let delete=button(&top,"Delete");
    body.append(&top);
    let actions=gtk::Box::new(Horizontal,6);
    let connect=button(&actions,"Connect missing");
    let disconnect=button(&actions,"Disconnect all");
    let selected=button(&actions,"Disconnect selected");
    let reset=button(&actions,"Clear selection");
    body.append(&actions);
    let list=gtk::Box::new(Vertical,4);
    body.append(&gtk::ScrolledWindow::builder().child(&list).vexpand(true).has_frame(true).build());
    let note=label("");
    body.append(&note);
    let bar=gtk::Box::new(Horizontal,8);
    let banner=label("");
    bar.append(&banner);
    let arm=gtk::ToggleButton::with_label("Enable broadcast");
    bar.append(&arm);
    body.append(&bar);
    body.append(&label("Commands only · Verify every prompt first. Never enter passwords here. Ctrl+Enter sends."));
    let input=gtk::TextView::builder().monospace(true).wrap_mode(gtk::WrapMode::Char).build();
    body.append(&gtk::ScrolledWindow::builder().min_content_height(80).has_frame(true).child(&input).build());
    let buttons=gtk::Box::new(Horizontal,8);
    buttons.set_halign(gtk::Align::End);
    let interrupt=button(&buttons,"Send Ctrl+C");
    let send=button(&buttons,"Send command");
    send.add_css_class("suggested-action");
    body.append(&buttons);
    win.set_child(Some(&body));
    let panel=Rc::new(Panel{ui:ui.clone(),window:win.downgrade(),picker,ids:RefCell::default(),
        group:Cell::new(0),members:RefCell::default(),list,rows:RefCell::default(),
        arm,banner,input,note,edit,delete,connect,send,interrupt});
    OPEN.with(|o|o.replace(Rc::downgrade(&panel)));
    macro_rules! click {
        ($button:expr,$s:ident,$action:expr)=>{{
            let weak=Rc::downgrade(&panel);
            $button.connect_clicked(move |_|if let Some($s)=weak.upgrade(){$action});
        }};
    }
    click!(new,s,s.editor(true));
    click!(panel.edit,s,s.editor(false));
    click!(panel.delete,s,s.delete_group());
    click!(panel.connect,s,s.connect_missing());
    click!(selected,s,s.dispatch(true,false,false));
    click!(disconnect,s,s.dispatch(true,true,false));
    click!(reset,s,s.refresh(true));
    click!(panel.send,s,s.dispatch(false,false,false));
    click!(panel.interrupt,s,s.dispatch(false,false,true));
    let weak=Rc::downgrade(&panel);
    panel.picker.connect_selected_notify(move |_|if let Some(s)=weak.upgrade(){s.select();});
    let weak=Rc::downgrade(&panel);
    panel.arm.connect_toggled(move |_|if let Some(s)=weak.upgrade(){s.indicate();});
    let weak=Rc::downgrade(&panel);
    let keys=gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    keys.connect_key_pressed(move |_,key,_,mods|{
        if let Some(s)=weak.upgrade(){
            if key==gtk::gdk::Key::Escape {
                if s.arm.is_active(){s.arm.set_active(false);}
                else if let Some(w)=s.window.upgrade(){w.close();}
                return glib::Propagation::Stop
            }
            if key==gtk::gdk::Key::Return && mods==gtk::gdk::ModifierType::CONTROL_MASK && s.input.has_focus(){
                s.dispatch(false,false,false);
                return glib::Propagation::Stop
            }
        }
        glib::Propagation::Proceed
    });
    win.add_controller(keys);
    panel.reload(0);
    let weak=Rc::downgrade(&panel);
    glib::timeout_add_local(Duration::from_millis(750),move ||{
        let Some(s)=weak.upgrade() else{return glib::ControlFlow::Break};
        s.refresh(false);
        glib::ControlFlow::Continue
    });
    win.connect_hide(move |_|{panel.arm.set_active(false);});
    win.present();
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn command_lines(){
        assert_eq!(encode("uptime\ndf -h\n").unwrap().as_slice(),b"uptime\rdf -h\r");
        for bad in [""," \n","text\rmore","\x1b[A","\x03"]{assert!(encode(bad).is_none());}
    }
    #[test]
    fn saved_groups()->rusqlite::Result<()>{
        let db=Connection::open_in_memory()?;
        store::init(&db)?;
        db.execute("INSERT INTO items(name,target) VALUES('Demo','test')",[])?;
        let id=save(&db,0,"Ops",&[1])?;
        assert!(save(&db,id,"Changed",&[77]).is_err());
        assert_eq!(groups(&db)?[0].1,"Ops");
        assert_eq!(members(&db,id)?.len(),1);
        db.execute("DELETE FROM items",[])?;
        assert!(members(&db,id)?.is_empty());
        Ok(())
    }
}
