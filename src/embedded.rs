// The same executable runs a separate FreeRDP client per pane. Only GTK
// touches widgets. Input and frame reads have independent socket threads.
// Nothing here looks at the clock while the desktop is quiet: the helper answers
// when something changed, and its answer wakes the main loop.
use gtk::{gdk,gio,glib,prelude::*};
use crate::{canvas::{self,Canvas,TILE},picture::{self,Picture}};
use std::{cell::{Cell,RefCell},collections::BTreeSet,io::{self,BufReader,Read,Write},
    os::{fd::AsRawFd,unix::{ffi::OsStrExt,fs::PermissionsExt,net::{UnixListener,UnixStream}}},rc::{Rc,Weak},time::{Duration,Instant}};
use std::sync::{Arc,Condvar,Mutex,mpsc};

pub fn worker_entry(){
    let mut args=std::env::args_os().skip(1);
    if args.next().as_deref()!=Some(std::ffi::OsStr::new("--native-rdp")) {return}
    let Some(path)=args.next() else {std::process::exit(2)};
    let path=std::ffi::CString::new(path.as_bytes()).unwrap();
    // FreeRDP parses mutable, NUL-terminated argv and may mask sensitive values.
    let mut storage:Vec<Vec<u8>>=std::iter::once(std::ffi::OsString::from("termforge-rdp"))
        .chain(args).map(|s|{let mut b=s.as_bytes().to_vec(); b.push(0); b}).collect();
    let mut argv:Vec<*mut libc::c_char>=storage.iter_mut().map(|b|b.as_mut_ptr().cast()).collect();
    let argc=argv.len() as i32;
    argv.push(std::ptr::null_mut());
    extern "C" {
        fn tf_rdp_worker(path:*const libc::c_char,argc:i32,argv:*mut *mut libc::c_char)->i32;
    }
    // SAFETY: storage and path outlive the synchronous C worker and argv has a sentinel.
    std::process::exit(unsafe{tf_rdp_worker(path.as_ptr(),argc,argv.as_mut_ptr())});
}

const LIMIT:usize=1024*1024;
// Text copied just before a tab change can still arrive for this time.
const LATE:Duration=Duration::from_secs(3);
// A new size counts when it has not changed for this time.
const SETTLE:Duration=Duration::from_millis(250);
// Some systems ask the user first before a window gets all keys, or refuse.
const REFUSED:Duration=Duration::from_secs(2);
#[derive(Default)]
struct Update {size:(i32,i32),tiles:Vec<(usize,gdk::Texture)>,text:Option<String>,picture:Option<Picture>,cursor:Option<Shape>,status:u8}
// The whole picture. It stays in the thread that receives the changes.
#[derive(Default)]
struct Screen {w:i32,h:i32,pixels:Vec<u8>}
impl Screen {
    // One changed part: its place, its size and its rows.
    fn part(&mut self,reader:&mut impl Read,new:&mut BTreeSet<(usize,i32,i32)>)->io::Result<()> {
        let mut place=[0;8];
        reader.read_exact(&mut place)?;
        let at=|i:usize|i32::from(u16::from_be_bytes([place[i],place[i+1]]));
        let (x,y,w,h)=(at(0),at(2),at(4),at(6));
        if w<1 || h<1 || x+w>self.w || y+h>self.h {return Err(io::ErrorKind::InvalidData.into())}
        for row in y..y+h {
            let start=((row*self.w+x)*4) as usize;
            let line=&mut self.pixels[start..start+(w*4) as usize];
            reader.read_exact(line)?;
            // The fourth byte has no meaning there. GTK takes it as transparency.
            for pixel in line.chunks_exact_mut(4) {pixel[3]=255;}
        }
        new.extend(canvas::touched(self.w,x,y,w,h));
        Ok(())
    }
    fn tile(&self,column:i32,row:i32)->gdk::Texture {
        let (x,y)=(column*TILE,row*TILE);
        let (w,h)=((self.w-x).min(TILE),(self.h-y).min(TILE));
        let mut data=Vec::with_capacity((w*h*4) as usize);
        for line in y..y+h {
            let start=((line*self.w+x)*4) as usize;
            data.extend_from_slice(&self.pixels[start..start+(w*4) as usize]);
        }
        gdk::MemoryTexture::new(w,h,gdk::MemoryFormat::B8g8r8a8Premultiplied,&glib::Bytes::from_owned(data),(w*4) as usize).upcast()
    }
}
// Pointer of the remote desktop. Without pixels it is the normal or no pointer.
struct Shape {w:i32,h:i32,x:i32,y:i32,bgra:Vec<u8>}
// What both sides had at the last exchange. Pictures are known by their hash.
#[derive(Clone,PartialEq)]
enum Shared {Text(String),Picture(u64)}

