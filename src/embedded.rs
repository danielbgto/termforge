// The same executable runs a separate FreeRDP client per pane. Only GTK
// touches widgets. Input and frame reads have independent socket threads.
use gtk::{cairo,gdk,gio,glib,prelude::*};
use crate::picture::{self,Picture};
use std::{cell::{Cell,RefCell},io::{self,Read,Write},os::unix::{ffi::OsStrExt,fs::PermissionsExt,net::{UnixListener,UnixStream}},rc::Rc,time::{Duration,Instant}};
use std::sync::{Arc,Mutex,mpsc,atomic::{AtomicBool,Ordering}};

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
struct Frame {w:i32,h:i32,pixels:Vec<u8>}
#[derive(Default)]
struct Update {frame:Option<Frame>,text:Option<String>,picture:Option<Picture>,cursor:Option<Shape>,status:u8}
// Pointer of the remote desktop. Without pixels it is the normal or no pointer.
struct Shape {w:i32,h:i32,x:i32,y:i32,bgra:Vec<u8>}
// What both sides had at the last exchange. Pictures are known by their hash.
#[derive(Clone,PartialEq)]
enum Shared {Text(String),Picture(u64)}

fn receive(reader:&mut impl Read)->io::Result<Update>{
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
    let mut result=Update{status:flags&14,..Default::default()};
    if flags&1!=0 {
        let mut pixels=vec![0;(w*h*4) as usize];
        reader.read_exact(&mut pixels)?;
        result.frame=Some(Frame{w,h,pixels});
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

struct Stream {
    socket:UnixStream,
    output:mpsc::Sender<Vec<u8>>,
    latest:Arc<Mutex<Update>>,
    visible:Arc<AtomicBool>,
    done:Arc<AtomicBool>,
}
impl Stream {
    fn new(socket:UnixStream)->io::Result<Self>{
        let mut reader=socket.try_clone()?;
        let mut writer=socket.try_clone()?;
        let (output,rx)=mpsc::channel::<Vec<u8>>();
        let link=Self{socket,output,latest:Arc::default(),visible:Arc::new(AtomicBool::new(false)),done:Arc::new(AtomicBool::new(false))};
        let done=link.done.clone();
        std::thread::Builder::new().name("rdp-input".into()).spawn(move ||{
            while let Ok(bytes)=rx.recv(){
                if writer.write_all(&bytes).is_err(){break}
            }
            done.store(true,Ordering::Release);
            let _=writer.shutdown(std::net::Shutdown::Both);
        })?;
        let (out,visible,done,latest)=(link.output.clone(),link.visible.clone(),link.done.clone(),link.latest.clone());
        std::thread::Builder::new().name("rdp-frames".into()).spawn(move ||{
            while !done.load(Ordering::Acquire) {
                if !visible.load(Ordering::Relaxed){
                    std::thread::sleep(Duration::from_millis(40));
                    continue
                }
                let start=Instant::now();
                if out.send(b"F\n".to_vec()).is_err(){break}
                let Ok(update)=receive(&mut reader) else {break};
                {
                    let mut pending=latest.lock().unwrap();
                    if update.frame.is_some(){pending.frame=update.frame;}
                    if update.cursor.is_some(){pending.cursor=update.cursor;}
                    if update.status!=0 {
                        pending.status=update.status;pending.text=update.text;pending.picture=update.picture;
                    }
                }
                std::thread::sleep(Duration::from_millis(16).saturating_sub(start.elapsed()));
            }
            done.store(true,Ordering::Release);
        })?;
        Ok(link)
    }
}
impl Drop for Stream {
    fn drop(&mut self){
        self.done.store(true,Ordering::Release);
        let _=self.socket.shutdown(std::net::Shutdown::Both);
    }
}
struct Bridge {
    _dir:tempfile::TempDir,
    listener:UnixListener,
    stream:Option<Stream>,
}
impl Bridge {
    fn poll(&mut self,visible:bool)->io::Result<Update> {
        if self.stream.is_none(){
            match self.listener.accept(){
                Ok((s,_))=>{s.set_nonblocking(false)?;self.stream=Some(Stream::new(s)?);}
                Err(e) if e.kind()==io::ErrorKind::WouldBlock=>return Ok(Update::default()),
                Err(e)=>return Err(e),
            }
        }
        let link=self.stream.as_ref().unwrap();
        link.visible.store(visible,Ordering::Relaxed);
        if link.done.load(Ordering::Acquire){return Err(io::ErrorKind::UnexpectedEof.into())}
        Ok(std::mem::take(&mut *link.latest.lock().unwrap()))
    }
}

// The desktop that gets the shortcuts of the whole computer, such as Alt+Tab. Only
// one can have the focus, so one entry is enough for all windows. Replacing it
// returns the shortcuts of the old window first.
thread_local! {
    static KEYS:RefCell<Option<(u64,gdk::Toplevel)>> = const { RefCell::new(None) };
    static IDS:Cell<u64> = const { Cell::new(0) };
}
fn hold(id:u64,want:Option<gdk::Toplevel>) {
    KEYS.with(|keys|{
        let old=keys.borrow().clone();
        let mine=old.as_ref().is_some_and(|(owner,_)|*owner==id);
        if match &want {Some(top)=>mine && old.as_ref().is_some_and(|(_,t)|t==top),None=>!mine} {return}
        if let Some((_,top))=old {top.restore_system_shortcuts();}
        if let Some(top)=&want {top.inhibit_system_shortcuts(None::<&gdk::Event>);}
        keys.replace(want.map(|top|(id,top)));
    });
}
// The right Ctrl key, pressed and released with nothing in between, as in FreeRDP.
const RIGHT_CTRL:u32=105;
fn alone(down:&Cell<bool>,code:u32,pressed:bool)->bool {
    let was=down.replace(pressed && code==RIGHT_CTRL);
    !pressed && was && code==RIGHT_CTRL
}

pub struct Desktop {
    pub area:gtk::DrawingArea,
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
    seen:Cell<Option<Instant>>,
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
    size:Cell<(i32,i32)>,
    frame:RefCell<Option<cairo::ImageSurface>>,
    bridge:RefCell<Option<Bridge>>,
}
impl Desktop {
    pub fn new(view:&gtk::Box,scroll:&gtk::ScrolledWindow,bar:&gtk::Box,p:&crate::session::Profile)->Rc<Self> {
        let stack=gtk::Stack::new();
        stack.set_vexpand(true);
        stack.add_named(scroll,Some("console"));
        let area=gtk::DrawingArea::builder().focusable(true).hexpand(true).vexpand(true).build();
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
            started:Cell::new(None),left:Cell::new(None),copied:Cell::new(None),seen:Cell::new(None),resumed:Cell::new(None),
            note_until:Cell::new(None),watch:RefCell::new(None),pending:Cell::new(None),
            id:IDS.with(|n|{n.set(n.get()+1);n.get()}),grab:!p.rdp_options.no_grab,freed:Cell::new(None),over:Cell::new(false),x11:gdk::Display::default().is_some_and(|d|d.type_().name()=="GdkX11Display"),lone:Cell::new(false),held:Cell::new(None),
            keys:gtk::Label::new(None),alt_tab:gtk::Button::with_label("Alt+Tab"),
            size:Cell::new((1280,720)),
            frame:RefCell::new(None),bridge:RefCell::new(None)});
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
        let weak=Rc::downgrade(&d);
        d.area.set_draw_func(move |_,ctx,_,_|if let Some(d)=weak.upgrade(){
            ctx.set_source_rgb(0.,0.,0.);
            let _=ctx.paint();
            if let Some(surface)=d.frame.borrow().as_ref(){
                let (x,y,k)=d.geometry();
                ctx.translate(x,y);
                ctx.scale(k,k);
                let _=ctx.set_source_surface(surface,0.,0.);
                let _=ctx.paint();
            };
        });
        d.controls();
        d.controllers();
        let weak=Rc::downgrade(&d);
        glib::timeout_add_local(Duration::from_millis(16),move ||{
            let Some(d)=weak.upgrade() else{return glib::ControlFlow::Break};
            d.update();
            d.keyboard();
            glib::ControlFlow::Continue
        });
        d
    }
    pub fn start(&self,args:&mut Vec<String>)->io::Result<()> {
        self.stop();
        let dir=tempfile::Builder::new().prefix("tf-rdp-").tempdir()?;
        std::fs::set_permissions(dir.path(),std::fs::Permissions::from_mode(0o700))?;
        let path=dir.path().join("view");
        let listener=UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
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
        let want=self.grab && self.freed.get().is_none() && (self.over.get() || !self.x11) && self.frame.borrow().is_some() && self.area.is_mapped() && self.area.has_focus();
        let top=if want {self.area.native().and_then(|n|n.surface()).and_then(|s|s.downcast::<gdk::Toplevel>().ok())} else {None};
        let now=Instant::now();
        // Some systems ask the user first, or refuse.
        let refused=self.held.get().is_some_and(|t|now-t>Duration::from_secs(2)) && top.as_ref().is_some_and(|t|!t.is_shortcuts_inhibited());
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
        self.bridge.take();
        self.frame.take();
        self.toggle.set_active(false);
        self.toggle.set_sensitive(false);
    }
    fn note(&self,text:&str){
        self.status.set_text(text);
        self.note_until.set(Some(Instant::now()+Duration::from_secs(5)));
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
        let visible=self.stack.is_mapped() && (self.area.is_mapped() || self.frame.borrow().is_none());
        let result={
            let mut link=self.bridge.borrow_mut();
            let Some(link)=link.as_mut() else{return};
            // Text copied just before a tab change can still be on its way.
            let now=Instant::now();
            if visible {
                if !self.seen.get().is_some_and(|t|now-t<Duration::from_secs(3)) {self.resumed.set(Some(now));}
                self.seen.set(Some(now));
            }
            let late=self.shared && self.seen.get().is_some_and(|t|now-t<Duration::from_secs(3));
            link.poll(visible || late)
        };
        let Ok(update)=result else {self.stop();return};
        if let Some(Frame{w,h,pixels})=update.frame {
            let Ok(surface)=cairo::ImageSurface::create_for_data(pixels,cairo::Format::Rgb24,w,h,w*4) else {self.stop();return};
            self.size.set((w,h));
            if self.frame.replace(Some(surface)).is_none(){
                self.toggle.set_sensitive(true);
                self.toggle.set_active(true);
                self.started.set(Some(Instant::now()));
                if self.area.has_focus() {self.locks();self.share(false);}
                if self.dynamic && self.area.width()>0 && self.area.height()>0 {
                    self.pending.set(Some((self.area.width().clamp(200,3840)&!1,
                        self.area.height().clamp(200,2160),Instant::now())));
                }
            }
            self.area.queue_draw();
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
            if visible && t.elapsed()>=Duration::from_millis(250) {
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
            self.area.connect_resize(move |_,w,h|if let Some(d)=weak.upgrade(){
                if w>0 && h>0 {d.pending.set(Some((w.clamp(200,3840)&!1,h.clamp(200,2160),Instant::now())));}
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
    fn geometry(&self)->(f64,f64,f64){
        let (w,h)=(self.area.width() as f64,self.area.height() as f64);
        let scale=(w/self.size.get().0 as f64).min(h/self.size.get().1 as f64).max(0.001);
        ((w-scale*self.size.get().0 as f64)/2.,(h-scale*self.size.get().1 as f64)/2.,scale)
    }
    fn send(&self,msg:&str){self.bytes(msg.as_bytes().to_vec());}
    fn bytes(&self,msg:Vec<u8>){
        if let Some(link)=self.bridge.borrow().as_ref().and_then(|b|b.stream.as_ref()){
            let _=link.output.send(msg);
        }
    }
    fn motion(&self,x:f64,y:f64){
        let (left,top,k)=self.geometry();
        let x=(((x-left)/k) as i32).clamp(0,self.size.get().0-1);
        let y=(((y-top)/k) as i32).clamp(0,self.size.get().1-1);
        self.send(&format!("M {x} {y}\n"));
    }
    fn controllers(self:&Rc<Self>){
        let motion=gtk::EventControllerMotion::new();
        let weak=Rc::downgrade(self);
        motion.connect_motion(move |_,x,y|if let Some(d)=weak.upgrade(){d.motion(x,y)});
        let weak=Rc::downgrade(self);
        motion.connect_enter(move |_,_,_|if let Some(d)=weak.upgrade(){d.over.set(true);});
        let weak=Rc::downgrade(self);
        motion.connect_leave(move |_|if let Some(d)=weak.upgrade(){d.over.set(false);});
        self.area.add_controller(motion);
        let click=gtk::GestureClick::new();
        click.set_button(0);
        let weak=Rc::downgrade(self);
        click.connect_pressed(move |g,_,x,y|if let Some(d)=weak.upgrade(){
            d.freed.set(None);d.lone.set(false);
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
            if alone(&d.lone,code,false) {d.freed.set(Some(Instant::now()));}
        });
        self.area.add_controller(keys);
        let focus=gtk::EventControllerFocus::new();
        let weak=Rc::downgrade(self);
        focus.connect_leave(move |_|if let Some(d)=weak.upgrade(){
            d.get_until.set(None);d.left.set(Some(Instant::now()));d.send("R\n");
            // On X11, returning the keys moves the focus for a moment.
            if d.freed.get().is_some_and(|t|t.elapsed()>Duration::from_millis(500)) {d.freed.set(None);}
            d.lone.set(false);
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
    #[test]
    fn native_frames_and_text(){
        let mut frame=vec![1,0,200,0,201,0,0,0,0];
        frame.resize(9+200*201*4,7);
        let got=receive(&mut &frame[..]).unwrap().frame.unwrap();
        assert_eq!((got.w,got.h,got.pixels[0]),(200,201,7));
        assert!(receive(&mut &frame[..10]).is_err());
        let oversized=[1,255,255,255,255,0,0,0,0];
        assert!(receive(&mut &oversized[..]).is_err());
        let mut shape=vec![32,0,200,0,200,0,0,0,0, 0,1,0,1,0,0,0,0, 1,2,3,4];
        let got=receive(&mut &shape[..]).unwrap().cursor.unwrap();
        assert_eq!((got.w,got.h,got.bgra),(1,1,vec![1,2,3,4]));
        shape[9]=9;
        assert!(receive(&mut &shape[..]).is_err());
        let huge_picture=[18,0,200,0,200,255,0,0,0];
        assert!(receive(&mut &huge_picture[..]).is_err());
        let bad_length=[2,0,200,0,200,0,0,0,3];
        assert!(receive(&mut &bad_length[..]).is_err());
        let text="Árvíz\n📋";
        let wire=send_text(text).unwrap();
        let body=wire.splitn(2,|&b|b==b'\n').nth(1).unwrap();
        let mut header=vec![2,0,200,0,200];
        header.extend((body.len() as u32).to_be_bytes());
        header.extend_from_slice(body);
        assert_eq!(receive(&mut &header[..]).unwrap().text.as_deref(),Some(text));
        assert!(send_text(&"x".repeat(LIMIT)).is_none());
    }
    #[test]
    fn input_during_partial_frame(){
        let (a,mut b)=UnixStream::pair().unwrap();
        let stream=Stream::new(a).unwrap();
        b.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        stream.visible.store(true,Ordering::Relaxed);
        let mut tag=[0;2];
        b.read_exact(&mut tag).unwrap();
        assert_eq!(&tag,b"F\n");
        b.write_all(&[1,0,200,0,200,0,0,0,0]).unwrap();
        b.write_all(&[7;1024]).unwrap();
        stream.output.send(b"R\n".to_vec()).unwrap();
        b.read_exact(&mut tag).unwrap();
        assert_eq!(&tag,b"R\n");
        b.write_all(&vec![9;200*200*4-1024]).unwrap();
        b.read_exact(&mut tag).unwrap();
        let frame=stream.latest.lock().unwrap().frame.take().unwrap();
        assert_eq!((frame.pixels[0],frame.pixels[159999]),(7,9));
    }
}
