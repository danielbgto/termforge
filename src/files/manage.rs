use super::*;
use std::{fs, path::{PathBuf,Component},os::unix::fs::PermissionsExt};

#[derive(Clone,Copy,PartialEq)]
enum Op { New, Rename, Delete, Mode }

fn mode(text:&str) -> Outcome<u32> {
    if text.len()!=3 || !text.bytes().all(|c| (b'0'..=b'7').contains(&c)) {
        return Err("Use three octal digits, for example 640".into());
    }
    u32::from_str_radix(text,8).map_err(|e|e.to_string())
}

pub(super) fn navigate(base:&Path, current:&Path, text:&str, home:bool) -> Outcome<PathBuf> {
    let (mut path,tail) = if text=="~" || text.starts_with("~/") {
        if !home {return Err("Use Home first for paths starting with ~".into());}
        (base.to_owned(),text[1..].trim_start_matches('/'))
    } else if text.starts_with('/') {
        if home {return Err("Choose Root / before entering an absolute remote path".into());}
        (base.to_owned(),text.trim_start_matches('/'))
    } else {
        (current.to_owned(),text)
    };
    for part in Path::new(tail).components() {
        match part {
            Component::Normal(s) => path.push(s),
            Component::CurDir => (),
            Component::ParentDir if path!=base => {path.pop();}
            _ => return Err("Path is outside this pane".into()),
        }
    }
    if !path.starts_with(base) {return Err("Path is outside this pane".into());}
    Ok(path)
}

pub(super) fn check_dir(base:&Path, dir:&Path) -> Outcome<()> {
    let mut at = base.to_owned();
    for part in dir.strip_prefix(base).map_err(|_|"Outside the current mount")?.components() {
        let Component::Normal(name) = part else {return Err("Invalid path".into())};
        at.push(name);
        if !fs::symlink_metadata(&at).map_err(|e|e.to_string())?.is_dir() {
            return Err("Choose a real directory. Symbolic links are not followed.".into());
        }
    }
    Ok(())
}

// Follow the links in a path by hand. Read by this computer, a link on the server
// would lead to a local file.
pub(super) enum Place {Here(PathBuf),Elsewhere(String)}
pub(super) fn follow(base:&Path, path:&Path, root:bool) -> Outcome<Place> {
    let mut left:Vec<std::ffi::OsString>=path.strip_prefix(base).map_err(|_|"Outside the current mount")?
        .iter().map(Into::into).rev().collect();
    let mut at=base.to_owned();
    let mut links=0;
    while let Some(part)=left.pop() {
        if part=="." || part=="/" {continue;}
        if part==".." {
            if at!=base {at.pop();} else if !root {return Err("The link leads out of the home folder. Open it from Root /".into());}
            continue;
        }
        let next=at.join(&part);
        let meta=fs::symlink_metadata(&next).map_err(|e|e.to_string())?;
        if meta.is_symlink() {
            links+=1;
            if links>40 {return Err("Too many links in this path".into());}
            let to=fs::read_link(&next).map_err(|e|e.to_string())?;
            if to.is_absolute() {
                if !root {
                    let rest:PathBuf=std::iter::once(to.as_os_str()).chain(left.iter().rev().map(|p|p.as_os_str())).collect();
                    return Ok(Place::Elsewhere(rest.to_string_lossy().into_owned()));
                }
                at=base.to_owned();
            }
            left.extend(to.iter().rev().map(Into::into));
        } else if meta.is_dir() {at=next;}
        else {return Err("This is a file, not a folder".into());}
    }
    Ok(Place::Here(at))
}