fn receive(reader:&mut impl Read,screen:&mut Screen)->io::Result<Update>{
    let mut header=[0;9];
    reader.read_exact(&mut header)?;
    let flags=header[0];
    let w=u16::from_be_bytes([header[1],header[2]]) as i32;
    let h=u16::from_be_bytes([header[3],header[4]]) as i32;
    let n=u32::from_be_bytes(header[5..].try_into().unwrap()) as usize;
    if !(200..=3840).contains(&w) || !(200..=2160).contains(&h) ||
        n>(if flags&16!=0 {picture::LIMIT} else {LIMIT}) || (flags&16==0 && n%2!=0) ||
        (flags&2!=0)!=(n>0) || (flags&16!=0 && n==0) || flags>63 {
        return Err(io::ErrorKind::InvalidData.into())
    }
    let mut result=Update{status:flags&14,size:(w,h),..Default::default()};
    if flags&1!=0 {
        let mut new=BTreeSet::new();
        if (screen.w,screen.h)!=(w,h) {
            *screen=Screen{w,h,pixels:[0,0,0,255].repeat((w*h) as usize)};
            new.extend(canvas::touched(w,0,0,w,h));
        }
        let mut count=[0;2];
        reader.read_exact(&mut count)?;
        let count=u16::from_be_bytes(count);
        if count==0 || count>256 {return Err(io::ErrorKind::InvalidData.into())}
        for _ in 0..count {screen.part(reader,&mut new)?;}
        result.tiles=new.into_iter().map(|(i,column,row)|(i,screen.tile(column,row))).collect();
    }
    if n>0 {
        let mut bytes=vec![0;n];
        reader.read_exact(&mut bytes)?;
        if flags&16!=0 {
            result.picture=picture::decode(&bytes);
            if result.picture.is_none() {result.status=4;}
        } else {
        let units:Vec<_>=bytes.chunks_exact(2).map(|p|u16::from_le_bytes([p[0],p[1]])).take_while(|v|*v!=0).collect();
        result.text=String::from_utf16(&units).ok().map(|s|s.replace("\r\n","\n"));
        if result.text.is_none(){result.status=4;}
        }
    }
    if flags&32!=0 {
        let mut head=[0;8];
        reader.read_exact(&mut head)?;
        let at=|i:usize|u16::from_be_bytes([head[i],head[i+1]]) as i32;
        let (w,h,x,y)=(at(0),at(2),at(4),at(6));
        if w>384 || h>384 || (w==0)!=(h==0) {return Err(io::ErrorKind::InvalidData.into())}
        let mut bgra=vec![0;(w*h*4) as usize];
        reader.read_exact(&mut bgra)?;
        result.cursor=Some(Shape{w,h,x,y,bgra});
    }
    Ok(result)
}

fn send_text(s:&str)->Option<Vec<u8>>{
    if s.len()>LIMIT*2 {return None}
    let body:Vec<u8>=s.replace("\r\n","\n").replace('\n',"\r\n").encode_utf16()
        .chain(std::iter::once(0)).take(LIMIT/2+1).flat_map(u16::to_le_bytes).collect();
    if body.len()>LIMIT{return None}
    let mut msg=format!("C {}\n",body.len()).into_bytes();
    msg.extend(body);
    Some(msg)
}

// What the frame thread and the window tell each other.
#[derive(Default)]
struct State {update:Option<Update>,visible:bool,done:bool}
#[derive(Default)]
struct Link {state:Mutex<State>,change:Condvar}
impl Link {
    fn tell(&self,change:impl FnOnce(&mut State)) {
        if let Ok(mut state)=self.state.lock() {change(&mut state);}
        self.change.notify_all();
    }
    // Until the window can use the next picture. False at the end.
    fn wait(&self)->bool {
        let Ok(state)=self.state.lock() else {return false};
        self.change.wait_while(state,|s|!s.done && (!s.visible || s.update.is_some())).is_ok_and(|s|!s.done)
    }
}
struct Stream {
    socket:UnixStream,
    output:mpsc::Sender<Vec<u8>>,
    link:Arc<Link>,
}
impl Stream {
    // `wake` runs in the frame thread when there is something to see.
    fn new(socket:UnixStream,wake:impl Fn()+Send+'static)->io::Result<Self>{
        let mut reader=BufReader::with_capacity(256*1024,socket.try_clone()?);
        let mut writer=socket.try_clone()?;
        let (output,rx)=mpsc::channel::<Vec<u8>>();
        let me=Self{socket,output,link:Arc::default()};
        let link=me.link.clone();
        std::thread::Builder::new().name("rdp-input".into()).spawn(move ||{
            while let Ok(bytes)=rx.recv(){
                if writer.write_all(&bytes).is_err(){break}
            }
            link.tell(|s|s.done=true);
            let _=writer.shutdown(std::net::Shutdown::Both);
        })?;
        let (out,link)=(me.output.clone(),me.link.clone());
        std::thread::Builder::new().name("rdp-frames".into()).spawn(move ||{
            let mut screen=Screen::default();
            while link.wait() {
                let start=Instant::now();
                if out.send(b"F\n".to_vec()).is_err(){break}
                let Ok(update)=receive(&mut reader,&mut screen) else {break};
                link.tell(|s|s.update=Some(update));
                wake();
                // At most 60 pictures per second.
                std::thread::sleep(Duration::from_millis(16).saturating_sub(start.elapsed()));
            }
            link.tell(|s|s.done=true);
            wake();
        })?;
        Ok(me)
    }
}
impl Drop for Stream {
    fn drop(&mut self){
        self.link.tell(|s|s.done=true);
        let _=self.socket.shutdown(std::net::Shutdown::Both);
    }
}
struct Bridge {
    _dir:tempfile::TempDir,
    listener:UnixListener,
    stream:Option<Stream>,
}
impl Bridge {
    fn poll(&mut self,id:u64,visible:bool)->io::Result<Update> {
        if self.stream.is_none(){
            match self.listener.accept(){
                Ok((s,_))=>{s.set_nonblocking(false)?;self.stream=Some(Stream::new(s,move ||wake(id))?);}
                Err(e) if e.kind()==io::ErrorKind::WouldBlock=>return Ok(Update::default()),
                Err(e)=>return Err(e),
            }
        }
        let link=&self.stream.as_ref().unwrap().link;
        let mut result=Err(io::ErrorKind::UnexpectedEof.into());
        link.tell(|s|{
            s.visible=visible;
            let update=s.update.take();
            // The last news of a session that has ended still counts.
            if !s.done || update.is_some() {result=Ok(update.unwrap_or_default());}
        });
        result
    }
}

