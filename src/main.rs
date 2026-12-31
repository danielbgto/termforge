mod canvas;
mod embedded;
mod smb;
mod vnc;
mod domain;
mod web;
mod record;
mod journal;
mod look;
mod passwords;
mod hops;
mod me;
mod monitor;
mod icons;
mod removal;
mod zoom;
mod appearance;
mod available;
mod editor;
mod engine;
mod highlight;
mod relay;
mod picture;
mod prefs;
mod tray;
mod moba;
mod custom;
mod rdp;
mod rdp_options;
mod importer;
mod export;
mod restore;
mod auth;
mod trust;
mod conflict;
mod mount;
mod files;
mod store;
mod catalog;
mod detach;
mod drawer;
mod tip;
mod session;
mod sftp;
mod shelf;
mod ssh_options;
use gtk::{gio, glib, prelude::*, Orientation::{Horizontal, Vertical}};
mod terminal;
mod tab_nav;
mod about;
mod foreground;
use session::Remote;

fn main() -> glib::ExitCode {
    embedded::worker_entry();
    relay::entry();
    auth::askpass_entry();
    me::started();
    let app = gtk::Application::builder().application_id("io.github.danielbgto.TermForge").build();
    app.connect_activate(|app| {
        if let Some(window) = app.active_window().or_else(||app.windows().into_iter().next()) {
            window.unminimize();
            window.present();
        } else {
            build(app);
        }
    });
    let result=app.run();
    domain::cleanup();
    engine::cleanup();
    result
}

// Before 0.31.0 the application had another ID, so the desktop does not see that
// both are the same program. Two of them must not share one database.
fn older_version_runs() -> bool {
    use glib::variant::ToVariant;
    gio::bus_get_sync(gio::BusType::Session,gio::Cancellable::NONE).and_then(|bus|bus.call_sync(
        Some("org.freedesktop.DBus"),"/org/freedesktop/DBus","org.freedesktop.DBus","NameHasOwner",
        Some(&("io.local.TermForge",).to_variant()),None,gio::DBusCallFlags::NONE,2000,gio::Cancellable::NONE))
        .ok().and_then(|reply|reply.get::<(bool,)>()).is_some_and(|(owned,)|owned)
}

fn padded(direction: gtk::Orientation, gap: i32, margin: i32) -> gtk::Box {
    let b = gtk::Box::new(direction, gap);
    b.set_margin_top(margin);
    b.set_margin_bottom(margin);
    b.set_margin_start(margin);
    b.set_margin_end(margin);
    b
}

fn popup(parent:&impl IsA<gtk::Widget>, x:f64, y:f64, entries:&[(&str,&str)]) {
    zoom::with_owner(available::update);
    let model=gio::Menu::new();
    for &(title,id) in entries {
        model.append(Some(title),Some(&format!("win.{id}")));
    }
    let menu=gtk::PopoverMenu::from_model(Some(&model));
    menu.set_parent(parent);
    menu.set_pointing_to(Some(&gtk::gdk::Rectangle::new(x as i32,y as i32,1,1)));
    menu.connect_closed(|menu| {
        let pop=menu.clone();
        glib::idle_add_local_once(move || pop.unparent());
    });
    menu.popup();
    release(parent,x,y);
}
// A menu or a drag gets the release of the button. The row below would then stay
// coloured as pressed until the next click on it.
fn release(parent:&impl IsA<gtk::Widget>,x:f64,y:f64) {
    let mut part=parent.pick(x,y,gtk::PickFlags::DEFAULT);
    while let Some(w)=part {w.unset_state_flags(gtk::StateFlags::ACTIVE);part=w.parent();}
}

fn tool(id:&str,icon:&str,label:&str,show:bool)->gtk::Button {
    let b=gtk::Button::new();
    let contents=gtk::Box::new(Horizontal,5);
    let picture=icons::image(icon);
    picture.add_css_class(&format!("tf-{id}"));
    contents.append(&picture);
    if show {contents.append(&gtk::Label::new(Some(label)));}
    b.set_child(Some(&contents));
    b.set_tooltip_text(Some(label));
    b.set_action_name(Some(&format!("win.{id}")));
    b.add_css_class(if id=="connect" {"suggested-action"} else {"flat"});
    b
}

fn local(tabs: &gtk::Notebook) {
    terminal::local(tabs);
}

use std::{cell::RefCell, rc::Rc};
use store::Item;

struct Ui {
    window: glib::WeakRef<gtk::ApplicationWindow>,
    db: rusqlite::Connection,
    list:gtk::ListView,
    selection:gtk::SingleSelection,
    model:gio::ListStore,
    index:RefCell<catalog::Catalog>,
    objects:RefCell<Vec<glib::BoxedAnyObject>>,
    styles:RefCell<Option<prefs::Settings>>,
    flat:std::cell::Cell<bool>,
    // A search in the tree: matches below their folders, all open.
    searching:std::cell::Cell<bool>,
    // Folders closed in the results. Another search text opens them again.
    shut:RefCell<(String,std::collections::HashSet<i64>)>,
    before_filter:std::cell::Cell<Option<(Option<i64>,f64)>>,
    search: gtk::SearchEntry,
    stars: gtk::ToggleButton,
    tree: gtk::ToggleButton,
    recent: gtk::ToggleButton,
    history: RefCell<Vec<i64>>,
    details: gtk::Label,
    count: gtk::Label,
    heading:gtk::Label,
    stats:gtk::Box,
    rows: RefCell<Vec<usize>>,
    tabs: gtk::Notebook,
    tab_keys: std::cell::Cell<(bool,bool)>,
    note: gtk::Label,
}

// Dialog-local only. Focused controls and popovers handle Escape first.
fn escape_cancels(window:&gtk::Window, cancel:&gtk::Button) {
    let keys=gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Bubble);
    let button=cancel.downgrade();
    keys.connect_key_pressed(move |_,key,_,state| {
        if key!=gtk::gdk::Key::Escape || state.intersects(gtk::accelerator_get_default_mod_mask()) {
            return glib::Propagation::Proceed;
        }
        if let Some(b)=button.upgrade() {
            if b.is_sensitive() {b.emit_clicked();}
        }
        glib::Propagation::Stop
    });
    window.add_controller(keys);
}

impl Ui {
    fn selected(&self) -> Option<Item> {
        let index=*self.rows.borrow().get(self.selection.selected() as usize)?;
        self.index.borrow().items.get(index).cloned()
    }

    fn refresh(&self,select:Option<i64>){
        let data=store::load(&self.db).and_then(|items|store::folded(&self.db).map(|ids|catalog::Catalog::new(items,ids)));
        let index=match data {
            Ok(v)=>v, Err(e)=>{self.note.set_text(&e.to_string());return}
        };
        self.styles.replace(Some(prefs::Settings::load(self)));
        self.objects.replace((0..index.items.len()).map(glib::BoxedAnyObject::new).collect());
        self.index.replace(index);
        self.filter_rows(select,true);
        available::soon();
    }

    fn filter_rows(&self,select:Option<i64>,rebuild:bool){
        let query=self.search.text();
        let recent=self.recent.is_active();
        let stars=self.stars.is_active();
        let flat=recent || stars;
        let searching=!flat && !query.trim().is_empty();
        let restore=if rebuild {
            self.before_filter.set(None);
            None
        }else if query.trim().is_empty(){
            self.before_filter.take()
        }else{
            if self.before_filter.get().is_none(){
                let offset=self.list.vadjustment().map_or(0.,|a|a.value());
                self.before_filter.set(Some((select,offset)));
            }
            None
        };
        let select=select.or_else(||restore.and_then(|(old,_)|old));
        let index=self.index.borrow();
        let mut rows=index.filter(&query,stars,recent.then_some(self.history.borrow().as_slice()));
        let shown=rows.iter().filter(|&&i|index.items[i].remote.is_some()).count();
        if self.shut.borrow().0!=query.as_str() {self.shut.replace((query.to_string(),Default::default()));}
        if searching {index.collapse(&mut rows,&self.shut.borrow().1);}
        let pos=rows.iter().position(|&i|select==Some(index.items[i].id));
        self.count.set_text(&format!("{shown} / {} connections",index.total));
        let changed=(self.flat.replace(flat)!=flat) | (self.searching.replace(searching)!=searching);
        if changed && !rebuild {
            // Different labels, arrows and indentation require a fresh bind.
            self.objects.replace((0..index.items.len()).map(glib::BoxedAnyObject::new).collect());
        }
        if rebuild || changed || *self.rows.borrow()!=rows {
            let objects=self.objects.borrow();
            let entries:Vec<_>=rows.iter().map(|&i|objects[i].clone()).collect();
            self.rows.replace(rows);
            self.model.splice(0,self.model.n_items(),&entries);
        }
        self.selection.set_selected(pos.map_or(gtk::INVALID_LIST_POSITION,|i|i as u32));
        if let Some((_,offset))=restore {
            self.restore_offset(offset);
        }
        self.note.set_text(if self.model.n_items()==0 {
            if recent && query.is_empty() {"No history this run"} else if flat || searching {"No matches"} else {"Use New or Folder to get started"}
        } else if self.single_click() {"Click to open"} else {"Double-click to open"});
        self.update_details();
    }

