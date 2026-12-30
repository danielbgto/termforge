mod icons;
mod manage;
mod purge;
mod queue;
use queue::Job;
// Each tab owns its actions. Worker threads never access GTK widgets.
use gtk::{gdk, gio, glib, prelude::*, Orientation::{Horizontal, Vertical}};
use std::{cell::{Cell, RefCell}, rc::Rc, path::Path, time::Duration, sync::mpsc};
use crate::{padded, session::Remote};

type Outcome<T> = Result<T, String>;
const ATTRS: &str = "standard::name,standard::type,standard::size,standard::is-symlink";
const NOFOLLOW: gio::FileQueryInfoFlags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;

use crate::mount::Mount;
use crate::conflict::{self,Choice,Question};
use std::sync::Arc;

struct Entry {
    file: gio::File,
    name: String,
    folder: bool,
    size: i64,
    link: bool,
}

fn safe_name(path: &Path) -> bool {
    path.file_name() == Some(path.as_os_str()) && !path.as_os_str().is_empty()
}

fn read_dir(dir: &gio::File, cancel: &gio::Cancellable) -> Outcome<Vec<Entry>> {
    let iter = dir.enumerate_children(ATTRS, NOFOLLOW, Some(cancel)).map_err(|e|e.to_string())?;
    let mut entries = vec![];
    while let Some(info) = iter.next_file(Some(cancel)).map_err(|e|e.to_string())? {
        let name = info.name();
        if !safe_name(&name) {return Err("Invalid directory entry".into());}
        entries.push(Entry {file:dir.child(&name), name:name.to_string_lossy().into_owned(),
            folder:info.file_type()==gio::FileType::Directory, size:info.size(),
            link:info.is_symlink() || info.file_type()==gio::FileType::SymbolicLink});
    }
    entries.sort_by_cached_key(|e| (!e.folder,e.name.to_lowercase()));
    Ok(entries)
}

#[derive(Default)]
struct CopyReport {
    copied:usize,merged:usize,links:usize,errors:usize,details:Vec<String>,
}
impl CopyReport {
    fn record(&mut self,file:&gio::File,reason:&str) {
        if self.details.len()<200 {
            self.details.push(format!("{} · {reason}",file.parse_name()));
        } else if self.details.len()==200 {self.details.push("Additional entries omitted".into());}
    }
    fn recover(&mut self,file:&gio::File,error:String,cancel:&gio::Cancellable,mount:Option<&Mount>)->Outcome<()> {
        if cancel.is_cancelled() || error=="Transfer stopped by user" || error=="Lost SSHFS mount" {return Err(error);}
        if mount.is_some_and(|m|!m.live()){return Err("Lost SSHFS mount".into());}
        self.errors+=1;
        self.record(file,&error);
        Ok(())
    }
}

#[cfg(test)]
fn transfer(src: &gio::File, dest: &gio::File, cancel: &gio::Cancellable,
            depth: usize, progress: &mpsc::Sender<String>,
            choose: &mut dyn FnMut(std::path::PathBuf,i64,u64)->Choice) -> Outcome<()> {
    copy_entry(src,dest,cancel,depth,progress,choose,&mut CopyReport::default(),None)
}