// All desktops by number, for the threads that have news for one of them.
thread_local! {
    static ALL:RefCell<Vec<Weak<Desktop>>>=const {RefCell::new(Vec::new())};
}
fn wake(id:u64) {
    glib::idle_add_full(glib::Priority::DEFAULT,move ||{
        let found=ALL.with(|all|{
            all.borrow_mut().retain(|d|d.strong_count()>0);
            all.borrow().iter().filter_map(Weak::upgrade).find(|d|d.id==id)
        });
        if let Some(d)=found {d.look();}
        glib::ControlFlow::Break
    });
}

// The desktop that gets the shortcuts of the whole computer, such as Alt+Tab. Only
// one can have the focus, so one entry is enough for all windows. Replacing it
// returns the shortcuts of the old window first.
thread_local! {
    static KEYS:RefCell<Option<(u64,gdk::Toplevel,glib::SignalHandlerId)>> = const { RefCell::new(None) };
    static IDS:Cell<u64> = const { Cell::new(0) };
}
fn hold(id:u64,want:Option<gdk::Toplevel>) {
    KEYS.with(|keys|{
        let same=keys.borrow().as_ref().is_some_and(|(owner,top,_)|*owner==id && want.as_ref().is_none_or(|w|w==top));
        if same==want.is_some() {return}
        if let Some((_,top,watch))=keys.take() {top.disconnect(watch);top.restore_system_shortcuts();}
        let Some(top)=want else {return};
        // The answer of the user or of the system can come much later.
        let watch=top.connect_shortcuts_inhibited_notify(move |_|wake(id));
        top.inhibit_system_shortcuts(None::<&gdk::Event>);
        keys.replace(Some((id,top,watch)));
    });
}
// The right Ctrl key, pressed and released with nothing in between, as in FreeRDP.
const RIGHT_CTRL:u32=105;
fn alone(down:&Cell<bool>,code:u32,pressed:bool)->bool {
    let was=down.replace(pressed && code==RIGHT_CTRL);
    !pressed && was && code==RIGHT_CTRL
}

