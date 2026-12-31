mod copy;
mod icons;
mod list;
mod manage;
mod purge;
mod queue;
use queue::Job;
// Each tab owns its actions. Worker threads never access GTK widgets.
use gtk::{gdk, gio, glib, prelude::*, Orientation::{Horizontal, Vertical}};
use std::{cell::{Cell, RefCell}, ffi::OsString, future::Future, rc::Rc, path::{Path,PathBuf}, pin::Pin,
    sync::{mpsc,Arc,Mutex}, task::{Context,Poll,Waker}, time::Duration};
use crate::{conflict::{self,Choice,Question}, mount::Mount, padded, session::Remote};

type Outcome<T> = Result<T, String>;

fn safe_name(path: &Path) -> bool {
    path.file_name() == Some(path.as_os_str()) && !path.as_os_str().is_empty()
}

// The result of a thread. It wakes the main loop, so nothing has to look for it.
struct Later<T>(Arc<Mutex<(Option<T>,Option<Waker>)>>);
impl<T> Future for Later<T> {
    type Output=T;
    fn poll(self:Pin<&mut Self>,cx:&mut Context<'_>)->Poll<T> {
        let mut now=self.0.lock().unwrap_or_else(|e|e.into_inner());
        if let Some(value)=now.0.take() {return Poll::Ready(value);}
        now.1=Some(cx.waker().clone());
        Poll::Pending
    }
}
// Do some work in a thread, then call `finish` in the main loop.
pub(crate) fn worker<T: Send+'static>(work: impl FnOnce()->Outcome<T> + Send+'static,
                           finish: impl FnOnce(Outcome<T>)+'static) {
    let place=Arc::new(Mutex::new((None,None::<Waker>)));
    let later=Later(place.clone());
    std::thread::spawn(move || {
        let result=std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
            .unwrap_or_else(|_|Err("Background task stopped".into()));
        let waker={
            let mut now=place.lock().unwrap_or_else(|e|e.into_inner());
            now.0=Some(result);
            now.1.take()
        };
        if let Some(w)=waker {w.wake();}
    });
    glib::spawn_future_local(async move {finish(later.await);});
}

struct Pane {
    list: Rc<list::List>,
    path: gtk::Label,
    address: gtk::Entry,
    dir: RefCell<gio::File>,
    title: RefCell<String>,
    generation: Cell<u64>,
    ready: Cell<bool>,
}

// The order and the columns that the user chose last, for new tabs.
const VIEW:[(&str,i32);2]=[("sftp_order",0),("sftp_columns",list::ALL)];
fn saved(key:&str,default:i32)->i32 {
    let value=Cell::new(default);
    crate::zoom::with_owner(|ui|if let Ok(n)=ui.db.query_row("SELECT value FROM preferences WHERE key=?1",[key],|r|r.get(0)) {value.set(n);});
    value.get()
}
fn keep(order:i32,columns:i32) {
    crate::zoom::with_owner(|ui|for ((key,_),value) in VIEW.iter().zip([order,columns]) {
        let _=ui.db.execute("INSERT OR REPLACE INTO preferences(key,value) VALUES(?1,?2)",rusqlite::params![key,value]);
    });
}

impl Pane {
    fn new(dir:gio::File) -> Self {
        let [order,columns]=VIEW.map(|(key,default)|saved(key,default));
        let list = list::List::new(list::Order::from(order),columns & list::ALL,keep);
        let path = gtk::Label::new(Some("Connecting…"));
        path.set_xalign(0.0);
        path.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        Self { list,path,address:gtk::Entry::new(),dir:RefCell::new(dir),title:RefCell::default(),
            generation:Cell::new(0),ready:Cell::new(false) }
    }
    fn typing(&self)->bool {self.address.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN)}
    fn selection(&self) -> Vec<gio::File> {
        let dir=self.dir.borrow();
        self.list.selection().iter().map(|name|dir.child(name)).collect()
    }
}

// A folder that was read, or a place that this view does not show.
enum Opened {Here(PathBuf,Vec<list::Entry>),Elsewhere(String)}