fn copy_entry(src: &gio::File, dest: &gio::File, cancel: &gio::Cancellable,
            depth: usize, progress: &mpsc::Sender<String>,
            choose: &mut dyn FnMut(std::path::PathBuf,i64,u64)->Choice,
            stats:&mut CopyReport, mount:Option<&Mount>) -> Outcome<()> {
    if cancel.is_cancelled(){return Err("Cancelled".into());}
    if depth > 100 {return Err("Folder nesting limit exceeded".into());}
    let name = src.basename().filter(|n|safe_name(n)).ok_or("Invalid source name")?;
    let out = dest.child(&name);
    let meta = src.query_info(ATTRS,NOFOLLOW,Some(cancel)).map_err(|e|e.to_string())?;
    if meta.is_symlink() || meta.file_type()==gio::FileType::SymbolicLink {
        stats.links+=1;
        stats.record(src,"Skipped symbolic link");
        return Ok(());
    }
    let dir=dest.path().ok_or("Missing destination folder")?;
    if !std::fs::symlink_metadata(&dir).map_err(|e|e.to_string())?.is_dir(){
        return Err("Destination must be a real folder".into());
    }
    let label = name.to_string_lossy();
    let _ = progress.send(format!("Copying {label}"));
    match meta.file_type() {
        gio::FileType::Directory => {
            if dest.equal(src) || dest.has_prefix(src) || out.equal(src) {return Err("Destination is inside the source".into());}
            if mount.is_some_and(|m|!m.live()){return Err("Lost SSHFS mount".into());}
            let path=out.path().ok_or("Missing destination path")?;
            match std::fs::symlink_metadata(&path){
                Ok(existing) if existing.is_dir()=>stats.merged+=1,
                Ok(_)=>return Err("Cannot merge into a link, file or special entry".into()),
                Err(e) if e.kind()==std::io::ErrorKind::NotFound=>
                    out.make_directory(Some(cancel)).map_err(|e|format!("{label} · {e}"))?,
                Err(e)=>return Err(e.to_string()),
            }
            for entry in read_dir(src,cancel)? {
                if let Err(e)=copy_entry(&entry.file,&out,cancel,depth+1,progress,choose,stats,mount){
                    stats.recover(&entry.file,e,cancel,mount)?;
                }
            }
        }
        gio::FileType::Regular => {
            let mut last = -1;
            let mut report = |done:i64,total:i64| {
                if total > 0 {
                    let pct = done.saturating_mul(100)/total;
                    if pct != last {
                        let _ = progress.send(format!("{label} · {pct}%"));
                        last = pct;
                    }
                }
            };
            let path = out.path().ok_or("Missing destination path")?;
            let upload=mount.filter(|m|path.starts_with(&m.path));
            match std::fs::symlink_metadata(&path) {
                Ok(old) if old.is_file() => {
                    match choose(path.clone(),meta.size(),old.len()) {
                        Choice::Skip | Choice::SkipAll => return Ok(()),
                        Choice::Stop => return Err("Transfer stopped by user".into()),
                        Choice::KeepBoth => {
                            let saved = conflict::keep_both(src,&path,upload,cancel,&mut report)
                                .map_err(|e|format!("{label} · {e}"))?;
                            let _ = progress.send(format!("Saved as {}",saved.file_name().unwrap_or_default().to_string_lossy()));
                        }
                        Choice::Replace | Choice::ReplaceAll => {
                            let input = src.path().ok_or("Missing source path")?;
                            conflict::replace(&input,&path,&old,upload.is_some(),cancel,&mut report)
                                .map_err(|e|format!("{label} · {e}"))?;
                        }
                    }
                }
                Ok(_) => return Err(format!("{label} · cannot overwrite a folder, link or special file")),
                Err(e) if e.kind()==std::io::ErrorKind::NotFound => {
                    conflict::create(src,&path,upload,cancel,&mut report)
                        .map_err(|e|format!("{label} · {e}"))?;
                }
                Err(e) => return Err(format!("{label} · {e}")),
            }
            stats.copied+=1;
        }
        _ => return Err(format!("Unsupported file type · {label}")),
    }
    Ok(())
}

pub(crate) fn worker<T: Send+'static>(work: impl FnOnce()->Outcome<T> + Send+'static,
                           finish: impl FnOnce(Outcome<T>)+'static) {
    let (tx,rx) = mpsc::channel();
    std::thread::spawn(move || { let _ = tx.send(work()); });
    let mut callback = Some(finish);
    glib::timeout_add_local(Duration::from_millis(60),move || {
        let result = match rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return glib::ControlFlow::Continue,
            Err(_) => Err("Background task stopped".into()),
        };
        if let Some(cb) = callback.take() {cb(result);}
        glib::ControlFlow::Break
    });
}

struct Pane {
    list: gtk::ListBox,
    path: gtk::Label,
    address: gtk::Entry,
    dir: RefCell<gio::File>,
    entries: RefCell<Vec<Entry>>,
    generation: Cell<u64>,
    ready: Cell<bool>,
}

impl Pane {
    fn new(dir:gio::File) -> Self {
        let list = gtk::ListBox::new();
        list.set_selection_mode(gtk::SelectionMode::Multiple);
        list.set_activate_on_single_click(false);
        let path = gtk::Label::new(Some("Connecting…"));
        path.set_xalign(0.0);
        path.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        Self { list,path,address:gtk::Entry::new(),dir:RefCell::new(dir),entries:RefCell::default(),
            generation:Cell::new(0),ready:Cell::new(false) }
    }
    fn selection(&self) -> Vec<gio::File> {
        self.list.selected_rows().iter().filter_map(|row|
            self.entries.borrow().get(row.index() as usize).map(|e|e.file.clone())).collect()
    }
}