pub struct Desktop {
    pub area:Canvas,
    toggle:gtk::ToggleButton,
    stack:gtk::Stack,
    tools:gtk::Box,
    status:gtk::Label,
    shared:bool,
    dynamic:bool,
    generation:Cell<u64>,
    get_until:Cell<Option<Instant>>,
    // Shared clipboard. `last` is the local content at the last exchange. Only
    // different local content is offered, so that it never undoes a remote copy.
    last:RefCell<Option<Shared>>,
    // Content that came from this desktop and is still in the local clipboard.
    ours:RefCell<Option<gdk::ContentProvider>>,
    // GTK reports a change while it is being made, before `ours` is known.
    taking:Cell<bool>,
    locked:Cell<Option<(u8,Instant)>>,
    send_until:Cell<Option<Instant>>,
    started:Cell<Option<Instant>>,
    left:Cell<Option<Instant>>,
    // The last copy made on this computer.
    copied:Cell<Option<Instant>>,
    // When the desktop went out of sight, and when it came back after a while.
    seen:Cell<Option<Instant>>,
    shown:Cell<bool>,
    resumed:Cell<Option<Instant>>,
    note_until:Cell<Option<Instant>>,
    watch:RefCell<Option<(gdk::Clipboard,glib::SignalHandlerId)>>,
    pending:Cell<Option<(i32,i32,Instant)>>,
    // Keyboard. `grab` is the choice of the connection, `freed` the right Ctrl key.
    id:u64,
    grab:bool,
    freed:Cell<Option<Instant>>,
    over:Cell<bool>,
    x11:bool,
    lone:Cell<bool>,
    held:Cell<Option<Instant>>,
    keys:gtk::Label,
    alt_tab:gtk::Button,
    bridge:RefCell<Option<Bridge>>,
    // Waits for the helper to connect.
    accept:Cell<Option<glib::SourceId>>,
    // The next planned look at everything.
    due:Cell<Option<Instant>>,
}
impl Desktop {
    pub fn new(view:&gtk::Box,scroll:&gtk::ScrolledWindow,bar:&gtk::Box,p:&crate::session::Profile)->Rc<Self> {
        let stack=gtk::Stack::new();
        stack.set_vexpand(true);
        stack.add_named(scroll,Some("console"));
        let area=Canvas::new();
        area.add_css_class("tf-remote");
        stack.add_named(&area,Some("desktop"));
        view.append(&stack);
        let toggle=gtk::ToggleButton::with_label("Desktop");
        toggle.set_tooltip_text(Some("Switch between the remote desktop and the connection console"));
        toggle.set_sensitive(false);
        bar.append(&toggle);
        let tools=gtk::Box::new(gtk::Orientation::Horizontal,4);
        tools.set_visible(false);
        bar.append(&tools);
        let d=Rc::new(Self{area,toggle,stack,tools,status:gtk::Label::new(None),
            shared:p.clipboard,dynamic:p.rdp_options.dynamic,generation:Cell::new(0),
            get_until:Cell::new(None),last:RefCell::new(None),ours:RefCell::new(None),taking:Cell::new(false),locked:Cell::new(None),send_until:Cell::new(None),
            started:Cell::new(None),left:Cell::new(None),copied:Cell::new(None),seen:Cell::new(None),shown:Cell::new(false),resumed:Cell::new(None),
            note_until:Cell::new(None),watch:RefCell::new(None),pending:Cell::new(None),
            id:IDS.with(|n|{n.set(n.get()+1);n.get()}),grab:!p.rdp_options.no_grab,freed:Cell::new(None),over:Cell::new(false),x11:gdk::Display::default().is_some_and(|d|d.type_().name()=="GdkX11Display"),lone:Cell::new(false),held:Cell::new(None),
            keys:gtk::Label::new(None),alt_tab:gtk::Button::with_label("Alt+Tab"),
            bridge:RefCell::new(None),accept:Cell::new(None),due:Cell::new(None)});
        ALL.with(|all|all.borrow_mut().push(Rc::downgrade(&d)));
        let weak=Rc::downgrade(&d);
        d.toggle.connect_toggled(move |b|if let Some(d)=weak.upgrade(){
            let focus=b.has_focus() || d.stack.focus_child().is_some();
            d.tools.set_visible(b.is_active());
            d.stack.set_visible_child_name(if b.is_active() {"desktop"}else{"console"});
            if focus && d.stack.is_mapped() {
                if b.is_active(){d.area.grab_focus();}
                else if let Some(console)=d.stack.child_by_name("console"){console.child_focus(gtk::DirectionType::TabForward);}
            }
        });
        d.controls();
        d.controllers();
        // Everything that decides about pictures, keys and sizes.
        let weak=Rc::downgrade(&d);
        let soon=move ||if let Some(d)=weak.upgrade() {d.soon();};
        let (a,b,c)=(soon.clone(),soon.clone(),soon.clone());
        d.area.connect_map(move |_|a());
        d.area.connect_unmap(move |_|b());
        d.area.connect_has_focus_notify(move |_|c());
        let (a,b)=(soon.clone(),soon);
        d.stack.connect_map(move |_|a());
        d.stack.connect_unmap(move |_|b());
        d
    }
    // Look at everything after a moment. Several reasons in a row need one look.
    fn soon(self:&Rc<Self>) {self.later(Duration::from_millis(16));}
    fn later(self:&Rc<Self>,wait:Duration) {
        let at=Instant::now()+wait;
        if self.due.get().is_some_and(|t|t<=at) {return}
        self.due.set(Some(at));
        let weak=Rc::downgrade(self);
        glib::timeout_add_local_once(wait,move ||if let Some(d)=weak.upgrade() {
            // Something earlier took its place.
            if d.due.get()==Some(at) {d.due.set(None);d.look();}
        });
    }
    fn look(self:&Rc<Self>) {
        self.update();
        self.keyboard();
        // Some things end at a certain time. Nothing else needs a clock.
        let now=Instant::now();
        let hidden=self.seen.get().filter(|_|!self.shown.get() && self.bridge.borrow().is_some()).map(|t|t+LATE);
        let size=self.pending.get().filter(|_|self.shown.get()).map(|p|p.2+SETTLE);
        let held=self.held.get().map(|t|t+REFUSED);
        if let Some(t)=[self.get_until.get(),self.note_until.get(),hidden,size,held].into_iter().flatten().filter(|t|*t>now).min() {
            self.later(t-now+Duration::from_millis(5));
        }
    }
    pub fn start(self:&Rc<Self>,args:&mut Vec<String>)->io::Result<()> {
        self.stop();
        let dir=tempfile::Builder::new().prefix("tf-rdp-").tempdir()?;
        std::fs::set_permissions(dir.path(),std::fs::Permissions::from_mode(0o700))?;
        let path=dir.path().join("view");
        let listener=UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        let weak=Rc::downgrade(self);
        self.accept.set(Some(glib::unix_fd_add_local(listener.as_raw_fd(),glib::IOCondition::IN,move |_,_|{
            if let Some(d)=weak.upgrade() {d.accept.take();d.look();}
            glib::ControlFlow::Break
        })));
        self.bridge.replace(Some(Bridge{_dir:dir,listener,stream:None}));
        let (at,flag)=if args[0]=="/usr/bin/python3" {(4,"--native-view")}else{(1,"--native-rdp")};
        args.splice(at..at,[flag.to_string(),path.to_string_lossy().into_owned()]);
        Ok(())
    }
    // While it has the focus, the desktop gets every key, as in the window of
    // FreeRDP. This follows the focus, so dialogs, other tabs, other windows and
    // the end of the session all return the keys. X11 keeps the focus in a window
    // that has the keyboard, so there the pointer decides, also as in FreeRDP.
    fn keyboard(&self){
        let want=self.grab && self.freed.get().is_none() && (self.over.get() || !self.x11) && self.area.filled() && self.area.is_mapped() && self.area.has_focus();
        let top=if want {self.area.native().and_then(|n|n.surface()).and_then(|s|s.downcast::<gdk::Toplevel>().ok())} else {None};
        let now=Instant::now();
        // Some systems ask the user first, or refuse.
        let refused=self.held.get().is_some_and(|t|now-t>REFUSED) && top.as_ref().is_some_and(|t|!t.is_shortcuts_inhibited());
        if refused {self.alt_tab.set_visible(true);}
        else if top.as_ref().is_some_and(|t|t.is_shortcuts_inhibited()) {self.alt_tab.set_visible(false);}
        if top.is_none() && self.held.get().is_none() {return}
        let on=top.is_some();
        hold(self.id,top);
        if on==self.held.get().is_some() {return}
        self.held.set(on.then_some(now));
        if on {self.area.add_css_class("tf-keys");} else {self.area.remove_css_class("tf-keys");}
        self.keys.set_text(if on {"Keys: remote"} else {"Keys: local"});
    }
    pub fn stop(&self){
        self.generation.set(self.generation.get().wrapping_add(1));
        self.pending.set(None);
        for time in [&self.get_until,&self.send_until,&self.started,&self.left,&self.copied,&self.seen,&self.resumed] {time.set(None);}
        self.last.take();
        self.ours.take();
        self.area.set_cursor(None);
        self.status.set_text("");
        if let Some(source)=self.accept.take() {source.remove();}
        self.bridge.take();
        self.area.clear();
        self.shown.set(false);
        self.toggle.set_active(false);
        self.toggle.set_sensitive(false);
    }
    fn note(&self,text:&str){
        self.status.set_text(text);
        self.note_until.set(Some(Instant::now()+Duration::from_secs(5)));
        // Clears it again.
        wake(self.id);
    }
    // Offer the local text or picture to the remote side. The worker keeps it
    // until a program there pastes. Only the focused desktop gets it.
    fn share(self:&Rc<Self>,asked:bool){
        if !self.shared || self.bridge.borrow().is_none() {return}
        if asked {self.send_until.set(Some(Instant::now()+Duration::from_secs(10)));}
        let clipboard=self.area.clipboard();
        if !asked && (self.taking.get() || (clipboard.content().is_some() && clipboard.content()==*self.ours.borrow())) {return}
        let formats=clipboard.formats();
        let has=|start:&str|formats.mime_types().iter().any(|m|m.starts_with(start));
        let text=formats.contains_type(String::static_type()) || has("text/plain");
        // Office programs offer a picture of every copied text. Prefer the text.
        if !text && (has("image/") || formats.contains_type(gdk::Texture::static_type())) {
            self.share_picture(clipboard,asked);
            return
        }
        if !asked && !text {return}
        let (owner,generation)=(Rc::downgrade(self),self.generation.get());
        clipboard.read_text_async(None::<&gio::Cancellable>,move |result|{
            let Some(d)=owner.upgrade() else {return};
            if d.generation.get()!=generation || !d.area.has_focus(){return}
            let text=match result {
                Ok(Some(text)) if !text.is_empty()=>text.to_string(),
                _=>{if asked {d.note("Nothing to send");} return}
            };
            let Some(msg)=send_text(&text) else {d.note("Text too large");return};
            d.offer(Shared::Text(text),msg,asked);
        });
    }
    fn offer(&self,what:Shared,msg:Vec<u8>,asked:bool){
        if !asked && self.last.borrow().as_ref()==Some(&what) {return}
        self.last.replace(Some(what));
        self.bytes(msg);
    }
    fn share_picture(self:&Rc<Self>,clipboard:gdk::Clipboard,asked:bool){
        let (owner,generation)=(Rc::downgrade(self),self.generation.get());
        glib::spawn_future_local(async move {
            let kinds=["image/png","image/bmp","image/jpeg","image/tiff","image/webp"];
            let mut file=Vec::new();
            if let Ok((stream,_))=clipboard.read_future(&kinds,glib::Priority::DEFAULT).await {
                while let Ok(part)=stream.read_bytes_future(1<<20,glib::Priority::DEFAULT).await {
                    if part.is_empty() || file.len()>picture::LIMIT {break}
                    file.extend_from_slice(&part);
                }
            }
            // Coming back to the tab reads the same picture again. Skip the rest then.
            let mut hash=std::collections::hash_map::DefaultHasher::new();
            std::hash::Hasher::write(&mut hash,&file);
            let what=Shared::Picture(std::hash::Hasher::finish(&hash));
            let Some(d)=owner.upgrade() else {return};
            let current=|d:&Self|d.generation.get()==generation && d.area.has_focus();
            if !current(&d) || (!asked && d.last.borrow().as_ref()==Some(&what)) {return}
            if file.is_empty() || file.len()>picture::LIMIT {
                d.note(if file.is_empty() {"Cannot read the picture"} else {"Picture too large"});
                return
            }
            d.note("Sharing picture…");
            drop(d);
            let dib=gio::spawn_blocking(move ||{
                let texture=gdk::Texture::from_bytes(&glib::Bytes::from_owned(file)).ok()?;
                let mut load=gdk::TextureDownloader::new(&texture);
                load.set_format(gdk::MemoryFormat::B8g8r8a8);
                let (pixels,pitch)=load.download_bytes();
                picture::encode(texture.width() as usize,texture.height() as usize,&pixels,pitch)
            }).await;
            let Some(d)=owner.upgrade().filter(|d|current(d)) else {return};
            let Ok(Some(dib))=dib else {d.note("Cannot share this picture");return};
            let mut msg=format!("I {}\n",dib.len()).into_bytes();
            msg.extend(dib);
            d.offer(what,msg,asked);
        });
    }
    // Content copied on the remote side. Use it only for a copy that the user can
    // have made just now, so that a desktop in the background changes nothing.
    fn wanted(&self)->bool {
        let now=Instant::now();
        let asked=self.get_until.take().is_some_and(|t|now<t);
        // A copy on its way when the tab was left still counts, unless something
        // was copied here since. The newer local copy wins.
        let replaced=self.left.get().zip(self.copied.get()).is_some_and(|(left,copied)|copied>=left);
        let near=self.area.has_focus() || (!replaced && self.left.get().is_some_and(|t|now-t<Duration::from_secs(10)));
        let old=self.resumed.get().is_some_and(|t|now-t<Duration::from_millis(700));
        asked || (near && !old)
    }
    fn fill(&self,set:impl Fn(&gdk::Clipboard)){
        let clipboard=self.area.clipboard();
        self.taking.set(true);
        set(&clipboard);
        self.taking.set(false);
        self.ours.replace(clipboard.content());
    }
    fn take_text(&self,text:String){
        let what=Shared::Text(text.clone());
        if !self.wanted() || self.last.borrow().as_ref()==Some(&what) {return}
        self.fill(|c|c.set_text(&text));
        self.last.replace(Some(what));
        self.note("Text received");
    }
    fn take_picture(&self,p:Picture){
        if !self.wanted() {return}
        let texture=gdk::MemoryTexture::new(p.width,p.height,gdk::MemoryFormat::B8g8r8a8,
            &glib::Bytes::from_owned(p.bgra),p.width as usize*4);
        self.fill(|c|c.set_texture(&texture));
        self.last.take();
        self.note("Picture received");
    }
    fn point(&self,s:Shape){
        let cursor=if s.w>0 {
            let texture=gdk::MemoryTexture::new(s.w,s.h,gdk::MemoryFormat::B8g8r8a8,&glib::Bytes::from_owned(s.bgra),s.w as usize*4);
            Some(gdk::Cursor::from_texture(&texture,s.x.min(s.w-1),s.y.min(s.h-1),None))
        } else if s.x==1 {gdk::Cursor::from_name("none",None)} else {None};
        self.area.set_cursor(cursor.as_ref());
    }
    // Lock keys can change while another window has the focus.
    fn locks(&self){
        if let Some(k)=self.area.display().default_seat().and_then(|s|s.keyboard()) {
            let state=u8::from(k.is_scroll_locked())|u8::from(k.is_num_locked())<<1|u8::from(k.is_caps_locked())<<2;
            // Focus can arrive twice. Some servers press the key for each message,
            // so two in a row would undo each other.
            let now=Instant::now();
            if self.locked.get().is_some_and(|(old,t)|old==state && now-t<Duration::from_secs(1)) {return}
            self.locked.set(Some((state,now)));
            self.send(&format!("L {state}\n"));
        }
    }
    fn update(self:&Rc<Self>){
        let visible=self.stack.is_mapped() && (self.area.is_mapped() || !self.area.filled());
        let result={
            let mut link=self.bridge.borrow_mut();
            let Some(link)=link.as_mut() else{return};
            // Text copied just before a tab change can still be on its way.
            let now=Instant::now();
            let recent=self.seen.get().is_some_and(|t|now-t<LATE);
            if self.shown.replace(visible)!=visible {
                if visible && !recent {self.resumed.set(Some(now));}
                if !visible {self.seen.set(Some(now));}
            }
            let late=self.shared && !visible && self.seen.get().is_some_and(|t|now-t<LATE);
            link.poll(self.id,visible || late)
        };
        let Ok(update)=result else {self.stop();return};
        if !update.tiles.is_empty() {
            let first=!self.area.filled();
            self.area.update(update.size,update.tiles);
            if first {
                self.toggle.set_sensitive(true);
                self.toggle.set_active(true);
                self.started.set(Some(Instant::now()));
                if self.area.has_focus() {self.locks();self.share(false);}
                if self.dynamic && self.area.width()>0 && self.area.height()>0 {
                    self.pending.set(Some((self.area.width().clamp(200,3840)&!1,
                        self.area.height().clamp(200,2160),Instant::now())));
                }
            }
        }
        if let Some(shape)=update.cursor {self.point(shape);}
        if self.shared {
            let now=Instant::now();
            let waiting=|c:&Cell<Option<Instant>>|c.get().is_some_and(|t|now<t);
            let (getting,sending)=(waiting(&self.get_until),waiting(&self.send_until));
            match update.status {
                4 if getting=>{self.get_until.set(None);self.note("Nothing copied there");}
                4 if sending=>{self.send_until.set(None);self.note("The server refused it");}
                8=>{self.send_until.set(None);self.note(if matches!(*self.last.borrow(),Some(Shared::Picture(_))) {"Picture shared"} else {"Text shared"});}
                // Servers start the clipboard a moment after the desktop.
                12 if getting || sending || self.started.get().is_some_and(|t|now-t>Duration::from_secs(10))=>{
                    self.get_until.set(None);self.send_until.set(None);
                    self.note("Clipboard is off on the server");
                }
                _=>()
            }
            if let Some(text)=update.text {self.take_text(text);}
            if let Some(p)=update.picture {self.take_picture(p);}
            if self.get_until.get().is_some_and(|t|now>=t){
                self.get_until.set(None);self.note("No response");
            }
            if self.note_until.get().is_some_and(|t|now>=t){
                self.note_until.set(None);self.status.set_text("");
            }
        }
        if let Some((w,h,t))=self.pending.get(){
            if visible && t.elapsed()>=SETTLE {
                self.pending.set(None);
                self.send(&format!("D {w} {h}\n"));
            }
        }
    }
    fn controls(self:&Rc<Self>){
        self.alt_tab.set_visible(!self.grab);
        for (b,seq) in [(gtk::Button::with_label("Ctrl+Alt+Del"),"R\nK 37 1\nK 64 1\nK 119 1\nK 119 0\nK 64 0\nK 37 0\n"),
                        (self.alt_tab.clone(),"R\nK 64 1\nK 23 1\nK 23 0\nK 64 0\n")]{
            self.tools.append(&b);
            let weak=Rc::downgrade(self);
            b.connect_clicked(move |_|if let Some(d)=weak.upgrade(){d.area.grab_focus();d.send(seq);});
        }
        if self.grab {
            self.keys.set_text("Keys: local");
            self.keys.add_css_class("dim-label");
            self.keys.set_ellipsize(gtk::pango::EllipsizeMode::End);
            self.keys.set_tooltip_text(Some("Remote: Alt+Tab, the Super key and other shortcuts go to the remote desktop. Press the right Ctrl key alone to use them on this computer, and click the desktop to give them back."));
            self.tools.append(&self.keys);
        }
        if self.dynamic {
            let weak=Rc::downgrade(self);
            self.area.on_resize(move |w,h|if let Some(d)=weak.upgrade(){
                if w>0 && h>0 {d.pending.set(Some((w.clamp(200,3840)&!1,h.clamp(200,2160),Instant::now())));d.soon();}
            });
        }
        if !self.shared{return}
        let send=gtk::Button::with_label("Send");
        let get=gtk::Button::with_label("Get");
        send.set_tooltip_text(Some("Copies are shared automatically. Use this to offer the local text or picture again"));
        get.set_tooltip_text(Some("Copies made there arrive automatically. Use this to fetch the last one again"));
        self.tools.append(&send); self.tools.append(&get); self.tools.append(&self.status);
        let weak=Rc::downgrade(self);
        send.connect_clicked(move |_|if let Some(d)=weak.upgrade(){d.area.grab_focus();d.share(true);});
        // Copies made while the desktop has the focus, and before it gets it.
        let weak=Rc::downgrade(self);
        let clipboard=self.area.clipboard();
        let id=clipboard.connect_changed(move |c|if let Some(d)=weak.upgrade(){
            if !d.taking.get() && !(c.content().is_some() && c.content()==*d.ours.borrow()) {d.copied.set(Some(Instant::now()));}
            if d.area.has_focus() {d.share(false);}
        });
        self.watch.replace(Some((clipboard,id)));
        let weak=Rc::downgrade(self);
        get.connect_clicked(move |_|if let Some(d)=weak.upgrade(){
            d.area.grab_focus();
            d.get_until.set(Some(Instant::now()+Duration::from_secs(5)));
            d.note("Receiving…");
            d.send("G\n");
        });
    }
    fn send(&self,msg:&str){self.bytes(msg.as_bytes().to_vec());}
    fn bytes(&self,msg:Vec<u8>){
        if let Some(link)=self.bridge.borrow().as_ref().and_then(|b|b.stream.as_ref()){
            let _=link.output.send(msg);
        }
    }
    fn motion(&self,x:f64,y:f64){
        let ((left,top,k),(w,h))=(self.area.place(),self.area.size());
        if w==0 {return}
        let x=(((x-left)/k) as i32).clamp(0,w-1);
        let y=(((y-top)/k) as i32).clamp(0,h-1);
        self.send(&format!("M {x} {y}\n"));
    }
    fn controllers(self:&Rc<Self>){
        let motion=gtk::EventControllerMotion::new();
        let weak=Rc::downgrade(self);
        motion.connect_motion(move |_,x,y|if let Some(d)=weak.upgrade(){d.motion(x,y)});
        let weak=Rc::downgrade(self);
        motion.connect_enter(move |_,_,_|if let Some(d)=weak.upgrade(){d.over.set(true);d.soon();});
        let weak=Rc::downgrade(self);
        motion.connect_leave(move |_|if let Some(d)=weak.upgrade(){d.over.set(false);d.soon();});
        self.area.add_controller(motion);
        let click=gtk::GestureClick::new();
        click.set_button(0);
        let weak=Rc::downgrade(self);
        click.connect_pressed(move |g,_,x,y|if let Some(d)=weak.upgrade(){
            d.freed.set(None);d.lone.set(false);d.soon();
            d.area.grab_focus();d.motion(x,y);d.send(&format!("B {} 1\n",g.current_button()));
        });
        let weak=Rc::downgrade(self);
        click.connect_released(move |g,_,x,y|if let Some(d)=weak.upgrade(){
            d.motion(x,y);d.send(&format!("B {} 0\n",g.current_button()));
        });
        self.area.add_controller(click);
        let wheel=gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES|gtk::EventControllerScrollFlags::DISCRETE);
        let weak=Rc::downgrade(self);
        wheel.connect_scroll(move |_,x,y|{
            let b=if y<0. {4}else if y>0. {5}else if x<0. {6}else{7};
            if let Some(d)=weak.upgrade(){d.lone.set(false);d.send(&format!("B {b} 1\nB {b} 0\n"));}
            glib::Propagation::Stop
        });
        self.area.add_controller(wheel);
        let keys=gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak=Rc::downgrade(self);
        keys.connect_key_pressed(move |_,_,code,_|{
            if let Some(d)=weak.upgrade(){alone(&d.lone,code,true);d.send(&format!("K {code} 1\n"));}
            glib::Propagation::Stop
        });
        let weak=Rc::downgrade(self);
        keys.connect_key_released(move |_,_,code,_|if let Some(d)=weak.upgrade(){
            d.send(&format!("K {code} 0\n"));
            if alone(&d.lone,code,false) {d.freed.set(Some(Instant::now()));d.soon();}
        });
        self.area.add_controller(keys);
        let focus=gtk::EventControllerFocus::new();
        let weak=Rc::downgrade(self);
        focus.connect_leave(move |_|if let Some(d)=weak.upgrade(){
            d.get_until.set(None);d.left.set(Some(Instant::now()));d.send("R\n");
            // On X11, returning the keys moves the focus for a moment.
            if d.freed.get().is_some_and(|t|t.elapsed()>Duration::from_millis(500)) {d.freed.set(None);}
            d.lone.set(false);
            d.soon();
        });
        let weak=Rc::downgrade(self);
        focus.connect_enter(move |_|if let Some(d)=weak.upgrade(){
            // Focus is not complete until this signal has ended.
            glib::idle_add_local_once(move ||if d.area.has_focus() {d.locks();d.share(false);});
        });
        self.area.add_controller(focus);
    }
}