fn apply(op:Op, dir:&Path, item:Option<&Path>, text:&str) -> Outcome<()> {
    if op==Op::New || op==Op::Rename {
        if !safe_name(Path::new(text)) {return Err("Enter a single file or folder name".into());}
        let to = dir.join(text);
        if op==Op::New {return fs::create_dir(to).map_err(|e|e.to_string());}
        let from = item.ok_or("Select an item")?;
        if from==to {return Ok(());}
        return gio::File::for_path(from).move_(&gio::File::for_path(to),
            gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::NO_FALLBACK_FOR_MOVE,
            None::<&gio::Cancellable>,None).map_err(|e|e.to_string());
    }
    let path = item.ok_or("Select an item")?;
    let meta = fs::symlink_metadata(path).map_err(|e|e.to_string())?;
    if !meta.is_dir() && !meta.is_file() {return Err("Permissions require a regular file or directory".into());}
    let bits = mode(text)? | (meta.permissions().mode() & 0o7000);
    fs::set_permissions(path,fs::Permissions::from_mode(bits)).map_err(|e|e.to_string())
}

fn details(body:&gtk::Box, lines:&[String]) {
    let list=gtk::TextView::builder().editable(false).cursor_visible(false)
        .wrap_mode(gtk::WrapMode::WordChar).left_margin(8).right_margin(8)
        .top_margin(6).bottom_margin(6).build();
    list.buffer().set_text(&lines.join("\n"));
    body.append(&gtk::ScrolledWindow::builder().child(&list).has_frame(true)
        .min_content_height(120).vexpand(true).build());
}

pub(super) fn report(b:&Browser, summary:&str, failures:&[String]) {
    let Some(parent)=b.window() else {return};
    let w=gtk::Window::builder().title("File operation results").transient_for(&parent).modal(true)
        .destroy_with_parent(true).default_width(510).default_height(320).build();
    let body=padded(Vertical,10,16);
    let heading=gtk::Label::new(Some(summary));
    heading.set_wrap(true);
    body.append(&heading);
    let more=gtk::Expander::new(Some("Details"));
    let content=gtk::Box::new(Vertical,0);
    details(&content,failures);
    more.set_child(Some(&content));
    more.set_expanded(true);
    body.append(&more);
    let close=gtk::Button::with_label("Close");
    crate::escape_cancels(&w,&close);
    let weak=w.downgrade();
    close.connect_clicked(move |_|if let Some(w)=weak.upgrade(){w.close();});
    body.append(&close);
    w.set_child(Some(&body));
    w.present();
}