const ROOT_HINT:&str="Remote root · choose a writable folder before uploading";

struct Browser {
    busy: Cell<bool>,
    paused: Cell<bool>,
    jobs: RefCell<std::collections::VecDeque<Job>>,
    running: RefCell<String>,
    queue_view: gtk::Expander,
    queue_label: gtk::Label,
    panes: [Pane;2],
    remote: Remote,
    mount: RefCell<Option<Arc<Mount>>>,
    connecting: Cell<bool>,
    from_root: Cell<bool>,
    wanted: RefCell<Option<String>>,
    active: Cell<usize>,
    status: gtk::Label,
    stop: gtk::Button,
    cancel: RefCell<Option<gio::Cancellable>>,
    life: gio::Cancellable,
    hidden: Cell<bool>,
}

thread_local! {
    static OPEN:RefCell<Vec<(glib::WeakRef<gtk::Box>,std::rc::Weak<Browser>)>>=const {RefCell::new(Vec::new())};
}
fn open_tabs()->Vec<(gtk::Box,Rc<Browser>)> {
    OPEN.with(|o|{
        o.borrow_mut().retain(|(page,b)|page.upgrade().is_some() && b.strong_count()>0);
        o.borrow().iter().filter_map(|(page,b)|Some((page.upgrade()?,b.upgrade()?))).collect()
    })
}
// File tabs with a running copy.
pub fn transferring(page:&gtk::Widget)->bool {
    open_tabs().iter().any(|(p,b)|p.upcast_ref::<gtk::Widget>()==page && b.moving())
}
pub fn transfers()->usize {open_tabs().iter().filter(|(_,b)|b.moving()).count()}
// Stop all copies. Each one removes its incomplete file, then transfers() counts down.
pub fn stop_transfers() {
    for (_,b) in open_tabs() {
        b.jobs.borrow_mut().clear();
        if let Some(c)=b.cancel.borrow().as_ref() {c.cancel();}
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.life.cancel();
        if let Some(c) = self.cancel.borrow().as_ref() {c.cancel();}
    }
}