impl Drop for Desktop {
    fn drop(&mut self){
        if let Some(source)=self.accept.take() {source.remove();}
        hold(self.id,None);
        if let Some((clipboard,id))=self.watch.take() {clipboard.disconnect(id);}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn right_ctrl_alone() {
        let down=Cell::new(false);
        let run=|keys:&[(u32,bool)]|{down.set(false);keys.iter().map(|&(code,on)|alone(&down,code,on)).last().unwrap()};
        assert!(run(&[(105,true),(105,false)]));
        assert!(run(&[(105,true),(105,true),(105,false)]));
        assert!(!run(&[(105,true),(54,true),(54,false),(105,false)]));
        assert!(!run(&[(54,true),(105,true),(54,false),(105,false)]));
        assert!(!run(&[(37,true),(37,false)]) && !run(&[(105,false)]));
    }
    // One part of the picture as the helper sends it.
    fn part(x:u16,y:u16,w:u16,h:u16,value:u8)->Vec<u8> {
        let mut out:Vec<u8>=[x,y,w,h].iter().flat_map(|v|v.to_be_bytes()).collect();
        out.resize(8+usize::from(w)*usize::from(h)*4,value);
        out
    }
    fn picture_of(w:u16,h:u16,parts:&[Vec<u8>])->Vec<u8> {
        let mut out=vec![1];
        for v in [w,h,0,0,parts.len() as u16] {out.extend(v.to_be_bytes());}
        out.extend(parts.concat());
        out
    }
    #[test]
    fn native_frames_and_text(){
        let mut screen=Screen::default();
        let got=receive(&mut &picture_of(600,300,&[part(0,0,600,300,7)])[..],&mut screen).unwrap();
        assert_eq!((got.size,got.tiles.len(),screen.pixels[..4].to_vec()),((600,300),6,vec![7,7,7,255]));
        assert_eq!((got.tiles[5].0,got.tiles[5].1.width(),got.tiles[5].1.height()),(5,600-512,300-256));
        // A small change replaces only the tiles that it touches.
        let got=receive(&mut &picture_of(600,300,&[part(250,10,10,2,9),part(599,299,1,1,3)])[..],&mut screen).unwrap();
        assert_eq!(got.tiles.iter().map(|t|t.0).collect::<Vec<_>>(),[0,1,5]);
        let at=|x:usize,y:usize|screen.pixels[(y*600+x)*4];
        assert_eq!((at(249,10),at(250,10),at(259,11),at(260,11),at(255,12),at(599,299)),(7,9,9,7,7,3));
        for bad in [part(599,0,2,1,1),part(0,299,1,2,1),part(0,0,0,1,1)] {
            assert!(receive(&mut &picture_of(600,300,&[bad])[..],&mut screen).is_err());
        }
        assert!(receive(&mut &picture_of(600,300,&[])[..],&mut screen).is_err());
        // Another size starts again.
        let got=receive(&mut &picture_of(200,200,&[part(0,0,1,1,1)])[..],&mut screen).unwrap();
        assert_eq!((got.tiles.len(),screen.pixels.len(),screen.pixels[4..8].to_vec()),(1,160000,vec![0,0,0,255]));
        let mut read=|bytes:&[u8]|receive(&mut &bytes[..],&mut screen);
        assert!(read(&picture_of(200,200,&[part(0,0,200,200,1)])[..100]).is_err());
        assert!(read(&[1,255,255,255,255,0,0,0,0]).is_err());
        let mut shape=vec![32,0,200,0,200,0,0,0,0, 0,1,0,1,0,0,0,0, 1,2,3,4];
        let got=read(&shape).unwrap().cursor.unwrap();
        assert_eq!((got.w,got.h,got.bgra),(1,1,vec![1,2,3,4]));
        shape[9]=9;
        assert!(read(&shape).is_err());
        assert!(read(&[18,0,200,0,200,255,0,0,0]).is_err());
        assert!(read(&[2,0,200,0,200,0,0,0,3]).is_err());
        let text="Árvíz\n📋";
        let wire=send_text(text).unwrap();
        let body=wire.splitn(2,|&b|b==b'\n').nth(1).unwrap();
        let mut header=vec![2,0,200,0,200];
        header.extend((body.len() as u32).to_be_bytes());
        header.extend_from_slice(body);
        assert_eq!(read(&header).unwrap().text.as_deref(),Some(text));
        assert!(send_text(&"x".repeat(LIMIT)).is_none());
    }
    #[test]
    fn input_during_partial_frame(){
        let (a,mut b)=UnixStream::pair().unwrap();
        let (tell,woken)=mpsc::channel();
        let stream=Stream::new(a,move ||{let _=tell.send(());}).unwrap();
        b.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
        let mut tag=[0;2];
        // Nobody asks for a picture while the desktop is out of sight.
        assert!(b.read_exact(&mut tag).is_err());
        b.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        stream.link.tell(|s|s.visible=true);
        b.read_exact(&mut tag).unwrap();
        assert_eq!(&tag,b"F\n");
        let data=picture_of(200,200,&[part(0,0,200,200,9)]);
        b.write_all(&data[..1024]).unwrap();
        stream.output.send(b"R\n".to_vec()).unwrap();
        b.read_exact(&mut tag).unwrap();
        assert_eq!(&tag,b"R\n");
        b.write_all(&data[1024..]).unwrap();
        woken.recv_timeout(Duration::from_secs(3)).unwrap();
        // The next request waits until the window has taken this picture.
        b.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
        assert!(b.read_exact(&mut tag).is_err());
        let mut got=None;
        stream.link.tell(|s|got=s.update.take());
        assert_eq!(got.unwrap().tiles.len(),1);
        b.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        b.read_exact(&mut tag).unwrap();
        assert_eq!(&tag,b"F\n");
        // The end wakes the window too.
        drop(b);
        woken.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(!stream.link.wait());
    }
}