fn read_local(dir:&Path,cancel:&gio::Cancellable)->Outcome<Opened> {
    // Links are fine here. Show where they lead.
    let real=std::fs::canonicalize(dir).map_err(|e|e.to_string())?;
    Ok(Opened::Here(real.clone(),list::local(&real,cancel)?))
}
fn read_remote(m:&Mount,dir:&Path,cancel:&gio::Cancellable)->Outcome<Opened> {
    use crate::sftp::Fault::{Refused,Stopped};
    let (base,rest)=m.remote(dir).ok_or("Outside the current mount")?;
    let direct=||->Result<Option<Opened>,crate::sftp::Fault> {
        let Some(c)=m.channel() else {return Ok(None)};
        let entries=|items:Vec<_>|items.into_iter().map(list::Entry::from).collect();
        if let Some(items)=c.list(base,&rest,cancel)? {return Ok(Some(Opened::Here(dir.to_owned(),entries(items))));}
        // A part of the path is a link. The server knows where it leads.
        let real=c.real(&base.join(&rest),cancel)?;
        let home=if m.home() {c.real(base,cancel)?} else {PathBuf::from("/")};
        let Ok(part)=real.strip_prefix(&home) else {return Ok(Some(Opened::Elsewhere(real.to_string_lossy().into_owned())))};
        if part.components().any(|c|!matches!(c,std::path::Component::Normal(_))) {return Ok(None);}
        Ok(c.list(base,part,cancel)?.map(|items|Opened::Here(m.path.join(part),entries(items))))
    };
    match direct() {
        Ok(Some(opened))=>return Ok(opened),
        Err(e @ (Stopped|Refused(2|3)))=>return Err(e.to_string()),
        _=>(),
    }
    // Without the direct channel, the same through the mounted folder.
    m.ready()?;
    let real=match manage::follow(&m.path,dir,!m.home())? {
        manage::Place::Here(path)=>path,
        manage::Place::Elsewhere(text)=>return Ok(Opened::Elsewhere(text)),
    };
    let entries=list::read(&real,cancel)?;
    // Without the mounted server, this was only an empty folder of this computer.
    if !m.live() {return Err(m.reason());}
    Ok(Opened::Here(real,entries))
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
    // The message for the first folder after a login.
    greeting: RefCell<Option<String>>,
    active: Cell<usize>,
    status: gtk::Label,
    stop: gtk::Button,
    cancel: RefCell<Option<gio::Cancellable>>,
    life: gio::Cancellable,
    hidden: Cell<bool>,
    // Incomplete files from uploads that lost their connection, below / or below home.
    left: RefCell<Vec<(bool,PathBuf)>>,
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
        // A copy still removes its incomplete file. Anything else, such as a login that
        // waits for a password, ends now.
        if let Some(c) = self.cancel.borrow().as_ref() {c.cancel();}
        else if let Some(m) = self.mount.borrow().as_ref() {m.close();}
    }
}