impl Browser {
    // The tab can move between windows.
    fn window(&self)->Option<gtk::ApplicationWindow> {crate::detach::window_of(&self.status)}
    fn moving(&self)->bool {self.cancel.borrow().is_some()}
    fn message(&self,text:&str) {
        self.status.set_text(text);
        self.status.set_tooltip_text(Some(text));
    }
    fn reconnect(self:&Rc<Self>) {
        self.location(self.from_root.get(),true);
    }
    // Open a typed path in the other view: / for the whole system, ~ for home.
    fn visit(self:&Rc<Self>,text:&str) {
        self.wanted.replace(Some(text.to_owned()));
        self.location(text.starts_with('/'),false);
        if !self.connecting.get() {self.wanted.take();}
    }
    fn location(self:&Rc<Self>, root:bool, force:bool) {
        if self.busy.get() || self.cancel.borrow().is_some() || !self.jobs.borrow().is_empty() {self.message("Finish or clear transfers before reconnecting");return;}
        if self.connecting.get() {return;}
        if !force && self.from_root.get() == root {
            if let Some(m) = self.mount.borrow().clone() {
                if m.live() {
                    self.load(1,gio::File::for_path(&m.path));
                    return;
                }
            }
        }
        self.connecting.set(true);
        self.from_root.set(root);
        let p = &self.panes[1];
        p.generation.set(p.generation.get()+1);
        p.ready.set(false);
        p.list.set_sensitive(false);
        p.path.set_text("Connecting via OpenSSH…");
        self.message("Starting SSHFS · check for a login prompt");
        self.mount.take();
        let remote = self.remote.clone();
        let cancel = self.life.clone();
        let weak = Rc::downgrade(self);
        worker(move || Mount::connect(&remote,root,&cancel),move |result| {
            let Some(b)=weak.upgrade() else {return};
            b.connecting.set(false);
            match result {
                Ok(m) => {
                    let root = gio::File::for_path(&m.path);
                    let typed = b.wanted.take();
                    let next = typed.as_deref().map(|text|manage::navigate(&m.path,&m.path,text,!b.from_root.get()));
                    b.mount.replace(Some(Arc::new(m)));
                    b.panes[1].dir.replace(root.clone());
                    match next {
                        Some(Ok(path)) => {b.message("SFTP connected");b.load(1,gio::File::for_path(path));}
                        Some(Err(e)) => {b.message(&e);b.load(1,root);}
                        None => {
                            b.message(if b.from_root.get() {ROOT_HINT} else {"SFTP connected · remote home"});
                            b.load(1,root);
                        }
                    }
                }
                Err(e) => {
                    b.wanted.take();
                    b.panes[1].path.set_text("Login failed · Refresh to retry");
                    eprintln!("{e}");
                    b.message(&e);
                }
            }
        });
    }
    fn refresh(self:&Rc<Self>, i:usize) {
        if i==1 && !self.mount.borrow().as_ref().is_some_and(|m|m.live()) {
            self.reconnect(); return;
        }
        let dir = self.panes[i].dir.borrow().clone();
        self.load(i,dir);
    }
    fn load(self:&Rc<Self>, i:usize, dir:gio::File) {
        let guard = if i==1 {
            let Some(m) = self.mount.borrow().clone() else {return};
            let root = gio::File::for_path(&m.path);
            if !dir.equal(&root) && !dir.has_prefix(&root) {return;}
            if !m.live() {self.message("Disconnected · click Reconnect");return;}
            Some(m)
        } else {None};
        let pane = &self.panes[i];
        let serial = pane.generation.get()+1;
        pane.generation.set(serial);
        pane.ready.set(false);
        pane.path.set_text("Loading…");
        pane.list.set_sensitive(false);
        let weak = Rc::downgrade(self);
        let cancel = self.life.clone();
        let target = dir.clone();
        worker(move || {
            if let Some(m)=guard.as_ref() {
                manage::check_dir(&m.path,&target.path().ok_or("Missing folder")?)?;
            }
            read_dir(&target,&cancel)
        },move |result| {
            let Some(b) = weak.upgrade() else {return};
            let p = &b.panes[i];
            if serial != p.generation.get() {return;}
            let mut entries = match result {
                Ok(v) => v,
                Err(e) => {
                    p.path.set_text("Cannot open · Refresh to go back");
                    b.message(&e); return;
                }
            };
            if !b.hidden.get() { entries.retain(|e| !e.name.starts_with('.')); }
            let display = if i==1 {
                let Some(m)=b.mount.borrow().clone() else {return};
                let path=dir.path().unwrap_or_default();
                let rel=path.strip_prefix(&m.path).unwrap_or(Path::new(""));
                format!("{}:{}{}",b.remote.target,if b.from_root.get() {"/"} else {"~/"},rel.display())
            } else {dir.parse_name().to_string()};
            if i==1 && b.status.text()==ROOT_HINT && b.mount.borrow().as_ref().is_some_and(|m|dir.path().as_ref()!=Some(&m.path)) {
                b.message("SFTP connected");
            }
            let address = if i==1 {&display[b.remote.target.len()+1..]} else {display.as_str()};
            p.address.set_text(address);
            p.address.set_tooltip_text(Some("Edit the path and press Enter to open it"));
            p.path.set_text(display.as_str());
            p.path.set_tooltip_text(Some(display.as_str()));
            p.dir.replace(dir);
            while let Some(row) = p.list.row_at_index(0) {p.list.remove(&row);}
            for e in &entries {
                let row = padded(Horizontal,6,4);
                row.append(&icons::file(&e.name,e.folder,e.link));
                let label = gtk::Label::new(Some(&e.name));
                label.set_single_line_mode(true);
                label.set_xalign(0.0);
                label.set_hexpand(true);
                label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
                label.set_tooltip_text(Some(&e.name));
                row.append(&label);
                if !e.folder {
                    let size = gtk::Label::new(Some(&glib::format_size(e.size.max(0) as u64)));
                    size.add_css_class("dim-label");
                    row.append(&size);
                }
                p.list.append(&row);
            }
            p.entries.replace(entries);
            p.list.set_sensitive(true);
            p.ready.set(true);
        });
    }
    fn copy(&self,i:usize) {
        let p = &self.panes[i];
        if !p.ready.get() {return;}
        let files = p.selection();
        if files.is_empty() {self.message("Select files or folders first");return;}
        p.list.clipboard().set(&gdk::FileList::from_array(&files));
        self.message(&format!("Copied {} item(s) · choose Paste in the destination pane",files.len()));
    }
    fn paste(self:&Rc<Self>, i:usize) {
        let weak = Rc::downgrade(self);
        let serial = self.panes[i].generation.get();
        self.panes[i].list.clipboard().read_value_async(gdk::FileList::static_type(),
            glib::Priority::DEFAULT,Some(&self.life),move |value| {
                let Some(b) = weak.upgrade() else {return};
                if serial != b.panes[i].generation.get() {return;}
                match value.ok().and_then(|v|v.get::<gdk::FileList>().ok()) {
                    Some(list) => b.start(list.files(),i),
                    None => b.message("Copy files first · the clipboard contains no file list"),
                }
            });
    }
    fn start(self:&Rc<Self>,files:Vec<gio::File>,i:usize) {
        self.submit(files,i);
    }
    fn run_job(self:&Rc<Self>,job:Job) {
        let Job {files,i,dest,target}=job;
        let Some(m)=self.mount.borrow().clone() else {self.message("Disconnected");return};
        let at_root=i==1 && self.from_root.get() && dest.equal(&gio::File::for_path(&m.path));
        let destination=dest.clone();
        let cancel = gio::Cancellable::new();
        self.cancel.replace(Some(cancel.clone()));
        self.stop.set_sensitive(true);
        self.message("Starting transfer…");
        let (tx,rx) = mpsc::channel::<String>();
        let (questions,pending) = mpsc::channel::<Question>();

        let current = cancel.clone();
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(100),move || {
            let Some(b) = weak.upgrade() else {return glib::ControlFlow::Break};
            if b.cancel.borrow().as_ref()!=Some(&current) {return glib::ControlFlow::Break;}
            if let Ok(q) = pending.try_recv() {
                if let Some(win) = b.window() {
                    conflict::prompt(&win,q,&target);
                }
            }
            if let Some(s) = rx.try_iter().last() {b.message(&s);}
            glib::ControlFlow::Continue
        });
        let weak = Rc::downgrade(self);
        worker(move || {
            let mut batch = conflict::Batch::default();
            let mut choose = |path,incoming,existing| {
                batch.decide(|| conflict::ask(&questions,path,incoming,existing,&cancel))
            };
            let mut stats=CopyReport::default();
            let result=(||->Outcome<()> {
            for file in files {
                if !m.live() {return Err("Lost SSHFS mount".into());}
                if i==1 {
                    manage::check_dir(&m.path,&dest.path().ok_or("Missing folder")?)?;
                } else {
                    let parent=file.parent().and_then(|p|p.path()).ok_or("Missing source folder")?;
                    manage::check_dir(&m.path,&parent)?;
                }
                if let Err(e)=copy_entry(&file,&dest,&cancel,0,&tx,&mut choose,&mut stats,Some(&m)){
                    stats.recover(&file,e,&cancel,Some(&m))?;
                }
            }
            if !m.live(){return Err("Lost SSHFS mount".into());}
            Ok(())
            })();
            Ok((stats,batch.skipped,batch.renamed,result.err()))
        },move |result| {
            if let Some(b) = weak.upgrade() {
                b.cancel.take();
                b.stop.set_sensitive(false);
                let failed=match result {
                    Ok((stats,skipped,renamed,stop))=>{
                        let prefix=match &stop {
                            Some(reason)=>format!("Stopped · {reason} · earlier copies kept"),
                            None if stats.errors>0 && at_root=>"Check write permissions in / or try Home".into(),
                            None=>"Transfer finished".into(),
                        };
                        let summary=format!("{prefix} · {} copied · {} folders merged · {} links skipped · {skipped} skipped · {renamed} renamed · {} errors",
                            stats.copied,stats.merged,stats.links,stats.errors);
                        b.message(&summary);
                        if stats.errors>0 && !stats.details.is_empty(){manage::report(&b,&summary,&stats.details);}
                        stop.is_some() || stats.errors>0
                    }
                    Err(e)=>{b.message(&e);true}
                };
                if b.panes[i].ready.get() && b.panes[i].dir.borrow().equal(&destination) {
                    b.refresh(i);
                }
                if failed && !b.jobs.borrow().is_empty() {
                    b.paused.set(true);
                    b.queue_view.set_expanded(true);
                }
                b.advance();
            }
        });
    }
}