fn edit(b:&Rc<Browser>, i:usize, op:Op) {
    let p=&b.panes[i];
    if !p.ready.get() {return;}
    if b.busy.get() || b.cancel.borrow().is_some() || !b.jobs.borrow().is_empty() {
        b.message("Finish or clear transfers before changing files");return;
    }
    let Some(parent)=b.window() else {return};
    let Some(dir)=p.dir.borrow().path() else {return};
    let generation=p.generation.get();
    let selection=p.selection();
    if matches!(op,Op::Rename|Op::Mode) && selection.len()!=1 {
        b.message("Select one item first");return;
    }
    if op==Op::Delete {
        if selection.is_empty() {b.message("Select one or more items first");} else {delete(b,i,&parent,dir,&selection);}
        return;
    }
    let paths=if op==Op::New {Vec::new()} else {
        let Some(paths)=selection.iter().map(|f| f.path()).collect::<Option<Vec<_>>>() else {
            b.message("Unable to resolve the selection. Refresh and try again.");return;
        };
        paths
    };
    let item=paths.first().cloned();
    let name=item.as_ref().and_then(|v|v.file_name()).unwrap_or_default().to_string_lossy().to_string();
    let title=match op {Op::New=>"New folder",Op::Rename=>"Rename",_=>"Permissions"};
    let win=gtk::Window::builder().title(title).transient_for(&parent).modal(true)
        .destroy_with_parent(true).default_width(430).build();
    let body=padded(Vertical,10,16);
    win.set_child(Some(&body));
    let note=match op {
        Op::New=>String::from("Folder name"),
        Op::Rename=>format!("Rename “{name}” to"),
        _=>format!("“{name}” · owner, group, others\nRead = 4, write = 2, execute = 1. Add per digit."),
    };
    let label=gtk::Label::new(Some(&format!("{}\n\n{note}",p.path.text())));
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_max_width_chars(55);
    label.set_xalign(0.0);
    body.append(&label);
    let entry=gtk::Entry::new();
    if op==Op::Rename {entry.set_text(&name);}
    body.append(&entry);
    let bar=gtk::Box::new(Horizontal,8);
    bar.set_halign(gtk::Align::End);
    body.append(&bar);
    let cancel=gtk::Button::with_label("Cancel");
    let accept=gtk::Button::with_label("Apply");
    bar.append(&cancel);bar.append(&accept);
    crate::escape_cancels(&win,&cancel);
    accept.add_css_class("suggested-action");
    win.set_default_widget(Some(&accept));
    entry.set_activates_default(true);
    let weak=win.downgrade();
    cancel.connect_clicked(move |_| {if let Some(w)=weak.upgrade(){w.close();}});
    if op==Op::Mode {
        let Some(path)=item.clone() else {return};
        accept.set_sensitive(false);
        entry.set_sensitive(false);
        let input=entry.clone();
        let ok=accept.clone();
        worker(move || {
            let m=fs::symlink_metadata(path).map_err(|e|e.to_string())?;
            if !m.is_file() && !m.is_dir() {return Err("Cannot change a link or special file".into());}
            Ok(format!("{:03o}",m.permissions().mode()&0o777))
        },move |result| match result {
            Ok(bits)=>{
                input.set_text(&bits);input.set_sensitive(true);ok.set_sensitive(true);
                input.grab_focus();input.select_region(0,-1);
            }
            Err(e)=>input.set_text(&e),
        });
    }
    let weak=win.downgrade();
    let owner=Rc::downgrade(b);
    accept.connect_clicked(move |_| {
        let (Some(b),Some(win))=(owner.upgrade(),weak.upgrade()) else {return};
        let text=entry.text().to_string();
        if (op==Op::Mode && mode(&text).is_err()) ||
           ((op==Op::New || op==Op::Rename) && !safe_name(Path::new(&text))) {
            entry.add_css_class("error");entry.grab_focus();return;
        }
        let pane=&b.panes[i];
        if !pane.ready.get() || pane.generation.get()!=generation || b.busy.get()
            || b.cancel.borrow().is_some() || !b.jobs.borrow().is_empty() {
            win.close();b.message("Folder or transfers changed. Review the selection and retry.");return;
        }
        let guard=b.mount.borrow().clone();
        let (dir,item)=(dir.clone(),item.clone());
        let owner=Rc::downgrade(&b);
        win.close();
        b.busy.set(true);
        b.message("Updating folder…");
        worker(move || {
            if i==1 {
                let m=guard.as_ref().ok_or("Remote unavailable")?;
                if !m.live() {return Err("SSHFS disconnected".into());}
                check_dir(&m.path,&dir)?;
            }
            apply(op,&dir,item.as_deref(),&text)
        },move |result| {
            if let Some(b)=owner.upgrade() {
                b.busy.set(false);
                match result {
                    Ok(())=>b.message("Folder updated"),
                    Err(e)=>b.message(&format!("{title} failed · {e}")),
                }
                b.refresh(i);
            }
        });
    });
    win.present();
}

fn menu(b:&Rc<Browser>, i:usize, pop:&gtk::Popover) {
    let body=padded(Vertical,2,4);
    for text in ["Copy","Paste","New folder…","Rename…","Permissions…","Delete…"] {
        let btn=icons::button(text);
        btn.add_css_class("flat");
        let weak=Rc::downgrade(b);
        let popup=pop.downgrade();
        btn.connect_clicked(move |_| {
            if let Some(p)=popup.upgrade(){p.popdown();}
            let Some(b)=weak.upgrade() else {return};
            match text {
                "Copy"=>b.copy(i), "Paste"=>b.paste(i),
                "New folder…"=>edit(&b,i,Op::New), "Rename…"=>edit(&b,i,Op::Rename),
                "Permissions…"=>edit(&b,i,Op::Mode), _=>edit(&b,i,Op::Delete),
            }
        });
        body.append(&btn);
    }
    pop.set_child(Some(&body));
}