    fn bind_row(&self,row:&gtk::ListItem){
            let Some(obj)=row.item().and_then(|v|v.downcast::<glib::BoxedAnyObject>().ok()) else{return};
            let i=*obj.borrow::<usize>();
            let index=self.index.borrow();
            let Some(x)=index.items.get(i) else{return};
            let flat=self.flat.get();
            let closed=if self.searching.get() {self.shut.borrow().1.contains(&x.id)} else {index.folded.contains(&x.id)};
            let depth=if flat {0}else{index.depth[i]};
            let style=self.styles.borrow();
            let Some(options)=style.as_ref() else{return};
            let spacing=if options.on("compact") {2} else {5};
            let folder=x.remote.is_none();
            let icon=match &x.remote {
                None if closed=>"folder-symbolic",
                None=>"folder-open-symbolic",
                Some(r) if r.target.starts_with("smb://")=>"folder-remote-symbolic",
                Some(r) if r.target.starts_with("vnc:")=>"vnc",
                Some(r) if r.target=="local-shell:"=>"local",
                Some(r) if r.web_url().is_some()=>"web-browser-symbolic",
                Some(r) if r.rdp.is_some()=>"computer-symbolic",
                Some(r) if r.target.starts_with("asbru:")=>"dialog-warning-symbolic",
                Some(r) if r.custom()=>"utilities-terminal-symbolic",
                Some(r) if !r.jump.is_empty()=>"network-transmit-receive-symbolic",
                _=>"network-server-symbolic",
            };
            let line=gtk::Box::new(Horizontal,6);
            line.set_margin_start(5+15*depth.min(12) as i32);
            line.set_margin_end(6);
            line.set_margin_top(spacing);
            line.set_margin_bottom(spacing);
            if depth>0 && !flat && options.on("tree_lines") {
                let guide=gtk::DrawingArea::new();
                let width=depth.min(12) as i32*15;
                line.set_margin_start(5);
                guide.set_content_width(width);
                guide.set_draw_func(move |_,cr,w,h|{
                    cr.set_source_rgba(0.52,0.55,0.60,0.70);
                    cr.set_line_width(1.);
                    for pos in (0..w).step_by(15) {
                        cr.move_to(pos as f64+7.5,0.);
                        cr.line_to(pos as f64+7.5,h as f64);
                    }
                    cr.move_to(w as f64-7.5,(h/2) as f64+0.5);
                    cr.line_to(w as f64,(h/2) as f64+0.5);
                    let _=cr.stroke();
                });
                line.append(&guide);
            }
            if folder && !flat {
                line.append(&gtk::Image::from_icon_name(if closed {"pan-end-symbolic"} else {"pan-down-symbolic"}));
            } else if !flat {line.set_margin_start(line.margin_start()+22);}
            // Folders keep their picture: open and closed look different.
            let kind=if folder {0} else {options.get("icon_kind")};
            line.append(&icons::connection(icon,options.on("icon_style"),kind));
            let name=if flat {index.paths[i].clone()} else {x.name.clone()};
            let label=gtk::Label::new(Some(&name));
            label.set_xalign(0.0);
            label.set_hexpand(true);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            if folder {label.add_css_class("heading");}
            let tint=x.remote.as_ref().map(|r|if r.key.is_empty() {
                ("plain",options.get("plain_tint"))
            } else {("saved",options.get("saved_tint"))});
            options.1.label(&label,"tree",tint);
            line.append(&label);
            if x.favorite {line.append(&gtk::Image::from_icon_name("starred-symbolic"));}
            if options.on("tips") {
                let tip=match &x.remote {
                    Some(r)=>tip::connection(&x.name,r,&index.paths[i],options.get("tip_size")),
                    None=>tip::folder(&x.name,&index.paths[i]),
                };
                tip::attach(&line,tip);
            }
            line.set_widget_name(&format!("tf-item-{i}"));
            row.set_child(Some(&line));
    }

    fn single_click(&self)->bool {
        self.styles.borrow().as_ref().is_some_and(|s|s.on("single"))
    }

    fn row_at(&self,x:f64,y:f64)->Option<(u32,i64)> {
        let mut w=self.list.pick(x,y,gtk::PickFlags::DEFAULT)?;
        // Padding belongs to the ListView row wrapper, outside our indented box.
        while w!=*self.list.upcast_ref::<gtk::Widget>() {
            for child in [Some(w.clone()),w.first_child()].into_iter().flatten() {
                if let Some(i)=child.widget_name().strip_prefix("tf-item-").and_then(|s|s.parse::<usize>().ok()){
                    let pos=self.rows.borrow().iter().position(|&v|v==i)?;
                    return Some((pos as u32,self.index.borrow().items.get(i)?.id))
                }
            }
            w=w.parent()?;
        }
        None
    }

    fn select_at(&self,x:f64,y:f64){
        self.selection.set_selected(self.row_at(x,y).map_or(gtk::INVALID_LIST_POSITION,|r|r.0));
    }

    fn restore_offset(&self,offset:f64){
        // Reapply after GTK has allocated the refreshed model and updated its bounds.
        let first=std::cell::Cell::new(true);
        self.list.add_tick_callback(move |view,_|{
            if let Some(a)=view.vadjustment(){a.set_value(offset);}
            if first.replace(false) {glib::ControlFlow::Continue} else {glib::ControlFlow::Break}
        });
    }

    fn update_details(&self) {
        let text=match self.selected() {
            Some(Item{remote:Some(r),..})=>{
                let mut summary=if r.custom() || r.rdp.is_some() {r.title()} else {format!("SSH · {}",r.title())};
                if !r.jump.is_empty() {summary.push_str(&format!(" · via {}",r.jump));}
                summary
            },
            Some(x)=>format!("Folder · {}",x.name),
            None=>"Select a connection".into()
        };
        self.details.set_text(&text);
        self.details.set_tooltip_text(Some(&text));
    }

    fn activate(&self, transfer: bool) {
        let Some(item) = self.selected() else {
            self.note.set_text("Select a connection or folder"); return;
        };
        if let Some(r) = item.remote {
            if !transfer || (!r.custom() && r.rdp.is_none()) {
                let mut history=self.history.borrow_mut();
                history.retain(|id|*id!=item.id);
                history.insert(0,item.id);
                history.truncate(prefs::Settings::load(self).get("history_limit") as usize);
                available::soon();
            }
            if r.target.starts_with("smb://") {
                if transfer {self.note.set_text("SFTP requires an SSH profile.");}
                else {smb::open(self,&r);}
            } else if r.target.starts_with("vnc:") {
                if transfer {self.note.set_text("SFTP requires an SSH profile.");}
                else {vnc::open(self,&item.name,&r,item.id);}
            } else if r.web_url().is_some() {
                if transfer {self.note.set_text("SFTP requires an SSH profile.");}
                else {web::open(self,&item.name,&r,item.id);}
            } else if r.target=="local-shell:" && !transfer {terminal::saved_local(&self.tabs,item.id,&item.name,&r.profile);} else if r.custom() {
                if transfer {self.note.set_text("SFTP requires an SSH profile.");}
                else {custom::review(self,&item.name,&r,item.id);}
            } else if r.rdp.is_some() {
                if transfer {self.note.set_text("SFTP requires an SSH profile.");}
                else {rdp::launch(&self.tabs,&self.note,&item.name,&r,item.id);}
            } else if transfer {
                files::open(&self.tabs,&item.name,&r);
            } else {
                terminal::ssh(&self.tabs, &format!("SSH · {}",item.name), &r,item.id);
            }
        } else {
            if self.searching.get() {
                let offset=self.list.vadjustment().map(|a|a.value());
                {
                    let shut=&mut self.shut.borrow_mut().1;
                    if !shut.remove(&item.id) {shut.insert(item.id);}
                }
                // The list keeps the widgets of known objects. New ones get the right arrow.
                let count=self.index.borrow().items.len();
                self.objects.replace((0..count).map(glib::BoxedAnyObject::new).collect());
                self.rows.borrow_mut().clear();
                self.filter_rows(Some(item.id),false);
                if let Some(value)=offset {self.restore_offset(value);}
                return;
            }
            let filtered=!self.tree.is_active() || !self.search.text().is_empty();
            let result=if filtered {store::reveal(&self.db,item.id,true)} else {store::toggle_folder(&self.db,item.id)};
            if let Err(e)=result {
                self.note.set_text(&e.to_string());return;
            }
            if filtered {
                self.tree.set_active(true);
                self.search.set_text("");
            }
            let offset=self.list.vadjustment().map(|a|a.value());
            self.refresh(Some(item.id));
            if let Some(value)=offset.filter(|_|!filtered){self.restore_offset(value);}
        }
    }

    fn remove_secret(&self,key:String) {
        if key.is_empty() {return;}
        let note=self.note.clone();
        files::worker(move || auth::clear(&key),move |result| {
            if let Err(e)=result {note.set_text(&e);}
        });
    }

    fn commit(&self, x:&Item, previous:&Item, d:&gtk::Window, error:&gtk::Label) {
        let current=x.remote.as_ref().map(Remote::keys).unwrap_or_default();
        let old=previous.remote.as_ref().map(Remote::keys).unwrap_or_default();
        match store::save(&self.db,x) {
            Ok(id) => {
                self.search.set_text("");
                self.tree.set_active(true);
                let reveal=store::reveal(&self.db,id,false);
                self.refresh(Some(id));
                if let Err(e)=reveal {self.note.set_text(&format!("Saved, but could not reveal the item · {e}"));}
                for key in old.difference(&current) {self.remove_secret(key.clone());}
                d.close();
            }
            Err(e)=>{
                for key in current.difference(&old) {self.remove_secret(key.clone());}
                error.set_text(&e.to_string());
            }
        }
    }