fn button(bar:&gtk::Box, label:&str, b:&Rc<Browser>, f:impl Fn(&Rc<Browser>)+'static) {
    let btn = icons::button(label);
    let weak = Rc::downgrade(b);
    btn.connect_clicked(move |_| {if let Some(b)=weak.upgrade() {f(&b);}});
    bar.append(&btn);
}

fn pane_view(b:&Rc<Browser>, i:usize) -> gtk::Box {
    let p = &b.panes[i];
    let outer = padded(Vertical,6,6);
    outer.add_css_class("tf-file-pane");
    outer.append(&icons::caption(if i==0 {"Local computer"} else {"Remote · SFTP"},true));
    outer.append(&p.path);
    let bar = gtk::Box::new(Horizontal,4);
    if i==1 {
        button(&bar,"Home",b,|b| b.location(false,false));
        button(&bar,"Root /",b,|b| b.location(true,false));
    }
    button(&bar,"Up",b,move |b| {
        let parent = b.panes[i].dir.borrow().parent();
        if let Some(dir) = parent {b.load(i,dir);}
    });
    button(&bar,"Refresh",b,move |b| b.refresh(i));
    button(&bar,"Copy",b,move |b| b.copy(i));
    button(&bar,"Paste",b,move |b| b.paste(i));
    outer.append(&bar);
    let scroll = gtk::ScrolledWindow::builder().child(&p.list).vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never).has_frame(true).build();
    manage::setup(b,i,&outer,&scroll);
    outer.append(&scroll);
    let weak = Rc::downgrade(b);
    p.list.connect_row_activated(move |_,row| {
        let Some(b)=weak.upgrade() else {return};
        let entries = b.panes[i].entries.borrow();
        if let Some(e) = entries.get(row.index() as usize) {
            if e.folder && !e.link {b.load(i,e.file.clone());}
            else {b.message("Use Copy and Paste or the transfer buttons");}
        }
    });
    let focus = gtk::EventControllerFocus::new();
    let weak = Rc::downgrade(b);
    focus.connect_enter(move |_| {if let Some(b)=weak.upgrade(){b.active.set(i);}});
    outer.add_controller(focus);
    outer.set_focusable(true);
    let click = gtk::GestureClick::new();
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(b);
    click.connect_pressed(move |_,_,_,_| {
        if let Some(b)=weak.upgrade(){b.active.set(i);}

    });
    outer.add_controller(click);
    outer
}