// "12 files and 3 folders, 4.5 MB"
fn inside(f:&purge::Found)->String {
    let part=|n:u64,one:&str|if n==1 {format!("1 {one}")} else {format!("{n} {one}s")};
    let mut text=match (f.files,f.folders) {
        (n,0)=>part(n,"file"),(0,n)=>part(n,"folder"),(a,b)=>format!("{} and {}",part(a,"file"),part(b,"folder"))
    };
    if f.bytes>0 {text+=&format!(", {}",glib::format_size(f.bytes));}
    text
}

fn delete(b:&Rc<Browser>,i:usize,parent:&gtk::ApplicationWindow,dir:PathBuf,selection:&[gio::File]) {
    let names:Vec<std::ffi::OsString>=selection.iter().filter_map(|f|f.basename().map(PathBuf::into_os_string)).collect();
    if names.len()!=selection.len() || selection.iter().any(|f|f.parent().and_then(|p|p.path()).as_deref()!=Some(dir.as_path())) {
        b.message("Selection changed. Refresh and select the files again.");return;
    }
    let generation=b.panes[i].generation.get();
    let mount=if i==1 {b.mount.borrow().clone()} else {None};
    if i==1 && mount.is_none() {return;}
    let count=names.len();
    let win=gtk::Window::builder().title("Delete permanently").transient_for(parent).modal(true)
        .destroy_with_parent(true).default_width(430).build();
    let body=padded(Vertical,10,16);
    win.set_child(Some(&body));
    let label=|text:&str| {
        let l=gtk::Label::new(Some(text));
        l.set_wrap(true);
        l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        l.set_max_width_chars(55);
        l.set_xalign(0.);
        body.append(&l);
        l
    };
    let what=if count==1 {format!("Permanently delete “{}”?",names[0].to_string_lossy())} else {format!("Permanently delete {count} selected items?")};
    label(&format!("{}\n\n{what}\nThis bypasses Trash and cannot be undone.",b.panes[i].path.text()));
    if count>1 {details(&body,&names.iter().map(|n|format!("{n:?}")).collect::<Vec<_>>());}
    let state=label("Looking inside…");
    let all=gtk::CheckButton::with_label(if count==1 {"Delete this folder and everything inside it"} else {"Delete the selection and everything inside its folders"});
    all.set_visible(false);
    body.append(&all);
    let bar=gtk::Box::new(Horizontal,8);
    bar.set_halign(gtk::Align::End);
    body.append(&bar);
    let cancel=gtk::Button::with_label("Cancel");
    let accept=gtk::Button::with_label(&if count==1 {"Delete".to_owned()} else {format!("Delete {count} items")});
    accept.add_css_class("destructive-action");
    accept.set_sensitive(false);
    bar.append(&cancel);bar.append(&accept);
    crate::escape_cancels(&win,&cancel);
    win.set_default_widget(Some(&cancel));
    let weak=win.downgrade();
    cancel.connect_clicked(move |_|if let Some(w)=weak.upgrade() {w.close();});
    let button=accept.downgrade();
    all.connect_toggled(move |c|if let Some(a)=button.upgrade() {a.set_sensitive(c.is_active());});

    // Count first, so that the question says what is at stake.
    let stop=gio::Cancellable::new();
    let closing=stop.clone();
    win.connect_close_request(move |_|{closing.cancel();glib::Propagation::Proceed});
    let (tx,rx)=mpsc::channel::<u64>();
    let (counting,progress)=(stop.clone(),state.downgrade());
    glib::timeout_add_local(Duration::from_millis(200),move ||{
        let Some(l)=progress.upgrade().filter(|_|!counting.is_cancelled()) else {return glib::ControlFlow::Break};
        match rx.try_iter().last() {
            Some(n)=>l.set_text(&format!("Looking inside… {n} items so far")),
            None if matches!(rx.try_recv(),Err(mpsc::TryRecvError::Disconnected))=>return glib::ControlFlow::Break,
            None=>(),
        }
        glib::ControlFlow::Continue
    });
    let root=dir==Path::new("/") || (b.from_root.get() && mount.as_ref().is_some_and(|m|m.path==dir));
    let home=if i==0 {glib::home_dir()} else {PathBuf::new()};
    let (at,list,guard,token)=(dir.clone(),names.clone(),mount.clone(),stop.clone());
    let (state,tick,button)=(state.downgrade(),all.downgrade(),accept.downgrade());
    let shown=win.downgrade();
    // What each item was when the person saw the question.
    let agreed:Rc<RefCell<Option<Vec<purge::Kind>>>>=Rc::default();
    let measured=agreed.clone();
    worker(move ||{
        let tell=move |n|{let _=tx.send(n);};
        let live=||true;
        let mut task=purge::Task::new(&token,&tell,&live);
        let (found,kinds)=purge::measure(guard.as_ref().map(|m|m.path.as_path()),&at,&list,&mut task)?;
        let empty=found==purge::Found::default();
        Ok((found,kinds,if empty {None} else {purge::refuse(root,&at,&list,&home)}))
    },move |result|{
        let (Some(state),Some(tick),Some(button))=(state.upgrade(),tick.upgrade(),button.upgrade()) else {return};
        let result=result.map(|(found,kinds,reason)|{measured.replace(Some(kinds));(found,reason)});
        match result {
            Err(e)=>{state.set_text(&e);state.add_css_class("error");}
            Ok((_,Some(reason)))=>{state.set_text(reason);state.add_css_class("error");}
            Ok((found,None)) if found==purge::Found::default()=>{state.set_visible(false);button.set_sensitive(true);}
            Ok((found,None))=>{
                let mut text=if count==1 {format!("The folder contains {}.",inside(&found))} else {format!("The selected folders contain {}.",inside(&found))};
                if found.unread>0 {text+=&format!(" {} folders could not be read and will probably stay.",found.unread);}
                state.set_text(&text);
                state.add_css_class("heading");
                tick.set_visible(true);
            }
        }
        // Fit the window to its new content.
        if let Some(w)=shown.upgrade() {w.set_default_size(430,-1);}
    });

    let weak=win.downgrade();
    let owner=Rc::downgrade(b);
    accept.connect_clicked(move |_| {
        let (Some(b),Some(win))=(owner.upgrade(),weak.upgrade()) else {return};
        win.close();
        let Some(kinds)=agreed.borrow().clone() else {return};
        let pane=&b.panes[i];
        if !pane.ready.get() || pane.generation.get()!=generation || b.busy.get()
            || b.cancel.borrow().is_some() || !b.jobs.borrow().is_empty() {
            b.message("Folder or transfers changed. Review the selection and retry.");return;
        }
        b.busy.set(true);
        b.message(&format!("Deleting {count} selected {}…",if count==1 {"item"} else {"items"}));
        // The button stops a deletion too while one runs.
        let token=gio::Cancellable::new();
        b.cancel.replace(Some(token.clone()));
        b.stop.set_child(Some(&icons::caption("Stop deleting",false)));
        b.stop.set_sensitive(true);
        let (tx,rx)=mpsc::channel::<u64>();
        let (weak,current)=(Rc::downgrade(&b),token.clone());
        glib::timeout_add_local(Duration::from_millis(200),move ||{
            let Some(b)=weak.upgrade() else {return glib::ControlFlow::Break};
            if b.cancel.borrow().as_ref()!=Some(&current) {return glib::ControlFlow::Break;}
            if let Some(n)=rx.try_iter().last() {b.message(&format!("Deleting… {n} items gone"));}
            glib::ControlFlow::Continue
        });
        let (dir,names,guard,owner)=(dir.clone(),names.clone(),mount.clone(),Rc::downgrade(&b));
        worker(move ||{
            let tell=move |n|{let _=tx.send(n);};
            let live=||guard.as_ref().is_none_or(|m|m.live());
            if !live() {return Err("SSHFS disconnected".into());}
            let mut task=purge::Task::new(&token,&tell,&live);
            let gone=purge::remove(guard.as_ref().map(|m|m.path.as_path()),&dir,&names,&kinds,&mut task)?;
            Ok((gone,task.removed,task.failed,task.errors,token.is_cancelled()))
        },move |result|{
            let Some(b)=owner.upgrade() else {return};
            b.busy.set(false);
            b.cancel.take();
            b.stop.set_sensitive(false);
            b.stop.set_child(Some(&icons::caption("Cancel transfer",false)));
            match result {
                Err(e)=>b.message(&format!("Delete failed · {e}")),
                Ok((gone,removed,failed,errors,stopped))=>{
                    let mut summary=format!("{}Deleted {gone} of {count} selected items",if stopped {"Stopped · "} else {""});
                    if removed>gone as u64 {summary+=&format!(" · {removed} files and folders in total");}
                    if failed>0 {summary+=&format!(" · {failed} {}",if failed==1 {"error"} else {"errors"});}
                    b.message(&summary);
                    if !errors.is_empty() {report(&b,&summary,&errors);}
                }
            }
            b.refresh(i);
        });
    });
    win.present();
    cancel.grab_focus();
}