impl Browser {
    // The tab can move between windows.
    fn window(&self)->Option<gtk::ApplicationWindow> {crate::detach::window_of(&self.status)}
    fn moving(&self)->bool {self.cancel.borrow().is_some()}
    // The line has room for the first line of a text.
    fn message(&self,text:&str) {
        self.status.set_text(text.lines().next().unwrap_or_default());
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
        p.list.view.set_sensitive(false);
        p.path.set_text("Connecting via OpenSSH…");
        self.message("Starting SSHFS · check for a login prompt");
        if let Some(old) = self.mount.take() {old.close();}
        let remote = self.remote.clone();
        let cancel = self.life.clone();
        let weak = Rc::downgrade(self);
        worker(move || Mount::connect(&remote,root,&cancel),move |result| {
            let Some(b)=weak.upgrade() else {return};
            b.connecting.set(false);
            b.panes[1].list.view.set_sensitive(true);
            match result {
                Ok(m) => {
                    let typed = b.wanted.take();
                    let next = typed.as_deref().map(|text|manage::navigate(&m.path,&m.path,text,!b.from_root.get()));
                    let m=Arc::new(m);
                    b.tidy(m.clone());
                    b.mount.replace(Some(m.clone()));
                    // Another folder can have entries with the same names. Nothing stays selected.
                    b.panes[1].list.clear();
                    b.panes[1].dir.replace(gio::File::for_path(&m.path));
                    let (path,text) = match next {
                        Some(Ok(path)) => (path,"SFTP connected".to_owned()),
                        Some(Err(e)) => (m.path.clone(),e),
                        None => (m.path.clone(),(if b.from_root.get() {ROOT_HINT} else {"SFTP connected · remote home"}).to_owned()),
                    };
                    // SSH may still ask for a password. The first folder shows that all is well.
                    b.greeting.replace(Some(text));
                    b.load(1,gio::File::for_path(path));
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
    // Connected again. Remove what the lost connection left on the server.
    fn tidy(&self,m:Arc<Mount>) {
        let all=self.left.take();
        let (mine,other):(Vec<_>,Vec<_>)=all.into_iter().partition(|(home,_)|*home==m.home());
        self.left.replace(other);
        if mine.is_empty() {return;}
        std::thread::spawn(move ||for (_,path) in mine {
            let path=m.path.join(path);
            let ours=path.file_name().is_some_and(|n|n.to_string_lossy().starts_with(".termforge-"));
            if ours && path.parent().is_some_and(|dir|manage::check_dir(&m.path,dir).is_ok()) {let _=std::fs::remove_file(path);}
        });
    }
    fn refresh(self:&Rc<Self>, i:usize) {
        if i==1 && !self.mount.borrow().as_ref().is_some_and(|m|m.live()) {
            self.reconnect(); return;
        }
        let dir = self.panes[i].dir.borrow().clone();
        self.load(i,dir);
    }
    fn load(self:&Rc<Self>, i:usize, dir:gio::File) {self.show(i,dir,None);}
    // The parent folder, with the last one selected.
    fn up(self:&Rc<Self>, i:usize) {
        let dir=self.panes[i].dir.borrow().clone();
        if let Some(parent)=dir.parent() {self.show(i,parent,dir.basename().map(PathBuf::into_os_string));}
    }
    fn show(self:&Rc<Self>, i:usize, dir:gio::File, at:Option<OsString>) {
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
        // The old folder stays on screen. Say something only if it takes a moment.
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(250),move ||if let Some(b)=weak.upgrade() {
            let p=&b.panes[i];
            let login=i==1 && b.greeting.borrow().is_some();
            if p.generation.get()==serial && !p.ready.get() && !login {p.path.set_text("Loading…");}
        });
        let weak = Rc::downgrade(self);
        let cancel = self.life.clone();
        let target = dir.clone();
        worker(move || {
            let path=target.path().ok_or("Missing folder")?;
            match guard {Some(m)=>read_remote(&m,&path,&cancel),None=>read_local(&path,&cancel)}
        },move |result| {
            let Some(b) = weak.upgrade() else {return};
            let p = &b.panes[i];
            if serial != p.generation.get() {return;}
            let old=p.dir.borrow().clone();
            let (dir,mut entries) = match result {
                Ok(Opened::Here(path,entries)) => (gio::File::for_path(path),entries),
                other => {
                    let first=i==1 && b.greeting.take().is_some();
                    let online=i==0 || b.mount.borrow().as_ref().is_some_and(|m|m.live());
                    // Stay in the old folder, unless that is the one that failed.
                    let failed=old.equal(&dir);
                    p.path.set_text(&if first && !online {"Login failed · Refresh to retry".into()}
                        else if failed {"Cannot open · Refresh to try again".into()} else {p.title.borrow().clone()});
                    p.ready.set(!failed && !first);
                    match other {
                        Ok(Opened::Elsewhere(text)) => b.visit(&text),
                        Err(e) if first && !online => b.message(&format!("Login failed · {e}")),
                        Err(e) => {
                            b.message(&e);
                            // The typed folder does not open. Show the top of the new connection.
                            if first && !failed {b.refresh(1);}
                        }
                        _ => (),
                    }
                    return;
                }
            };
            if !b.hidden.get() { entries.retain(|e| !e.name.as_encoded_bytes().starts_with(b".")); }
            let display = if i==1 {
                let Some(m)=b.mount.borrow().clone() else {return};
                let path=dir.path().unwrap_or_default();
                let rel=path.strip_prefix(&m.path).unwrap_or(Path::new(""));
                format!("{}:{}{}",b.remote.target,if b.from_root.get() {"/"} else {"~/"},rel.display())
            } else {dir.parse_name().to_string()};
            if let Some(text)=if i==1 {b.greeting.take()} else {None} {b.message(&text);}
            else if i==1 && b.status.text()==ROOT_HINT && b.mount.borrow().as_ref().is_some_and(|m|dir.path().as_ref()!=Some(&m.path)) {
                b.message("SFTP connected");
            }
            let address = if i==1 {&display[b.remote.target.len()+1..]} else {display.as_str()};
            // Leave a path alone that the user is changing now.
            if !dir.equal(&old) || !p.typing() {p.address.set_text(address);}
            p.address.set_tooltip_text(Some("Edit the path and press Enter to open it"));
            p.path.set_text(display.as_str());
            p.path.set_tooltip_text(Some(display.as_str()));
            p.title.replace(display);
            let fresh=!dir.equal(&old);
            p.dir.replace(dir);
            p.list.show(entries,fresh,at.as_deref());
            p.ready.set(true);
        });
    }
    fn copy(&self,i:usize) {
        let p = &self.panes[i];
        if !p.ready.get() {return;}
        let files = p.selection();
        if files.is_empty() {self.message("Select files or folders first");return;}
        p.list.view.clipboard().set(&gdk::FileList::from_array(&files));
        self.message(&format!("Copied {} item(s) · choose Paste in the destination pane",files.len()));
    }
    fn paste(self:&Rc<Self>, i:usize) {
        let weak = Rc::downgrade(self);
        let serial = self.panes[i].generation.get();
        self.panes[i].list.view.clipboard().read_value_async(gdk::FileList::static_type(),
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
        let progress=Arc::new(copy::Progress::default());
        let (questions,pending) = mpsc::channel::<Question>();

        let (current,state) = (cancel.clone(),progress.clone());
        let top=dest.path().unwrap_or_default();
        // The folder of the file in question, which can be below the chosen one.
        let place=move |file:&Path|match file.parent().and_then(|p|p.strip_prefix(&top).ok()) {
            Some(rest) if !rest.as_os_str().is_empty()=>format!("{}/{}",target.trim_end_matches('/'),rest.display()),
            _=>target.clone(),
        };
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(100),move || {
            let Some(b) = weak.upgrade() else {return glib::ControlFlow::Break};
            if b.cancel.borrow().as_ref()!=Some(&current) {return glib::ControlFlow::Break;}
            if let Ok(q) = pending.try_recv() {
                if let Some(win) = b.window() {
                    let place=place(&q.path);
                    conflict::prompt(&win,q,&place);
                }
            }
            if let Some(text) = state.text() {b.message(&text);}
            glib::ControlFlow::Continue
        });
        let weak = Rc::downgrade(self);
        worker(move || {
            let mut batch = conflict::Batch::default();
            let mut choose = |path,incoming,existing| {
                batch.decide(|| conflict::ask(&questions,path,incoming,existing,&cancel))
            };
            let mut stats=copy::Report::default();
            let result=(||->Outcome<()> {
                if !m.live() {return Err("Lost SSHFS mount".into());}
                let to=dest.path().ok_or("Missing folder")?;
                let files:Vec<_>=files.iter().map(|f|f.path().ok_or("Missing source folder")).collect::<Result<_,_>>()?;
                // No part of the path on the server may be a link.
                let mut parents=std::collections::BTreeSet::new();
                if i==1 {parents.insert(to.as_path());} else {parents.extend(files.iter().filter_map(|f|f.parent()));}
                for dir in parents {manage::check_dir(&m.path,dir)?;}
                let (report,stop)=copy::run(files,&to,Some(&m),&cancel,&progress,&mut choose);
                stats=report;
                if let Some(reason)=stop {return Err(reason);}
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
                        let home=!b.from_root.get();
                        b.left.borrow_mut().extend(stats.left.iter().map(|p|(home,p.clone())));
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
    button(&bar,"Up",b,move |b| b.up(i));
    button(&bar,"Refresh",b,move |b| b.refresh(i));
    button(&bar,"Copy",b,move |b| b.copy(i));
    button(&bar,"Paste",b,move |b| b.paste(i));
    outer.append(&bar);
    manage::setup(b,i,&outer);
    outer.append(&p.list.scroll);
    let weak = Rc::downgrade(b);
    p.list.view.connect_activate(move |_,position| {
        let Some(b)=weak.upgrade() else {return};
        let p=&b.panes[i];
        let Some(e)=p.list.get(position) else {return};
        // Without the direct channel nobody knows yet where a link leads.
        if e.folder || e.leads || (e.link && e.target.is_empty()) {
            let dir=p.dir.borrow().child(&e.name);
            b.load(i,dir);
        } else if e.link {b.message(&format!("Link to {} · copying skips links",e.target));}
        else {b.message("Use Copy and Paste or the transfer buttons");}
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
pub fn confirm_host(parent:&gtk::ApplicationWindow,tabs:&gtk::Notebook,remote:&Remote,name:&str) {
    let win=gtk::Window::builder().title("Open SFTP").transient_for(parent)
        .modal(true).destroy_with_parent(true).default_width(470).build();
    crate::icons::window(&win);
    let body=padded(Vertical,10,16);
    win.set_child(Some(&body));
    let title=remote.title();
    let host=gtk::Label::new(Some(&if name==title {title} else {format!("{name}\n{title}")}));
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
    let (weak,tabs,remote,name)=(win.downgrade(),tabs.downgrade(),remote.clone(),name.to_owned());
    connect.connect_clicked(move |_|{
        if let (Some(w),Some(tabs))=(weak.upgrade(),tabs.upgrade()) {
            w.close();
            open(&tabs,&name,&remote);
        }
    });
    win.set_default_widget(Some(&connect));
    win.present();
    connect.grab_focus();
}

// The tab on screen has no server. Then the connection selected in the list is
// probably meant. The question says which one it is.
pub fn ask_selected(parent:&gtk::ApplicationWindow,tabs:&gtk::Notebook)->bool {
    if crate::detach::detached(tabs) {return false;}
    let found=RefCell::new(None);
    crate::zoom::with_owner(|ui|{found.replace(ui.selected());});
    let Some(item)=found.take() else {return false};
    let Some(remote)=item.remote.filter(|r|!r.custom() && r.rdp.is_none()) else {return false};
    confirm_host(parent,tabs,&remote,&item.name);
    true
}

pub fn open(tabs:&gtk::Notebook, name:&str, remote:&Remote) {
    let server = gio::File::for_path("/");
    let local = gio::File::for_path(glib::home_dir());
    let b = Rc::new(Browser {
        busy:Cell::new(false), paused:Cell::new(false), jobs:RefCell::default(),
        running:RefCell::default(), queue_view:gtk::Expander::new(None),
        queue_label:gtk::Label::new(None),
        remote:remote.clone(), mount:RefCell::new(None), connecting:Cell::new(false), from_root:Cell::new(false),wanted:RefCell::default(),greeting:RefCell::default(),
        panes:[Pane::new(local),Pane::new(server.clone())],
        active:Cell::new(0),status:gtk::Label::new(Some("Connecting to SFTP…")),
        stop:icons::button("Cancel transfer"),cancel:RefCell::new(None),
        life:gio::Cancellable::new(),hidden:Cell::new(false),left:RefCell::default(),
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
    // Both sides have the same columns, so give them the same width at the start. The
    // buttons on the right need more room in a small window.
    split.add_tick_callback(|split,_| {
        if split.width()<=0 {return glib::ControlFlow::Continue;}
        let least=split.end_child().map_or(0,|c|c.measure(Horizontal,-1).0);
        split.set_position((split.width()/2).min(split.width()-least-12));
        glib::ControlFlow::Break
    });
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
            confirm_host(&win,&tabs,&host,&host.title());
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
                if b.panes.iter().any(Pane::typing) {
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
    fn results_of_threads() {
        let context=glib::MainContext::default();
        let got=Rc::new(RefCell::new(Vec::new()));
        context.with_thread_default(||{
            for n in 0..3 {
                let got=got.clone();
                worker(move ||match n {0=>Ok(7),1=>Err("no".into()),_=>panic!("test")},move |r:Outcome<i32>|got.borrow_mut().push(r));
            }
            while got.borrow().len()<3 {context.iteration(true);}
        }).unwrap();
        let mut all=got.borrow().clone();
        all.sort();
        assert_eq!(all,[Ok(7),Err("Background task stopped".into()),Err("no".into())]);
    }
}