// An SSH process running inside the remote shell can be connected to
// a different machine. Always identify the launch target before mounting.
pub fn confirm_host(parent:&gtk::ApplicationWindow,tabs:&gtk::Notebook,remote:&Remote) {
    let win=gtk::Window::builder().title("Open SFTP").transient_for(parent)
        .modal(true).destroy_with_parent(true).default_width(470).build();
    crate::icons::window(&win);
    let body=padded(Vertical,10,16);
    win.set_child(Some(&body));
    let host=gtk::Label::new(Some(&remote.title()));
    host.add_css_class("heading");
    host.set_xalign(0.);
    host.set_wrap(true);
    host.set_wrap_mode(gtk::pango::WrapMode::Char);
    host.set_max_width_chars(52);
    body.append(&host);
    let mut info=String::new();
    if remote.port.is_none(){info.push_str("Port from OpenSSH configuration or default\n");}
    if !remote.jump.is_empty(){info.push_str(&format!("Via {}\n",remote.jump));}
    info.push_str("Check the destination before connecting. For a second SSH login from a remote shell, choose Another host.");
    let label=gtk::Label::new(Some(&info));
    label.set_xalign(0.);
    label.set_wrap(true);
    label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    label.set_max_width_chars(52);
    body.append(&label);
    let bar=gtk::Box::new(Horizontal,8);
    bar.set_halign(gtk::Align::End);
    body.append(&bar);
    let cancel=gtk::Button::with_label("Cancel");
    let other=gtk::Button::with_label("Another host…");
    let connect=gtk::Button::with_label("Open SFTP");
    connect.add_css_class("suggested-action");
    for button in [&cancel,&other,&connect] {bar.append(button);}
    crate::escape_cancels(&win,&cancel);
    let weak=win.downgrade();
    cancel.connect_clicked(move |_|if let Some(w)=weak.upgrade(){w.close();});
    let (weak,owner)=(win.downgrade(),parent.downgrade());
    other.connect_clicked(move |_|{
        if let (Some(w),Some(parent))=(weak.upgrade(),owner.upgrade()) {
            w.close();
            let _=gtk::prelude::WidgetExt::activate_action(&parent,"win.sftp-other",None);
        }
    });
    let (weak,tabs,remote)=(win.downgrade(),tabs.downgrade(),remote.clone());
    connect.connect_clicked(move |_|{
        if let (Some(w),Some(tabs))=(weak.upgrade(),tabs.upgrade()) {
            w.close();
            open(&tabs,&remote.title(),&remote);
        }
    });
    win.set_default_widget(Some(&connect));
    win.present();
    connect.grab_focus();
}