pub(super) fn setup(b:&Rc<Browser>, i:usize, outer:&gtk::Box) {
    let p=&b.panes[i];
    let row=gtk::Box::new(Horizontal,4);
    p.address.set_hexpand(true);
    row.append(&p.address);
    let more=gtk::MenuButton::new();
    more.set_child(Some(&icons::caption("Actions",false)));
    let pop=gtk::Popover::new();
    menu(b,i,&pop);
    more.set_popover(Some(&pop));
    row.append(&more);
    outer.append(&row);
    let weak=Rc::downgrade(b);
    p.address.connect_activate(move |entry| {
        let Some(b)=weak.upgrade() else {return};
        let Some(current)=b.panes[i].dir.borrow().path() else {return};
        let base=if i==0 {PathBuf::from("/")} else {
            let Some(m)=b.mount.borrow().clone() else {return};
            m.path.clone()
        };
        let text=entry.text().to_string();
        let next=if i==0 && (text.as_str()=="~" || text.starts_with("~/")) {
            Ok(glib::home_dir().join(text[1..].trim_start_matches('/')))
        } else if i==1 && (if b.from_root.get() {text.as_str()=="~" || text.starts_with("~/")} else {text.starts_with('/')}) {
            return b.visit(&text);
        } else {navigate(&base,&current,text.as_str(),i==1 && !b.from_root.get())};
        match next {
            Ok(path)=>b.load(i,gio::File::for_path(path)),
            Err(e)=>b.message(&e),
        }
    });
    let keys=gtk::EventControllerKey::new();
    let weak=Rc::downgrade(b);
    keys.connect_key_pressed(move |_,key,_,state|{
        let op=match key {gdk::Key::Delete=>Op::Delete,gdk::Key::F2=>Op::Rename,_=>return glib::Propagation::Proceed};
        if state.intersects(gtk::accelerator_get_default_mod_mask()) {return glib::Propagation::Proceed;}
        if let Some(b)=weak.upgrade() {edit(&b,i,op);}
        glib::Propagation::Stop
    });
    p.list.view.add_controller(keys);
    let click=gtk::GestureClick::new();
    click.set_button(3);
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak=Rc::downgrade(b);
    click.connect_pressed(move |gesture,_,x,y| {
        let Some(b)=weak.upgrade() else {return};
        let list=&b.panes[i].list;
        list.point(x,y);
        gesture.set_state(gtk::EventSequenceState::Claimed);
        let popup=gtk::Popover::new();
        menu(&b,i,&popup);
        popup.set_parent(&list.scroll);
        let at=list.rows.compute_point(&list.scroll,&gtk::graphene::Point::new(x as f32,y as f32)).unwrap_or_else(gtk::graphene::Point::zero);
        popup.set_pointing_to(Some(&gdk::Rectangle::new(at.x() as i32,at.y() as i32,1,1)));
        popup.connect_closed(|pop| {let p=pop.clone();glib::idle_add_local_once(move || p.unparent());});
        popup.popup();
        crate::release(&list.rows,x,y);
    });
    p.list.rows.add_controller(click);
    let drag=gtk::DragSource::new();
    drag.set_actions(gdk::DragAction::COPY);
    drag.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak=Rc::downgrade(b);
    drag.connect_prepare(move |_,x,y| {
        let b=weak.upgrade()?;
        let p=&b.panes[i];
        if !p.list.point(x,y) {return None;}
        crate::release(&p.list.rows,x,y);
        let data=gdk::FileList::from_array(&p.selection());
        Some(gdk::ContentProvider::for_value(&data.to_value()))
    });
    p.list.rows.add_controller(drag);
    let drop=gtk::DropTarget::new(gdk::FileList::static_type(),gdk::DragAction::COPY);
    let weak=Rc::downgrade(b);
    drop.connect_drop(move |_,v,_,_| {
        let (Some(b),Ok(data))=(weak.upgrade(),v.get::<gdk::FileList>()) else {return false};
        b.submit(data.files(),i)
    });
    p.list.scroll.add_controller(drop);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn path_boundaries_and_modes() {
        let home=Path::new("/mount");
        assert_eq!(navigate(home,home,"~/logs",true).unwrap(),home.join("logs"));
        assert_eq!(navigate(home,&home.join("logs"),"../other",true).unwrap(),home.join("other"));
        assert!(navigate(home,home,"../outside",true).is_err());
        assert!(navigate(home,home,"/etc",true).is_err());
        assert_eq!(navigate(home,home,"/etc",false).unwrap(),home.join("etc"));
        assert_eq!(mode("640").unwrap(),0o640);
        for bad in ["88","7777","688","---"," 75"] {assert!(mode(bad).is_err());}
    }
    #[test]
    fn file_actions() {
        let dir=std::env::temp_dir().join(format!("termforge-{}",glib::uuid_string_random()));
        fs::create_dir(&dir).unwrap();
        assert!(apply(Op::New,&dir,None,"../invalid").is_err());
        apply(Op::New,&dir,None,"test").unwrap();
        let folder=dir.join("test");
        let first=folder.join("first");
        fs::write(&first,b"example").unwrap();
        apply(Op::Mode,&folder,Some(&first),"600").unwrap();
        assert_eq!(fs::metadata(&first).unwrap().permissions().mode() & 0o777,0o600);
        let second=folder.join("second");
        fs::write(&second,b"existing").unwrap();
        assert!(apply(Op::Rename,&folder,Some(&first),"second").is_err());
        assert_eq!(fs::read(&second).unwrap(),b"existing");
        apply(Op::Rename,&folder,Some(&first),"third").unwrap();
        std::os::unix::fs::symlink(&folder,dir.join("link")).unwrap();
        assert!(check_dir(&dir,&dir.join("link")).is_err());
        fs::remove_file(dir.join("link")).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }
    // The base stands for / or for the home folder on a server.
    #[test]
    fn links_stay_on_the_server() {
        use std::os::unix::fs::symlink;
        let dir=tempfile::tempdir().unwrap();
        let base=dir.path();
        fs::create_dir_all(base.join("usr/bin")).unwrap();
        fs::create_dir_all(base.join("var/www/html")).unwrap();
        fs::write(base.join("usr/file"),"").unwrap();
        for (to,at) in [("usr/bin","bin"),("/var/www","site"),("../../usr","var/www/up"),("../..","usr/out"),("loop","loop"),("missing","broken")] {
            symlink(to,base.join(at)).unwrap();
        }
        let go=|path:&str,root|match follow(base,&base.join(path),root) {
            Ok(Place::Here(p))=>p.strip_prefix(base).unwrap().display().to_string(),
            Ok(Place::Elsewhere(t))=>format!("elsewhere {t}"),
            Err(_)=>"error".into(),
        };
        assert_eq!((go("bin",true),go("var/www/up/bin",true),go("site/html",true)),("usr/bin".into(),"usr/bin".into(),"var/www/html".into()));
        // An absolute link leads to the folder on the server, never to one here.
        assert_eq!((go("site/html",false),go("bin",false)),("elsewhere /var/www/html".into(),"usr/bin".into()));
        assert_eq!((go("usr/out",true),go("usr/out",false)),("".into(),"error".into()));
        for bad in ["loop","broken","usr/file","nothing"] {assert_eq!(go(bad,true),"error","{bad}");}
    }
}