    fn editor(self: &Rc<Self>, mode: &str) {
        let Some(window) = self.window.upgrade() else { return };
        let picked = self.selected();
        let sftp_only = mode == "sftp-other";
        let quick = mode == "quick" || sftp_only;
        let mut item = if mode == "edit" || mode == "duplicate" || mode == "delete" {
            let Some(x) = picked else { self.note.set_text("Select an item first"); return };
            x
        } else {
            Item { id:0, parent:picked.and_then(|x| if x.remote.is_none() {Some(x.id)} else {x.parent}),
                name:String::new(), remote:None, favorite:false }
        };
        if mode == "duplicate" {
            if item.remote.is_none() { self.note.set_text("Select a connection"); return; }
            item.id = 0;
            if let Some(r)=item.remote.as_mut() {r.key.clear();r.profile.hop_keys.clear();}
            item.name.push_str(" copy");
        }
        let folder = mode == "folder" || (mode == "edit" && item.remote.is_none());
        let title = match mode {
            "sftp-other" => "Open SFTP to a host", "quick" => "Quick connect", "edit" => "Edit", "delete" => "Delete",
            "folder" => "New folder", "duplicate" => "Duplicate connection", _ => "New connection",
        };
        let d = gtk::Window::builder().destroy_with_parent(true).transient_for(&window).modal(true)
            .title(title).default_width(420).build();
        icons::window(&d);
        let body = padded(Vertical,8,16);
        d.set_child(Some(&body));
        let actions = gtk::Box::new(Horizontal,8);
        actions.set_halign(gtk::Align::End);
        let cancel = gtk::Button::with_label("Cancel");
        let weak = d.downgrade();
        cancel.connect_clicked(move |_| { if let Some(d) = weak.upgrade() { d.close(); } });
        escape_cancels(&d,&cancel);
        actions.append(&cancel);
        let ui = self.clone();
        if mode == "delete" {
            let plan=match removal::Plan::preview(&ui.db,item.id) {
                Ok(plan)=>plan,
                Err(e)=>{ui.note.set_text(&e);return;}
            };
            let folder=plan.folder();
            let kind=if folder {"folder"} else {"connection"};
            let heading=gtk::Label::new(Some(&format!("Delete {kind} “{}”?",plan.title())));
            heading.add_css_class("heading");
            heading.set_wrap(true);
            heading.set_max_width_chars(48);
            heading.set_xalign(0.);
            body.append(&heading);
            let mut summary=if folder {
                format!("Connections: {}     Subfolders: {}\n",plan.connections(),plan.subfolders())
            } else {String::new()};
            if plan.passwords()>0 {
                summary.push_str(&format!("Saved passwords to remove from the keyring: {}\n",plan.passwords()));
            }
            summary.push_str("This permanently removes the saved entries from TermForge. Open sessions and remote files are unaffected.");
            let details=gtk::Label::new(Some(&summary));
            details.set_wrap(true);
            details.set_max_width_chars(48);
            details.set_xalign(0.);
            body.append(&details);
            let confirm=gtk::CheckButton::with_label("Delete this folder and everything inside it");
            if folder {body.append(&confirm);}
            let error=gtk::Label::new(None);
            error.set_visible(false);
            error.set_wrap(true);
            error.set_max_width_chars(48);
            error.add_css_class("error");
            body.append(&error);
            let delete=gtk::Button::with_label(if folder {"Delete folder"} else {"Delete connection"});
            delete.add_css_class("destructive-action");
            delete.set_sensitive(!folder);
            let button=delete.downgrade();
            confirm.connect_toggled(move |check|if let Some(b)=button.upgrade(){b.set_sensitive(check.is_active());});
            actions.append(&delete);
            body.append(&actions);
            let weak=d.downgrade();
            delete.connect_clicked(move |_|{
                if folder && !confirm.is_active() {return;}
                let Some(d)=weak.upgrade() else {return};
                match plan.commit(&ui.db) {
                    Err(e)=>{
                        error.set_text(&format!("Nothing was deleted. {e}"));
                        error.set_visible(true);
                        confirm.set_active(false);
                    }
                    Ok((ids,keys))=>{
                        ui.history.borrow_mut().retain(|id|!ids.contains(id));
                        ui.refresh(None);
                        ui.note.set_text(&format!("Deleted {kind} “{}”",plan.title()));
                        d.close();
                        if !keys.is_empty() {
                            let note=ui.note.clone();
                            files::worker(move ||Ok(keys.iter().filter(|key|auth::clear(key).is_err()).count()),move |result|{
                                let failed=match result {Ok(n)=>n,Err(e)=>{note.set_text(&e);return;}};
                                if failed>0 {note.set_text(&format!("Entries deleted. Could not confirm removal of {failed} keyring entries."));}
                            });
                        }
                    }
                }
            });
            d.present();
            cancel.grab_focus();
            return;
        }
        let all = match store::load(&self.db) {
            Ok(v) => v, Err(e) => { self.note.set_text(&e.to_string()); return; }
        };
        let name = gtk::Entry::new();
        name.set_text(&item.name);
        let mut names = vec![String::from("Top level")];
        let mut ids = vec![None];
        for f in all.iter().filter(|x| x.remote.is_none()) {
            let mut p = Some(f.id);
            let mut allowed = true;
            while let Some(id) = p {
                if id == item.id { allowed = false; break; }
                p = all.iter().find(|x| x.id == id).and_then(|x| x.parent);
            }
            if allowed { ids.push(Some(f.id)); names.push(store::path(&all,f)); }
        }
        let parent = gtk::DropDown::from_strings(&names.iter().map(String::as_str).collect::<Vec<_>>());
        parent.set_selected(ids.iter().position(|v| *v == item.parent).unwrap_or(0) as u32);
        let protocol=gtk::DropDown::from_strings(&["SSH / SFTP","RDP · FreeRDP","Generic Command","Local shell","Web Browser (HTTP/HTTPS)","VNC · Remote Viewer","SMB · Dolphin"]);
        let login=gtk::Entry::builder().placeholder_text("Windows login · DOMAIN\\user or user@domain").build();
        let jumps=hops::Hops::new(item.remote.as_ref(),quick);
        let ssh_fields=gtk::Box::new(Vertical,6);
        let target = gtk::Entry::new();
        target.set_tooltip_text(Some("SSH alias, user@host or RDP host"));
        let port = gtk::Entry::new();
        port.set_tooltip_text(Some("Destination port"));
        let previous=item.remote.as_ref().map(|r|r.key.clone()).unwrap_or_default();
        let password=gtk::PasswordEntry::new();
        password.set_show_peek_icon(true);
        let forget=gtk::CheckButton::with_label("Forget saved password on Save");
        let independent=gtk::CheckButton::with_label("Independent SSH connection");
        independent.set_tooltip_text(Some("Disable SSH connection sharing for this profile, including SFTP."));
        let star = gtk::CheckButton::with_label("Favorite");
        star.set_active(item.favorite);
        if let Some(r) = &item.remote {
            if let Some(user)=&r.rdp {protocol.set_selected(1);login.set_text(user);}
            independent.set_active(r.independent);
            if r.target.starts_with("smb://"){protocol.set_selected(6);target.set_text(&r.target);}
            else if let Some(host)=r.target.strip_prefix("vnc:"){protocol.set_selected(5);target.set_text(host);}
            else if let Some(url)=r.web_url(){protocol.set_selected(4);target.set_text(url);}
            else if r.target=="local-shell:" {protocol.set_selected(3);} else if let Some(line)=r.target.strip_prefix("cmd:") {
                protocol.set_selected(2);
                target.set_text(line);
            } else if r.target.starts_with("asbru:") {
                target.set_text("");
            } else if let Some((user,host))=r.target.rsplit_once('@') {
                login.set_text(user);target.set_text(host);
            } else {target.set_text(&r.target);}
            if let Some(p) = r.port { port.set_text(&p.to_string()); }
        }
        let caption = |s: &str| {
            let label = gtk::Label::new(Some(s));
            label.set_xalign(0.0);
            body.append(&label);
        };
        if !quick {
            caption("Name"); body.append(&name);
            caption("Parent folder"); body.append(&parent);
        }
        let warning=gtk::Label::new(None);
        warning.set_wrap(true);
        warning.set_max_width_chars(52);
        warning.set_xalign(0.0);
        if !folder {
            protocol.set_sensitive(item.id==0 || item.remote.as_ref().is_some_and(|r|r.target.starts_with("asbru:")));
            if !quick {
                body.append(&star);
                if item.id!=0 {
                    if let Ok((desc,path))=ui.db.query_row(
                        "SELECT description,key_path FROM asbru_info WHERE item=?1",[item.id],
                        |row|Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?))) {
                        let more=gtk::Expander::new(Some("Imported Ásbrú details"));
                        let mut text=desc;
                        if !path.is_empty() {text.push_str(&format!("\nKey path (reference only)\n{path}"));}
                        let label=gtk::Label::new(Some(text.trim()));
                        label.set_selectable(true);
                        label.set_wrap(true);
                        label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
                        label.set_xalign(0.0);
                        label.set_max_width_chars(44);
                        more.set_child(Some(&gtk::ScrolledWindow::builder().child(&label)
                            .min_content_height(80).hscrollbar_policy(gtk::PolicyType::Never).build()));
                        body.append(&more);
                    }
                }
                let hint=gtk::Label::new(Some(if previous.is_empty() {"Save password in desktop keyring (optional)"}
                        else {"Saved in keyring · leave blank to keep"}));
                hint.set_xalign(0.0);
                ssh_fields.append(&hint);
                ssh_fields.append(&password);
                if !previous.is_empty() {ssh_fields.append(&forget);}
                let info=gtk::Label::new(Some("For SSH, verify the host first. Saved RDP passwords require FreeRDP 3."));
                info.set_wrap(true);
                info.set_max_width_chars(44);
                info.set_xalign(0.0);
                ssh_fields.append(&info);
            }
        }
        let profile=item.remote.as_ref().map(|r|r.profile.clone()).unwrap_or_default();
        let read_profile=if folder {None} else {
            Some(editor::build(&d,&body,&protocol,&target,&port,&login,&jumps.view,&independent,&ssh_fields,&warning,&profile,quick))
        };
        let private=gtk::CheckButton::with_label("Private browsing · discard site data on close");
        private.set_active(quick || profile.web_private);
        private.set_sensitive(!quick);
        body.append(&private);
        let error = gtk::Label::new(None);
        error.set_wrap(true);
        error.add_css_class("error");
        body.append(&error);
        let files = gtk::Button::with_label("SFTP files");
        if quick && !sftp_only { actions.append(&files); }
        if sftp_only {
            protocol.set_selected(0);
            protocol.set_sensitive(false);
            let hint=gtk::Label::new(Some("Enter the SSH host or alias for file transfers. For SSH typed inside a shell, enter the final destination and any required jump hosts."));
            hint.set_wrap(true);
            hint.set_max_width_chars(55);
            hint.set_xalign(0.);
            body.append(&hint);
        }
        let accept = gtk::Button::with_label(if sftp_only {"Open SFTP"} else if quick {"Connect"} else {"Save and Close"});
        {
            let (files,target,port)=(files.clone(),target.clone(),port.clone());
            let toggle=private.clone();
            let last=std::cell::Cell::new(protocol.selected());
            let update=move |p:&gtk::DropDown| {
                let mode=p.selected();
                let was=last.replace(mode);
                if mode!=was && (mode==5 || was==5) {port.set_text("");}
                if mode!=was && (mode>=2 || was>=2) {target.set_text("");}
                port.set_visible(mode<2 || mode==5);
                files.set_visible(mode==0);
                toggle.set_visible(mode==4);
                target.set_visible(mode!=3);
                warning.set_visible(mode>=2);
                warning.set_text(match mode {
                    6=>"Open a network share in Dolphin. Sign in through KDE when prompted.",
                    5=>"Direct VNC only. Remote Viewer opens a separate window. Check encryption before entering credentials.",
                    4=>"Use an HTTP or HTTPS address. Bare hosts use HTTPS. Saved URLs are plain text and included in exports. Avoid secrets in URLs.",
                    2=>"Full command line · stored as plain text. Never enter passwords. Use quotes around arguments with spaces.",
                    _=>"Start your local login shell.",
                });
                let hint=match mode {
                    1=>"Remote desktop hostname or IP",
                    2=>"Program and arguments",
                    6=>"smb://server/share",
                    5=>"VNC host or host:display",
                    4=>"https://dashboard.example.org/",
                    _=>"SSH alias or user@host",
                };
                target.set_placeholder_text(Some(hint));
                target.set_tooltip_text(Some(hint));
                port.set_placeholder_text(Some(if mode==5 {"Port · 5900"} else if mode==1 {"Port · 3389"} else {"Port · OpenSSH default"}));
            };
            update(&protocol);
            protocol.connect_selected_notify(update);
        }
        accept.add_css_class("suggested-action");
        actions.append(&accept);
        body.append(&actions);
        d.set_default_widget(Some(&accept));
        for entry in [&name,&target,&port] { entry.set_activates_default(true); }
        let weak = d.downgrade();
        let focus_target=target.downgrade();
        let submit = Rc::new(move |transfer: bool| {
            let Some(d) = weak.upgrade() else { return };
            let mut pending=Vec::new();
            let mut x = item.clone();
            x.name = name.text().trim().to_owned();
            if !quick && x.name.is_empty() { error.set_text("Enter a name."); return; }
            x.parent = ids.get(parent.selected() as usize).copied().flatten();
            if !folder {
                let method=protocol.selected();
                if method==6 {
                    let remote=match smb::profile(target.text().as_str()) {
                        Ok(r)=>r,Err(e)=>{error.set_text(&e);return;}
                    };
                    if quick {d.close();smb::open(&ui,&remote);}
                    else {x.remote=Some(remote);x.favorite=star.is_active();ui.commit(&x,&item,&d,&error);}
                    return;
                }
                if method==5 {
                    let remote=match vnc::profile(target.text().as_str(),port.text().as_str()) {
                        Ok(r)=>r,Err(e)=>{error.set_text(e);return;}
                    };
                    if quick {
                        d.close();
                        vnc::open(&ui,target.text().as_str(),&remote,0);
                    } else {
                        x.remote=Some(remote);
                        x.favorite=star.is_active();
                        ui.commit(&x,&item,&d,&error);
                    }
                    return;
                }
                if method==4 {
                    let remote=match web::profile(target.text().as_str(),private.is_active()) {
                        Ok(r)=>r,Err(e)=>{error.set_text(&e);return;}
                    };
                    if quick {
                        d.close();
                        web::open(&ui,remote.web_url().unwrap_or("Web"),&remote,0);
                    } else {
                        x.remote=Some(remote);
                        x.favorite=star.is_active();
                        ui.commit(&x,&item,&d,&error);
                    }
                    return;
                }
                if method>=2 {
                    let parsed=if method==3 {
                        Ok(Remote::local_profile())
                    } else {custom::profile(target.text().as_str())};
                    let mut remote=match parsed {Ok(v)=>v,Err(e)=>{error.set_text(&e);return;}};
                    if method==3 {
                        remote.profile=match read_profile.as_ref().expect("local profile")(false) {
                            Ok(p)=>p,Err(e)=>{error.set_text(&e);return;}
                        };
                    }
                    if quick {
                        d.close();
                        if method==3 {terminal::saved_local(&ui.tabs,0,"Local",&remote.profile);} else {custom::review(&ui,"Quick",&remote,0);}
                    } else {
                        x.remote=Some(remote);
                        x.favorite=star.is_active();
                        ui.commit(&x,&item,&d,&error);
                    }
                    return;
                }
                let desktop=method==1;
                let mut settings=match read_profile.as_ref().expect("connection form")(desktop) {
                    Ok(p)=>p,Err(e)=>{error.set_text(&e);return;}
                };
                let (host,number)=match Remote::address(target.text().as_str(),port.text().as_str()) {
                    Ok(v)=>v,Err(e)=>{error.set_text(e);return;}
                };
                let mut user=login.text().trim().to_owned();
                let domain=std::mem::take(&mut settings.rdp_options.domain);
                if desktop && !domain.is_empty() {
                    if user.is_empty() || user.contains(['\\','@']) || domain.contains(['\\','@']) {
                        error.set_text("Use a plain username with Windows domain, or leave the domain field empty.");return;
                    }
                    user=format!("{domain}\\{user}");
                }
                if !desktop && !user.is_empty() && host.contains('@') {
                    error.set_text("Enter the username once, in User or user@host.");return;
                }
                let destination=if !desktop && !user.is_empty() {format!("{user}@{host}")} else {host.clone()};
                let parsed=if desktop {
                    rdp::parse(&host,&number,&user)
                } else {Remote::parse(&destination,&number)};
                let mut remote = match parsed {
                    Ok(v) => v, Err(e) => {error.set_text(e); return;}
                };
                remote.profile=settings;
                remote.independent=!desktop && independent.is_active();
                if let Err(e)=jumps.apply(&mut remote,&mut pending) {error.set_text(e);return;}
                if quick {
                    if desktop {rdp::launch(&ui.tabs,&ui.note,&remote.target,&remote,0);}
                    else if transfer {
                        files::open(&ui.tabs,&remote.title(),&remote);
                    } else { terminal::ssh(&ui.tabs,&remote.title(),&remote,0); }
                    d.close(); return;
                }
                if remote.profile.auth!=0 && (!password.text().is_empty() || (!previous.is_empty() && !forget.is_active())) {
                    error.set_text("Under User / Password clear the password and tick Forget for any saved password first.");return;
                }
                if desktop && user.is_empty() && !password.text().is_empty() {
                    error.set_text("Enter a Windows user before saving an RDP password.");return;
                }
                if !previous.is_empty() && !forget.is_active() && password.text().is_empty() {
                    if !item.remote.as_ref().is_some_and(|r|r.target==remote.target && r.port==remote.port && r.rdp==remote.rdp) {
                        error.set_text("Login or port changed. Enter a new password or select Forget.");return;
                    }
                    remote.key=previous.clone();
                }
                x.remote = Some(remote);
                x.favorite = star.is_active();
            }
            if !password.text().is_empty() {
                if forget.is_active() || password.text().contains(['\n','\r']) {
                    error.set_text("Uncheck Forget and use a single-line password.");return;
                }
                let Some(r)=x.remote.as_mut() else {return};
                r.key=glib::uuid_string_random().to_string();
                pending.push(hops::Pending(r.clone(),password.text().as_bytes().to_vec()));
            }
            if pending.is_empty() {
                ui.commit(&x,&item,&d,&error);
                return;
            }
            d.set_deletable(false);
            d.set_sensitive(false);
            error.set_text("Waiting for the desktop keyring…");
            let (owner,old,msg)=(ui.clone(),item.clone(),error.clone());
            files::worker(move || {
                for (i,p) in pending.iter().enumerate() {
                    if let Err(e)=auth::store(&p.0,&p.1) {
                        for done in &pending[..i] {let _=auth::clear(&done.0.key);}
                        return Err(e);
                    }
                }
                Ok(())
            },move |result| {
                d.set_sensitive(true);
                d.set_deletable(true);
                match result {
                    Ok(())=>owner.commit(&x,&old,&d,&msg),
                    Err(e)=>msg.set_text(&format!("{e} Check the keyring and try again.")),
                }
            });
        });
        let ssh = submit.clone();
        accept.connect_clicked(move |_| ssh(sftp_only));
        files.connect_clicked(move |_| submit(true));
        d.present();
        if sftp_only {if let Some(host)=focus_target.upgrade(){host.grab_focus();}}
    }

    // Actions for the tabs of one window. False means it is not a tab action.
    fn tab_action(self:&Rc<Self>,w:&gtk::ApplicationWindow,book:&gtk::Notebook,id:&str)->bool {
        match id {
            "detach-tab"=>detach::toggle(book),
            "attach-all"=>detach::attach_all(),
            "find-tab"=>tab_nav::find(book),
            "local"=>local(book),
            "close"=>if let Some(page)=book.nth_page(book.current_page()) {close_tab(book,&page,false);},
            "fullscreen"=>if w.is_fullscreen() {w.unfullscreen()} else {w.fullscreen()},
            "about"=>about::show(w),
            "session-logs"|"commands"=>journal::show(book,journal::root(&prefs::Settings::load(self)),id=="commands",String::new()),
            "sftp"=>{
                return book.nth_page(book.current_page()).is_some_and(|page|{
                    gtk::prelude::WidgetExt::activate_action(&page,"session.sftp",None).is_ok()
                    || gtk::prelude::WidgetExt::activate_action(&page,"files.sftp",None).is_ok()
                });
            }
            "right"|"below"|"host-right"|"host-below"|"clone-session"|"reconnect"|"close-pane"|"larger"|"smaller"
                |"reset"|"copy"|"paste"|"current-log"|"pause-log"=>self.dispatch(book,id),
            _=>return false
        }
        true
    }

    fn dispatch(&self,book:&gtk::Notebook,id:&str) {
        let Some(page)=book.nth_page(book.current_page()) else {return};
        let handled = if id=="host-right" || id=="host-below" {
            let Some(Item{id:profile_id,name,remote:Some(r),..})=self.selected() else {
                self.note.set_text("Select a saved SSH connection first");return;
            };
            if r.custom() {self.note.set_text("Choose an SSH connection for this action.");return;}
            if r.rdp.is_some() {self.note.set_text("RDP opens in a separate window.");return;}
            let args=(name,r.target,r.port.map(|p|p.to_string()).unwrap_or_default(),id=="host-below",r.key,r.independent,r.jump,r.profile.encode(),profile_id);
            gtk::prelude::WidgetExt::activate_action(&page,"session.other",Some(&args.to_variant())).is_ok()
        } else {
            gtk::prelude::WidgetExt::activate_action(&page,&format!("session.{id}"),None).is_ok()
        };
        if !handled {
            if id=="copy" || id=="paste" {
                let _=gtk::prelude::WidgetExt::activate_action(&page,&format!("files.{id}"),None);
            } else {
                self.note.set_text("Select a terminal tab first");
            }
        }
    }

    fn tree_menu(self:&Rc<Self>) {
        let click=gtk::GestureClick::new();
        click.set_button(3);
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak=Rc::downgrade(self);
        click.connect_pressed(move |gesture,_,x,y| {
            let Some(ui)=weak.upgrade() else {return};
            gesture.set_state(gtk::EventSequenceState::Claimed);
            ui.select_at(x,y);
            let mut items=vec![];
            if let Some(item)=ui.selected() {
                if item.remote.as_ref().is_some_and(Remote::custom) {
                    items.extend([("Open…","connect"),("Duplicate saved connection…","duplicate")]);
                } else if item.remote.as_ref().is_some_and(|r|r.rdp.is_some()) {
                    items.extend([("Open FreeRDP","connect"),("Duplicate saved connection…","duplicate")]);
                } else if item.remote.is_some() {
                    items.extend([("Connect","connect"),("Open in right pane","host-right"),
                        ("Open in lower pane","host-below"),("SFTP files","sftp-selected"),
                        ("Duplicate saved connection…","duplicate")]);
                } else {items.push(("Expand or collapse","connect"));}
                if item.remote.is_some() {items.push(("Toggle favourite","favorite"));}
                items.extend([("Edit…","edit"),("Delete…","delete")]);
            }
            items.push(("Open log directory","log-folder"));
            items.extend([("New connection…","new"),("New folder…","folder")]);
            popup(&ui.list,x,y,&items);
        });
        self.list.add_controller(click);
    }
}
fn build(app: &gtk::Application) {
    icons::apply_override();
    if let Some(display)=gtk::gdk::Display::default() {
        let css=gtk::CssProvider::new();
        css.load_from_string("scrollbar slider { margin: 0; min-height: 8px; min-width: 8px; }
            image.tf-web {color: #42b7e5;}
            listview > row:selected image.tf-web, listview > row:hover image.tf-web {color: inherit;}
            .tf-broadcast {box-shadow: inset 0 -3px #f28a25;}
            label.tf-live {background: #ffad52; color: #221509; padding: 6px; font-weight: bold;}
            label.tf-activity {color: #3b8eea;}
            button.tf-attach, button.tf-attach label, button.tf-attach image {color: #3b8eea; opacity: 1;}
            notebook.tf-drop {outline: 3px solid #3b8eea; outline-offset: -3px;}
            .tf-drawer {border-left: 1px solid alpha(currentColor,0.3); border-right: 1px solid alpha(currentColor,0.3);}
            popover.tf-tab-list button.flat, popover.tf-tab-list button.flat:hover, popover.tf-tab-list button.flat:active {color: inherit; padding: 5px 8px; margin: 0; border-radius: 5px;}
            popover.tf-tab-list button.flat:hover, popover.tf-tab-list button.flat:focus-visible {background: alpha(currentColor,0.12);}
            button.tf-more {color: inherit; padding: 2px 4px; min-width: 16px; min-height: 16px;}
            button.tf-more:disabled {opacity: 0.3;}
            tab.tf-moving {opacity: 0.5;}
            tab.tf-before {box-shadow: inset 3px 0 #3b8eea;}
            tab.tf-after {box-shadow: inset -3px 0 #3b8eea;}
            .tf-grip {min-width: 7px;}
            .tf-grip:hover, .tf-grip.tf-held {background: alpha(currentColor,0.25);}
            label.tf-badge {font-size: 7.5pt; font-weight: bold; min-width: 27px; padding: 0 3px; border-radius: 4px; border: 1px solid alpha(currentColor,0.45);}
            label.tf-badge.tf-p-ssh {background: #25784f; color: #ffffff; border-color: transparent;}
            label.tf-badge.tf-p-jump {background: #1d7480; color: #ffffff; border-color: transparent;}
            label.tf-badge.tf-p-rdp {background: #2b6cb8; color: #ffffff; border-color: transparent;}
            label.tf-badge.tf-p-vnc {background: #a34f1c; color: #ffffff; border-color: transparent;}
            label.tf-badge.tf-p-web {background: #4a5fc4; color: #ffffff; border-color: transparent;}
            label.tf-badge.tf-p-smb {background: #7f6212; color: #ffffff; border-color: transparent;}
            label.tf-badge.tf-p-sftp {background: #99581a; color: #ffffff; border-color: transparent;}
            label.tf-badge.tf-p-cmd {background: #7a4fc0; color: #ffffff; border-color: transparent;}
            label.tf-badge.tf-p-sh {background: #55606e; color: #ffffff; border-color: transparent;}
            label.tf-ended {color: #ef5964; font-weight: bold;}
            label.tf-partial {color: #e29a32; font-weight: bold;}
            button.tf-file-button {padding-left: 7px; padding-right: 7px;}
            columnview.tf-files > listview > row > cell {padding: 0;}
            .tf-file-pane scrollbar trough {margin: 1px;}
            .tf-file-pane scrollbar slider {border: 2px solid transparent;}
            columnview.tf-files > listview > row > cell > box {padding: 6px 8px;}
            columnview.tf-files > listview > row:selected .dim-label {opacity: 1;}
            columnview.tf-files > listview > row:hover:not(:selected) {background-color: alpha(currentColor,0.08); background-image: none; color: inherit;}
            columnview.tf-files > header > button sort-indicator {min-width: 16px; min-height: 16px;}
            columnview.tf-files > header > button sort-indicator.ascending {-gtk-icon-source: -gtk-icontheme(\"pan-up-symbolic\");}
            columnview.tf-files > header > button sort-indicator.descending {-gtk-icon-source: -gtk-icontheme(\"pan-down-symbolic\");}
            .tf-colour image.tf-file-blue {color: #589de8;}
            .tf-colour image.tf-file-teal {color: #29b6a6;}
            .tf-colour image.tf-file-amber {color: #f39940;}
            .tf-colour image.tf-file-gold {color: #dba63a;}
            .tf-colour image.tf-file-mint {color: #3aba81;}
            .tf-colour image.tf-file-violet {color: #ad85e8;}
            .tf-colour image.tf-file-cyan {color: #3caecb;}
            .tf-colour image.tf-file-rose {color: #ed6578;}
            .tf-colour .tf-file-pane row:selected image {color: inherit;}
            .tf-colour button.tf-file-button:disabled image {color: inherit;}
            .tf-colour .tf-new {color: #4bc88a;}
            .tf-colour .tf-folder {color: #f79b45;}
            .tf-colour .tf-edit {color: #e4ad43;}
            .tf-colour .tf-delete {color: #ee6375;}
            .tf-colour .tf-favorite {color: #ffc044;}
            .tf-colour .tf-sftp, .tf-colour .tf-local {color: #47cbb9;}
            .tf-colour .tf-right, .tf-colour .tf-below, .tf-colour .tf-duplicate {color: #69a8ec;}
            .tf-colour .tf-quick, .tf-colour .tf-copy, .tf-colour .tf-paste {color: #b68cea;}");
        gtk::style_context_add_provider_for_display(&display,&css,gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
    let win = gtk::ApplicationWindow::builder().application(app).title(concat!("TermForge · ", env!("CARGO_PKG_VERSION")))
        .default_width(1100).default_height(720).build();
    icons::window(&win);
    terminal::fleet::bind_escape(&win);
    let dir = glib::user_data_dir().join("termforge");
    if older_version_runs() {
        let msg = gtk::Label::new(Some("An older version of TermForge is still running, maybe only in the system tray.\n\nQuit it with File → Quit, then start TermForge again."));
        msg.set_wrap(true);msg.set_max_width_chars(70);msg.set_justify(gtk::Justification::Center);
        win.set_child(Some(&msg));
        win.present(); return;
    }
    let database = (|| -> Result<_,Box<dyn std::error::Error>> {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
        store::open(&dir.join("connections.sqlite3"))
    })();
    let db = match database {
        Ok(db) => db,
        Err(e) => {
            let msg = gtk::Label::new(Some(&format!("Unable to open {}\n{e}",dir.display())));
            msg.set_wrap(true);msg.set_max_width_chars(85);msg.set_selectable(true);
            win.set_child(Some(&msg));
            win.present(); return;
        }
    };
    let model=gio::ListStore::new::<glib::BoxedAnyObject>();
    let selection=gtk::SingleSelection::new(Some(model.clone()));
    selection.set_autoselect(false);
    selection.set_can_unselect(true);
    let factory=gtk::SignalListItemFactory::new();
    let list=gtk::ListView::new(Some(selection.clone()),Some(factory.clone()));
    let ui = Rc::new(Ui {
        window:win.downgrade(), db,list,selection,model,index:RefCell::default(),
        objects:RefCell::default(),styles:RefCell::default(),flat:std::cell::Cell::new(false),searching:std::cell::Cell::new(false),shut:RefCell::default(),before_filter:std::cell::Cell::new(None),search:gtk::SearchEntry::new(),
        stars:gtk::ToggleButton::new(), tree:gtk::ToggleButton::new(), recent:gtk::ToggleButton::new(),
        history:RefCell::default(),details:gtk::Label::new(None),count:gtk::Label::new(None),
        heading:gtk::Label::new(Some("Connections")),stats:gtk::Box::new(Horizontal,10),
        rows:RefCell::default(),
        tab_keys:std::cell::Cell::new((true,true)), tabs:gtk::Notebook::new(), note:gtk::Label::new(None),
    });
    let owner=Rc::downgrade(&ui);
    factory.connect_bind(move |_,obj|{
        if let (Some(u),Some(row))=(owner.upgrade(),obj.downcast_ref::<gtk::ListItem>()){u.bind_row(row);}
    });
    ui.search.set_search_delay(70);
    zoom::bind(&ui);
    let root = gtk::Box::new(Vertical,0);
    win.set_child(Some(&root));
    let menu = gio::Menu::new();
    let tools = padded(Horizontal,4,4);
    let strip=gtk::ScrolledWindow::builder().child(&tools)
        .hscrollbar_policy(gtk::PolicyType::Automatic).vscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true).build();
    let pane = gtk::Paned::new(Horizontal);
    pane.set_vexpand(true);
    let side = padded(Vertical,6,8);
    let views=gtk::Box::new(Horizontal,0);
    views.add_css_class("linked");
    ui.stars.set_group(Some(&ui.tree));
    ui.recent.set_group(Some(&ui.tree));
    for (b,icon,tip) in [(&ui.tree,"view-list-symbolic","Connections"),
                         (&ui.stars,"starred-symbolic","Favourites"),
                         (&ui.recent,"document-open-recent-symbolic","History · this run")] {
        b.set_child(Some(&gtk::Image::from_icon_name(icon)));
        b.set_tooltip_text(Some(tip));
        b.set_hexpand(true);
        views.append(b);
    }
    views.append(&tool("clusters","network-workgroup-symbolic","Clusters and broadcast",false));
    ui.tree.set_active(true);
    side.append(&views);
    let heading=ui.heading.clone();
    heading.add_css_class("heading");
    heading.set_xalign(0.0);
    heading.set_hexpand(true);
    let row=gtk::Box::new(Horizontal,2);
    row.append(&heading);
    for (id,icon,tip) in [("expand","list-add-all-symbolic","Expand all folders"),("collapse","list-remove-symbolic","Collapse all folders")] {
        row.append(&tool(id,icon,tip,false));
    }
    side.append(&row);
    ui.search.set_placeholder_text(Some("Find a connection"));
    side.append(&ui.search);
    ui.list.set_single_click_activate(false);
    side.append(&gtk::ScrolledWindow::builder().vexpand(true).child(&ui.list).has_frame(true)
        .hscrollbar_policy(gtk::PolicyType::Never).build());
    let manage=gtk::Box::new(Horizontal,1);
    for (id,icon,tip) in [("new","list-add-symbolic","New connection"),("folder","folder-new-symbolic","New folder"),
        ("edit","document-edit-symbolic","Edit selected"),("duplicate","edit-copy-symbolic","Duplicate"),
        ("favorite","starred-symbolic","Toggle favourite"),("delete","user-trash-symbolic","Delete selected")] {
        let button=tool(id,icon,tip,false);
        button.set_hexpand(true);
        manage.append(&button);
    }
    side.append(&manage);
    ui.details.set_xalign(0.0);
    ui.details.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    ui.details.set_max_width_chars(28);
    // Always one line high. A second line would move the list while selecting.
    ui.details.set_single_line_mode(true);
    ui.details.add_css_class("dim-label");
    side.append(&ui.details);
    pane.set_start_child(Some(&side));
    pane.set_resize_start_child(false);
    pane.set_shrink_start_child(false);
    ui.tabs.set_scrollable(true);
    tab_nav::install(&ui.tabs, None);
    let book = shelf::install(&ui.tabs, None);
    tab_nav::shortcuts(&ui, &win, &ui.tabs);
    detach::install(&ui.tabs, &win);
    pane.set_end_child(Some(&book));
    let width: i32 = ui.db.query_row("SELECT value FROM preferences WHERE key='sidebar'",[],
        |r| r.get(0)).unwrap_or(265);
    pane.set_position(width.clamp(180,700));
    // Keep resize notifications in memory. Pointer release and application
    // shutdown flush the final width. Keyboard/programmatic changes settle first.
    let pending=Rc::new(std::cell::Cell::new(None::<i32>));
    let held=Rc::new(std::cell::Cell::new(false));
    let timer=Rc::new(RefCell::new(None::<glib::SourceId>));
    let weak=Rc::downgrade(&ui);
    let flush=Rc::new({
        let pending=pending.clone();
        let timer=timer.clone();
        move ||{
            if let Some(id)=timer.borrow_mut().take(){id.remove();}
            let (Some(ui),Some(width))=(weak.upgrade(),pending.take()) else{return};
            if let Err(e)=ui.db.execute("INSERT INTO preferences(key,value) VALUES('sidebar',?1)
                ON CONFLICT(key) DO UPDATE SET value=excluded.value WHERE preferences.value<>excluded.value",[width]){
                ui.note.set_text(&e.to_string());
            }
        }
    });
    let drag=gtk::EventControllerLegacy::new();
    drag.set_propagation_phase(gtk::PropagationPhase::Capture);
    let saving=flush.clone();
    let dragging=held.clone();
    drag.connect_event(move |_,event|{
        use gtk::gdk::EventType;
        match event.event_type(){
            EventType::ButtonPress|EventType::TouchBegin=>dragging.set(true),
            EventType::ButtonRelease|EventType::TouchEnd|EventType::TouchCancel|EventType::GrabBroken=>{
                dragging.set(false);
                saving();
            }
            _=>()
        }
        glib::Propagation::Proceed
    });
    pane.add_controller(drag);
    let save=flush.clone();
    pane.connect_position_notify(move |pane|{
        pending.set(Some(pane.position()));
        if let Some(id)=timer.borrow_mut().take(){id.remove();}
        let handle=timer.clone();
        let save=save.clone();
        let delay=if held.get(){1500}else{300};
        let id=glib::timeout_add_local_once(std::time::Duration::from_millis(delay),move ||{
            handle.borrow_mut().take();
            save();
        });
        timer.replace(Some(id));
    });
    app.connect_shutdown(move |_|flush());

    let sections: &[(&str,&[(&str,&str,&str)])] = &[
        ("_File",&[("new","New connection…","<Primary>n"),("folder","New folder…",""),
            ("import-asbru","Import Ásbrú YAML…",""),
            ("import-moba","Import MobaXterm bookmarks…",""),
            ("import-ssh","Import SSH config…",""),
            ("import-convert","Convert Ásbrú to SSH and RDP…",""),
            ("restore-config","Import TermForge backup…",""),
            ("export-config","Export sessions and settings…",""),
            ("quick","Quick connect…","<Primary><Shift>k"),("local","Local terminal","<Primary><Shift>t"),
            ("quit","Quit","")]),
        ("_Connections",&[("clusters","Clusters…",""),("favorite","Toggle favourite",""),("expand","Expand all",""),("collapse","Collapse all",""),
            ("sftp-selected","SFTP for selected connection",""),("clear-history","Clear recent connections","")]),
        ("_Edit",&[("preferences","Preferences…","<Primary>comma"),("edit","Edit selected…","F2"),("duplicate","Duplicate…",""),
            ("delete","Delete…",""),("copy","Copy","<Primary><Shift>c"),("paste","Paste","<Primary><Shift>v")]),
        ("_View",&[("find-tab","Find open tab…","<Primary><Shift>p"),("detach-tab","Move tab to new window or back","<Primary><Shift>n"),("attach-all","Attach all windows back",""),("move-panel","Move connections to opposite side","<Primary><Shift>F9"),("find","Find connection","<Primary><Shift>f"),("sidebar","Toggle connections","F9"),("autohide","Auto-hide connections on or off",""),
            ("menubar","Toggle menu bar","<Primary><Shift>m"),("toolbar","Toggle toolbar",""),("fullscreen","Full screen","F11"),
            ("system","System appearance",""),("light","Light interface",""),("dark","Dark interface","")]),
        ("_Terminal",&[("connect","Open selected",""),("sftp","SFTP for active pane…",""),("sftp-other","SFTP to another host…",""),
            ("right","Split right","<Primary><Shift>e"),("below","Split below","<Primary><Shift>o"),
            ("host-right","Open selected host on right",""),("host-below","Open selected host below",""),
            ("clone-session","Duplicate in new tab","<Primary><Shift>d"),
            ("reconnect","Reconnect ended session","<Primary><Shift>r"),
            ("close-pane","Close pane","<Primary><Alt>w"),
            ("larger","Zoom in","<Primary>plus"),("smaller","Zoom out","<Primary>minus"),
            ("reset","Reset zoom","<Primary>0"),("close","Close tab","<Primary><Shift>w")]),
        ("_Logs",&[("session-logs","Session logs…","<Primary><Shift>l"),
            ("commands","Command history…","<Primary><Shift>h"),
            ("current-log","Open current session log",""),("log-folder","Open log directory",""),
            ("pause-log","Pause or resume recording","")]),
        ("_Help",&[("about","About TermForge","")]),
    ];
    for (id,icon,label,show) in [
        ("new","list-add-symbolic","New",true),("folder","folder-new-symbolic","New folder",false),
        ("edit","document-edit-symbolic","Edit",false),("","","",false),
        ("connect","network-connect-symbolic","Connect",true),("quick","go-jump-symbolic","Quick",true),
        ("local","utilities-terminal-symbolic","Local",true),("sftp","folder-remote-symbolic","SFTP",true),
        ("","","",false),("right","view-dual-symbolic","Split right",true),("below","view-more-symbolic","Split below",true),
        ("","","",false),("copy","edit-copy-symbolic","Copy",false),("paste","edit-paste-symbolic","Paste",false)] {
        if id.is_empty() {tools.append(&gtk::Separator::new(Vertical)); continue;}
        tools.append(&tool(id,icon,label,show));
    }
    let spacer=gtk::Box::new(Horizontal,0);
    spacer.set_hexpand(true);
    tools.append(&spacer);
    let colors=engine::Button::new(&tools,&ui.tabs);
    colors.fit(&strip);
    tools.append(&colors.widget);
    let drawer=drawer::Drawer::new(&pane,&side,&ui.list,&ui.tabs);
    tools.append(&drawer.button);
    tools.append(&tool("preferences","preferences-system-symbolic","Preferences",false));
    tools.append(&tool("fullscreen","view-fullscreen-symbolic","Full screen",false));
    root.append(&strip);
    root.append(&gtk::Separator::new(Horizontal));
    root.append(&drawer.over);
    root.append(&gtk::Separator::new(Horizontal));
    let status=padded(Horizontal,10,5);
    ui.note.set_hexpand(true);
    ui.note.set_xalign(0.0);
    ui.note.set_ellipsize(gtk::pango::EllipsizeMode::End);
    ui.note.connect_notify_local(Some("label"),|label,_|label.set_tooltip_text(Some(label.text().as_str())));
    status.append(&ui.note);
    status.append(&ui.stats);
    ui.stats.append(&ui.count);
    ui.stats.append(&gtk::Separator::new(Vertical));
    let tabcount=gtk::Label::new(Some("0 tabs"));
    ui.stats.append(&tabcount);
    detach::on_change(move |main,all|tabcount.set_text(&detach::summary(main,all)));
    ui.tabs.connect_page_removed(|book,_,_|terminal::tab_style(book));
    root.append(&status);
    let shortcuts:Vec<prefs::Shortcut>=sections.iter()
        .flat_map(|&(menu,items)|items.iter().map(move |&(id,label,key)|(menu.trim_start_matches('_'),id,label,key))).collect();
    tab_nav::defaults(shortcuts.iter().map(|&(_,id,_,key)|(id,key)).collect());
    let owner=Rc::downgrade(&ui);
    drawer.on_resized(move |width|if let Some(ui)=owner.upgrade() {
        if let Err(e)=ui.db.execute("INSERT OR REPLACE INTO preferences(key,value) VALUES('sidebar',?1)",[width]) {ui.note.set_text(&e.to_string());}
    });
    let desktop=prefs::Desktop::new(ui.clone(),&pane,&side,&manage,&strip,&status,drawer,shortcuts);
    colors.connect(&win,&desktop);
    keep(&tools,colors);
    detach::setup(&desktop,sections.iter().flat_map(|(_,items)|items.iter().map(|i|i.0)).collect());
    let weak_desktop=Rc::downgrade(&desktop);
    ui.tabs.connect_page_added(move |_,page,_|{
        if !page.has_css_class("termforge-terminal") {return;}
        if let Some(d)=weak_desktop.upgrade() {
            let config=prefs::Settings::load(&d.ui);
            if config.on("hide_panel") && !d.drawer.automatic() {d.side.set_visible(false);}
            if config.on("hide_tools") {d.strip.set_visible(false);}
        }
    });
    let weak_desktop=Rc::downgrade(&desktop);
    ui.tabs.connect_page_removed(move |tabs,_,_|{
        if (0..tabs.n_pages()).any(|i|tabs.nth_page(Some(i)).is_some_and(|p|p.has_css_class("termforge-terminal"))) {return;}
        if let Some(d)=weak_desktop.upgrade() {
            let config=prefs::Settings::load(&d.ui);
            if config.on("hide_panel") && !d.drawer.automatic() {d.side.set_visible(config.on("panel"));}
            if config.on("hide_tools") {d.strip.set_visible(config.on("toolbar"));}
        }
    });
    for &(name, entries) in sections {
        let sub = gio::Menu::new();
        for &(id,label,key) in entries {
            let detailed = format!("win.{id}");
            sub.append(Some(label),Some(&detailed));
            let binding=prefs::shortcut(&ui.db,id,key);
            if !binding.is_empty() {app.set_accels_for_action(&detailed,&[binding.as_str()]);}
            let action = gio::SimpleAction::new(id,None);
            let u = ui.clone();
            let bar = strip.clone();
            let desktop=desktop.clone();
            action.connect_activate(move |_,_| {
                let Some(w) = u.window.upgrade() else { return };
                if u.tab_action(&w,&u.tabs,id) {return;}
                match id {
                    "restore-config" => restore::choose(&desktop,&w),
                    "export-config" => export::choose(&u,&w),
                    "import-moba" => importer::choose(&u,&w,"moba"),
                    "import-ssh" => importer::choose(&u,&w,"sshconfig"),
                    "import-asbru" => importer::choose(&u,&w,"native"),
                    "import-convert" => importer::choose(&u,&w,"convert"),
                    "log-folder"=>journal::folder(&journal::root(&prefs::Settings::load(&u)),&u.note),
                    "favorite"=>if let Some(x)=u.selected().filter(|x|x.remote.is_some()) {
                        match u.db.execute("UPDATE items SET favorite=1-favorite WHERE id=?1",[x.id]) {
                            Ok(_)=>u.refresh(Some(x.id)), Err(e)=>u.note.set_text(&e.to_string())
                        }
                    },
                    "clusters"=>terminal::fleet::show(&u,&w),
                    "clear-history"=>{u.history.borrow_mut().clear();u.refresh(None);},
                    "expand"|"collapse"=>{
                        u.tree.set_active(true);
                        u.search.set_text("");
                        if let Err(e)=store::fold_all(&u.db,id=="collapse") {
                            u.note.set_text(&e.to_string());return;
                        }
                        u.refresh(None);
                    },
                    "connect" => u.activate(false),
                    "sftp-selected" => u.activate(true),
                    "sftp-other" => u.editor("sftp-other"),
                    "sftp" => if !files::ask_selected(&w,&u.tabs) {u.editor("sftp-other");},
                    "new" | "folder" | "quick" | "edit" | "duplicate" | "delete" => u.editor(id),
                    "preferences"=>desktop.edit(&w),
                    "move-panel"=>{
                        let right=desktop.pane.direction()!=gtk::TextDirection::Rtl;
                        desktop.change("right",i32::from(right));
                        desktop.drawer.show(false);
                    },
                    "quit"=>desktop.exit(&w,true),
                    "find" => {desktop.drawer.show(false); u.search.grab_focus();},
                    "sidebar" if desktop.drawer.automatic() => desktop.drawer.toggle(),
                    "sidebar" => {
                        let show=!desktop.drawer.shown();
                        desktop.change("panel",i32::from(show));
                        desktop.side.set_visible(show);
                    }
                    "autohide" => {
                        let on=!desktop.drawer.automatic();
                        desktop.change("autohide",i32::from(on));
                        u.note.set_text(if on {"Auto-hide on · move the pointer to the window edge or use the toolbar button"} else {"Auto-hide off"});
                    },
                    "toolbar" => {
                        let show=!bar.is_visible();
                        desktop.change("toolbar",i32::from(show));
                        bar.set_visible(show);
                    }
                    "menubar" => {
                        let show=!desktop.menu_bar().is_some_and(|m|m.is_visible());
                        desktop.change("menubar",i32::from(show));
                        let key=w.application().and_then(|a|a.accels_for_action("win.menubar").into_iter().next())
                            .and_then(|a|gtk::accelerator_parse(a.as_str())).map(|(k,m)|gtk::accelerator_get_label(k,m));
                        let kept=!show && desktop.menu_bar().is_some_and(|m|m.is_visible());
                        u.note.set_text(&match key {
                            _ if show=>"Menu bar shown".to_owned(),
                            _ if kept=>"Menu bar stays · without a visible toolbar or a shortcut there would be no way back".to_owned(),
                            Some(key)=>format!("Menu bar hidden · {key} shows it again"),
                            None=>"Menu bar hidden · Preferences → Look and Feel shows it again".to_owned(),
                        });
                    }
                    "system" | "light" | "dark" =>desktop.change("theme",match id {"light"=>1,"dark"=>2,_=>0}),
                    _ => (),
                }
            });
            win.add_action(&action);
        }
        menu.append_submenu(Some(name),&sub);
    }

    let weak=Rc::downgrade(&ui);
    ui.selection.connect_selected_notify(move |_|if let Some(u)=weak.upgrade(){u.update_details();available::update(&u);});
    // GTK can activate a double click on press and can take focus
    // again on release. Finish the click before starting the new session.
    let pending=Rc::new(std::cell::Cell::new(None::<i64>));
    let down=Rc::new(std::cell::Cell::new(false));
    let pointer=gtk::EventControllerLegacy::new();
    pointer.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak=Rc::downgrade(&ui);
    let pressed=down.clone();
    let queued=pending.clone();
    pointer.connect_event(move |_,event|{
        use gtk::gdk::EventType;
        if let Some(button)=event.downcast_ref::<gtk::gdk::ButtonEvent>() {
            if button.button()==1 {
                match event.event_type() {
                    EventType::ButtonPress=>{pressed.set(true);queued.set(None);}
                    EventType::ButtonRelease=>{
                        pressed.set(false);
                        if let Some(id)=queued.take() {
                            let owner=weak.clone();
                            glib::idle_add_local_once(move ||{
                                let Some(u)=owner.upgrade() else {return};
                                if u.selected().is_some_and(|x|x.id==id) {u.activate(false);}
                            });
                        }
                    }
                    _=>()
                }
            }
        } else if event.event_type()==EventType::KeyPress {
            pressed.set(false);queued.set(None);
        }
        glib::Propagation::Proceed
    });
    ui.list.add_controller(pointer);

    // Native single-click activation also selects on hover. Claim only real
    // primary clicks and keep keyboard activation on the native path.
    let click=gtk::GestureClick::new();
    click.set_button(1);
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    let target=Rc::new(std::cell::Cell::new(None::<i64>));
    let hit=target.clone();
    let weak=Rc::downgrade(&ui);
    click.connect_pressed(move |gesture,n,x,y|{
        hit.set(None);
        let Some(u)=weak.upgrade() else {return};
        if !u.single_click(){return}
        let Some((pos,id))=u.row_at(x,y) else {return};
        gesture.set_state(gtk::EventSequenceState::Claimed);
        if n==1 {
            u.selection.set_selected(pos);
            hit.set(Some(id));
        }
    });
    let hit=target.clone();
    click.connect_stopped(move |_|hit.set(None));
    let weak=Rc::downgrade(&ui);
    click.connect_released(move |_,_,x,y|{
        let Some(id)=target.take() else {return};
        let Some(u)=weak.upgrade() else {return};
        if u.row_at(x,y).map(|r|r.1)!=Some(id){return}
        let owner=weak.clone();
        glib::idle_add_local_once(move ||{
            if let Some(u)=owner.upgrade(){
                if u.selected().is_some_and(|item|item.id==id){u.activate(false);}
            }
        });
    });
    ui.list.add_controller(click);
    let weak = Rc::downgrade(&ui);
    ui.list.connect_activate(move |_,pos| {
        if let Some(u)=weak.upgrade() {
            u.selection.set_selected(pos);
            if down.get() {pending.set(u.selected().map(|x|x.id));}
            else {
                let owner=weak.clone();
                let id=u.selected().map(|x|x.id);
                glib::idle_add_local_once(move ||{
                    if let Some(u)=owner.upgrade() {
                        if id.is_some() && u.selected().map(|x|x.id)==id {u.activate(false);}
                    }
                });
            }
        }
    });
    let weak = Rc::downgrade(&ui);
    ui.search.connect_search_changed(move |_| {
        if let Some(u) = weak.upgrade() {u.filter_rows(u.selected().map(|x| x.id),false);}
    });
    for (view,title) in [(&ui.tree,"Connections"),(&ui.stars,"Favourites"),(&ui.recent,"History · this run")] {
        let weak=Rc::downgrade(&ui);
        let heading=heading.clone();
        view.connect_toggled(move |b| {
            if b.is_active() {
                heading.set_text(title);
                if let Some(u)=weak.upgrade(){u.refresh(None);}
            }
        });
    }
    root.prepend(&gtk::PopoverMenuBar::from_model(Some(&menu)));
    ui.tree_menu();
    desktop.start(&win);
    if let Ok(items)=store::load(&ui.db) {
        for item in items {
            if let Some(r)=item.remote.filter(|r|r.profile.startup && !r.custom()) {
                if r.rdp.is_some() {rdp::launch(&ui.tabs,&ui.note,&item.name,&r,item.id);}
                else {terminal::ssh(&ui.tabs,&format!("SSH · {}",item.name),&r,item.id);}
            }
        }
    }
}

// Tie a value to a page. It is dropped when the page is destroyed.
fn keep<T:'static>(page:&gtk::Box,value:T) {
    let value=std::cell::Cell::new(Some(value));
    page.connect_destroy(move |_|{value.take();});
}

fn add_tab(tabs: &gtk::Notebook, page: &gtk::Box, title: &str) {
    let header = gtk::Box::new(Horizontal, 6);
    let label = gtk::Label::new(Some(title));
    label.set_width_chars(18);
    label.set_max_width_chars(24);
    label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    label.set_tooltip_text(Some(title));
    label.set_widget_name(title);
    let slot=gtk::Box::new(Horizontal,0);
    slot.set_widget_name(if page.has_css_class("termforge-terminal") {"local"} else if page.has_css_class("termforge-web") {"web-browser-symbolic"} else {"folder-open-symbolic"});
    header.append(&slot);
    header.append(&label);
    let close = gtk::Button::with_label("×");
    close.add_css_class("flat");
    close.set_tooltip_text(Some("Close tab"));
    let child = page.downgrade();
    close.connect_clicked(move |_| {
        let Some(child) = child.upgrade() else { return };
        if let Some(book) = detach::home(&child) { close_tab(&book,child.upcast_ref(),false); }
    });
    header.append(&close);
    // Bind to the clicked page, even when it is inactive or reordered.
    let target=page.downgrade();
    on_middle_click(&header,move ||{
        let Some(page)=target.upgrade() else {return};
        if let Some(book)=detach::home(&page) {close_tab(&book,page.upcast_ref(),true);}
    });
    let weak=page.downgrade();
    tab_nav::wheel(&header,move ||weak.upgrade().and_then(|p|detach::home(&p)));
    let i = tabs.append_page(page, Some(&header));
    tabs.set_tab_reorderable(page, true);
    tabs.set_current_page(Some(i));
    terminal::tab_style(tabs);
}

fn on_middle_click(widget:&gtk::Box,close:impl Fn()+'static) {
    let middle=gtk::GestureClick::new();
    middle.set_button(2);
    middle.set_propagation_phase(gtk::PropagationPhase::Capture);
    middle.connect_pressed(|gesture,_,_,_| {
        gesture.set_state(gtk::EventSequenceState::Claimed);
    });
    middle.connect_released(move |gesture,_,x,y| {
        if gesture.widget().is_some_and(|w|w.contains(x,y)) {close();}
    });
    widget.add_controller(middle);
}

fn confirm_tab_close(split:bool,terminal:bool,middle:bool,ended:bool)->bool {
    split || ((terminal || middle) && !ended)
}

#[test]
fn active_sessions_are_protected_for_all_close_actions() {
    for middle in [false,true] {
        assert!(confirm_tab_close(false,true,middle,false));
        assert!(!confirm_tab_close(false,true,middle,true));
        assert!(confirm_tab_close(true,true,middle,true));
        assert!(confirm_tab_close(true,true,middle,false));
    }
    assert!(confirm_tab_close(false,false,true,false));
    assert!(!confirm_tab_close(false,false,false,false));
}

fn is_split(page:&gtk::Widget)->bool {page.first_child().is_some_and(|c|c.is::<gtk::Paned>())}
fn protected(page:&gtk::Widget,middle:bool)->bool {
    confirm_tab_close(is_split(page),page.has_css_class("termforge-terminal"),middle,page.has_css_class("tf-all-ended"))
        || files::transferring(page)
}

fn close_tab(book:&gtk::Notebook,page:&gtk::Widget,middle:bool) {
    let Some(index)=book.page_num(page) else {return};
    let split=is_split(page);
    let terminal=page.has_css_class("termforge-terminal");
    if !protected(page,middle) {
        book.remove_page(Some(index));
        return;
    }
    let name=book.tab_label(page).and_then(|h|h.first_child()).and_then(|s|s.next_sibling())
        .and_then(|w|w.downcast::<gtk::Label>().ok()).map(|l|l.text().to_string()).unwrap_or_default();
    let child=page.downgrade();
    let transfer=files::transferring(page);
    let message=if transfer {"Files are being copied. Closing this tab stops that. Files that are complete stay."}
        else if split {"Closing this tab ends all sessions in its panes."}
        else if terminal {"Closing this tab ends the active session."}
        else {"Close this tab? Unsaved work may be lost."};
    confirm_session_close(book,&name,if transfer {"Stop the file transfer?"} else if split {"Close split tab?"} else {"Close active tab?"},
        message,if split {"Close all panes"} else {"Close tab"},move || {
            let Some(p)=child.upgrade() else {return};
            if let Some(t)=detach::home(&p) {t.remove_page(t.page_num(&p));}
        });
}

fn confirm_session_close(book:&gtk::Notebook,name:&str,heading:&str,message:&str,action:&str,
                         confirmed:impl Fn()+'static) {
    let Some(parent)=book.root().and_then(|r| r.downcast::<gtk::ApplicationWindow>().ok()) else {return};
    let d=gtk::Window::builder().transient_for(&parent).modal(true).destroy_with_parent(true)
        .title(heading).build();
    let body=padded(Vertical,14,18);
    let title=gtk::Label::new(Some(name));
    title.set_max_width_chars(55);
    title.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    title.add_css_class("heading");
    body.append(&title);
    body.append(&gtk::Label::new(Some(message)));
    let row=gtk::Box::new(Horizontal,8);
    row.set_halign(gtk::Align::End);
    let cancel=gtk::Button::with_label("Cancel");
    let close=gtk::Button::with_label(action);
    close.add_css_class("destructive-action");
    row.append(&cancel);
    row.append(&close);
    body.append(&row);
    d.set_child(Some(&body));
    d.set_default_widget(Some(&cancel));
    escape_cancels(&d,&cancel);
    let weak=d.downgrade();
    cancel.connect_clicked(move |_| {if let Some(d)=weak.upgrade() {d.close();}});
    let weak=d.downgrade();
    close.connect_clicked(move |_| {
        if let Some(d)=weak.upgrade() {d.close();}
        confirmed();
    });
    d.present();
    cancel.grab_focus();
}