pub fn open(tabs:&gtk::Notebook, name:&str, remote:&Remote) {
    let server = gio::File::for_path("/");
    let local = gio::File::for_path(glib::home_dir());
    let b = Rc::new(Browser {
        busy:Cell::new(false), paused:Cell::new(false), jobs:RefCell::default(),
        running:RefCell::default(), queue_view:gtk::Expander::new(None),
        queue_label:gtk::Label::new(None),
        remote:remote.clone(), mount:RefCell::new(None), connecting:Cell::new(false), from_root:Cell::new(false),wanted:RefCell::default(),
        panes:[Pane::new(local),Pane::new(server.clone())],
        active:Cell::new(0),status:gtk::Label::new(Some("Connecting to SFTP…")),
        stop:icons::button("Cancel transfer"),cancel:RefCell::new(None),
        life:gio::Cancellable::new(),hidden:Cell::new(false),
    });
    let page = padded(Vertical,4,6);
    let bar = gtk::Box::new(Horizontal,6);
    button(&bar,"Upload",&b,|b| b.start(b.panes[0].selection(),1));
    button(&bar,"Download",&b,|b| b.start(b.panes[1].selection(),0));
    button(&bar,"Reconnect",&b,|b| b.reconnect());
    let hidden = gtk::CheckButton::with_label("Hidden files");
    let weak = Rc::downgrade(&b);
    hidden.connect_toggled(move |check| {
        if let Some(b) = weak.upgrade() {
            b.hidden.set(check.is_active());
            for i in 0..2 {if b.panes[i].ready.get() {b.refresh(i);}}
        }
    });
    bar.append(&hidden);
    b.stop.set_sensitive(false);
    let weak = Rc::downgrade(&b);
    b.stop.connect_clicked(move |_| {
        if let Some(b) = weak.upgrade() {
            if let Some(c)=b.cancel.borrow().as_ref() {c.cancel();}
        }
    });
    bar.append(&b.stop);
    page.append(&bar);
    let split = gtk::Paned::new(Horizontal);
    split.set_start_child(Some(&pane_view(&b,0)));
    split.set_end_child(Some(&pane_view(&b,1)));
    split.set_vexpand(true);
    page.append(&split);
    queue::view(&b);
    page.append(&b.queue_view);
    b.status.set_xalign(0.0);
    b.status.set_ellipsize(gtk::pango::EllipsizeMode::End);
    b.status.set_selectable(true);
    page.append(&b.status);
    let actions = gio::SimpleActionGroup::new();
    for id in ["copy","paste"] {
        let a = gio::SimpleAction::new(id,None);
        let browser = Rc::downgrade(&b);
        a.connect_activate(move |_,_| {
            let Some(browser) = browser.upgrade() else {return};
            let i = browser.active.get();
            if id=="copy" {browser.copy(i);} else {browser.paste(i);}
        });
        actions.add_action(&a);
    }
    let repeat=gio::SimpleAction::new("sftp",None);
    let (here,host)=(page.downgrade(),remote.clone());
    repeat.connect_activate(move |_,_|{
        let Some(page)=here.upgrade() else {return};
        if let (Some(win),Some(tabs))=(crate::detach::window_of(&page),crate::detach::home(&page)) {
            confirm_host(&win,&tabs,&host);
        }
    });
    actions.add_action(&repeat);
    page.insert_action_group("files",Some(&actions));
    crate::available::provide(&page,|id|matches!(id,"copy"|"paste"));
    crate::keep(&page,b.clone());
    OPEN.with(|o|o.borrow_mut().push((page.downgrade(),Rc::downgrade(&b))));
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak = Rc::downgrade(&b);
    keys.connect_key_pressed(move |_,key,_,state| {
        if state.contains(gdk::ModifierType::CONTROL_MASK) {
            if let Some(b) = weak.upgrade() {
                if b.panes.iter().any(|p|p.address.has_focus() || p.address.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN)) {
                    return glib::Propagation::Proceed;
                }
                if key==gdk::Key::c {b.copy(b.active.get());return glib::Propagation::Stop;}
                if key==gdk::Key::v {b.paste(b.active.get());return glib::Propagation::Stop;}
            }
        }
        glib::Propagation::Proceed
    });
    page.add_controller(keys);
    crate::add_tab(tabs,&page,&format!("Files · {name}"));
    b.refresh(0);
    b.reconnect();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filenames() {
        for name in [".","..","/etc","sub/file","foo/",""] {assert!(!safe_name(Path::new(name)));}
    }
    #[test]
    fn merge_skips_links_and_preserves_existing_files(){
        let root=tempfile::tempdir().unwrap();
        let a=root.path().join("source");
        let b=root.path().join("dest");
        let out=b.join("source");
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("keep"),"existing").unwrap();
        std::os::unix::fs::symlink("missing",a.join("a-link")).unwrap();
        std::fs::write(a.join("z-file"),"new").unwrap();
        std::fs::create_dir(a.join("blocked")).unwrap();
        std::os::unix::fs::symlink(root.path(),out.join("blocked")).unwrap();
        std::fs::write(a.join("blocked/escape"),"no").unwrap();
        let mut stats=CopyReport::default();
        let (tx,_)=mpsc::channel();
        copy_entry(&gio::File::for_path(a),&gio::File::for_path(b),&gio::Cancellable::new(),0,
            &tx,&mut |_,_,_|Choice::Stop,&mut stats,None).unwrap();
        assert_eq!((stats.copied,stats.merged,stats.links,stats.errors),(1,1,1,1));
        assert_eq!(std::fs::read_to_string(out.join("keep")).unwrap(),"existing");
        assert_eq!(std::fs::read_to_string(out.join("z-file")).unwrap(),"new");
        assert!(!root.path().join("escape").exists());
    }
    #[test]
    fn copy_tree_and_resolve_conflicts() {
        let root = std::env::temp_dir().join(format!("termforge-test-{}",std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let a = root.join("source");
        let b = root.join("dest");
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        std::fs::write(a.join("test file"),b"first").unwrap();
        let c = gio::Cancellable::new();
        let (tx,_rx) = mpsc::channel();
        transfer(&gio::File::for_path(&a),&gio::File::for_path(&b),&c,0,&tx,&mut |_,_,_| Choice::Stop).unwrap();
        std::fs::write(a.join("test file"),b"second").unwrap();
        assert!(transfer(&gio::File::for_path(a.join("test file")),
            &gio::File::for_path(b.join("source")),&c,0,&tx,&mut |_,_,_| Choice::Stop).is_err());
        assert_eq!(std::fs::read(b.join("source/test file")).unwrap(),b"first");
        let src = gio::File::for_path(a.join("test file"));
        let dest = gio::File::for_path(b.join("source"));
        let file = b.join("source/test file");
        transfer(&src,&dest,&c,0,&tx,&mut |_,_,_| Choice::Skip).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(),b"first");
        transfer(&src,&dest,&c,0,&tx,&mut |_,_,_| Choice::Replace).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(),b"second");
        let changed = transfer(&src,&dest,&c,0,&tx,&mut |path,_,_| {
            std::fs::write(path,b"changed outside").unwrap();
            Choice::Replace
        });
        assert!(changed.is_err());
        assert_eq!(std::fs::read(&file).unwrap(),b"changed outside");
        assert_eq!(std::fs::read_dir(b.join("source")).unwrap().count(),1);
        for _ in 0..2 {
            transfer(&src,&dest,&c,0,&tx,&mut |_,_,_| Choice::KeepBoth).unwrap();
        }
        assert_eq!(std::fs::read(&file).unwrap(),b"changed outside");
        for index in 1..=2 {
            assert_eq!(std::fs::read(b.join(format!("source/test file ({index})"))).unwrap(),b"second");
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
