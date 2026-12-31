// One read-only SSH collector per monitored pane. It is on unless a profile turns it off. Never use VTE input.
use crate::{auth,session::Remote};
use gtk::{glib,prelude::*};
use std::{cell::{Cell,RefCell},io::{BufRead,BufReader,Read},process::{Child,Command,Stdio},
          rc::{Rc,Weak},sync::mpsc,thread,time::{Duration,Instant}};

// A distinct socket for each launch, including splits and reconnects.
struct Socket(String);
impl Socket {
    fn new()->std::io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        let dir=format!("/tmp/tf-{}",glib::uuid_string_random());
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(Self(format!("{dir}/s")))
    }
}
impl Drop for Socket {
    fn drop(&mut self) {
        let _=std::fs::remove_file(&self.0);
        if let Some(dir)=std::path::Path::new(&self.0).parent() {
            let _=std::fs::remove_dir(dir);
        }
    }
}

fn master(args:&mut Vec<String>,path:&str) {
    // Insert before profile options. OpenSSH keeps the first option value.
    if let Some(pos)=args.iter().position(|v|v=="/usr/bin/ssh") {
        // Without a shell, ControlPersist would move SSH to the background at once.
        let none=|a:&String|a=="-N" || a.to_ascii_lowercase()=="sessiontype=none";
        let persist=if args.iter().any(none) {"ControlPersist=no"} else {"ControlPersist=1s"};
        args.splice(pos+1..pos+1,["-o".to_owned(),"ControlMaster=yes".into(),
            "-o".into(),format!("ControlPath={path}"),"-o".into(),persist.into()]);
    }
}

fn command(source:&Remote,socket:Option<&str>,interactive:bool)->Result<Command,String> {
    let mut r=source.without_tunnels(false);
    if r.rdp.is_some() {
        let target=format!("{}@{}",r.profile.monitor_user,r.target);
        let mut ssh=Remote::parse(&target,"").map_err(str::to_owned)?;
        ssh.set_jump(&r.jump).map_err(str::to_owned)?;
        ssh.profile.hop_keys=r.profile.hop_keys.clone();
        r=ssh;
    }
    r.independent=true;
    r.profile.x11=false;
    r.profile.agent=false;
    let argv=r.checked_command(false)?;
    let mut cmd=Command::new(&argv[0]);
    cmd.args(["-n","-T","-o","StrictHostKeyChecking=yes","-o","ClearAllForwardings=yes",
        "-o","ForwardAgent=no","-o","ForwardX11=no","-o","NumberOfPasswordPrompts=1",
        "-o","ConnectTimeout=12","-o","ServerAliveInterval=15","-o","ServerAliveCountMax=2"]);
    if let Some(path)=socket {
        // If the master disappears or refuses the channel, forbid a direct login.
        cmd.args(["-F","/dev/null","-S",path,"-o","ControlMaster=no",
            "-o","BatchMode=yes","-o","ProxyCommand=/usr/bin/false","--",argv.last().ok_or("Missing SSH host")?.as_str()]);
    } else {
        cmd.args(&argv[1..]);
    }
    let script=include_str!("monitor.sh").replace('\'',"'\\''");
    let profile=&source.profile;
    let mode=profile.network_mode;
    let iface=if mode==2 {
        if !crate::session::Profile::interface_ok(&profile.network_interface){return Err("Invalid network interface".into());}
        profile.network_interface.as_str()
    }else{"-"};
    cmd.arg(format!("sh -c '{script}' termforge {} {} {mode} {iface}",profile.monitor_interval(),profile.monitor_metrics()));
    cmd.env("SSH_ASKPASS_REQUIRE","force");
    if interactive {
        if !std::path::Path::new("/usr/bin/ksshaskpass").is_file() {
            return Err("Install ksshaskpass for a separate monitor login".into());
        }
        cmd.env_remove("TERMFORGE_MONITOR").env("SSH_ASKPASS","/usr/bin/ksshaskpass");
    } else {
        cmd.env("TERMFORGE_MONITOR","1").env("SSH_ASKPASS","/usr/bin/false");
    }
    for kv in auth::environment(&r) {
        if let Some((key,value))=kv.split_once('=') {cmd.env(key,value);}
    }
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    Ok(cmd)
}

fn render(line:&str)->Option<(String,String)> {
    let fields:Vec<_>=line.strip_prefix("TF18\t")?.split('\t').collect();
    if fields.len()!=7 {return None;}
    let mut rich=Vec::new();
    let mut text=Vec::new();
    for (field,colour) in fields.into_iter().zip(["#50b8dc","#59bd79","#e9a23b","#49b2bc","#a189ea","#de9472","#69aaf3"]) {
        if field=="-" || field.is_empty() {continue;}
        let clean:String=field.chars().filter(|c|!c.is_control()).take(512).collect();
        rich.push(format!("<span foreground=\"{colour}\"><b>{}</b></span>",glib::markup_escape_text(&clean)));
        text.push(clean);
    }
    Some((rich.join("   │   "),text.join("\n")))
}

pub struct Strip {
    socket:RefCell<Option<Socket>>, separate:Cell<bool>,
    remote:Remote, label:gtk::Label, button:gtk::Button,
    child:RefCell<Option<Child>>,generation:Cell<u64>,
    // Of the running collector: over the login of the terminal, may ask for a
    // password, has sent something, and when that was.
    shared:Cell<bool>, interactive:Cell<bool>, received:Cell<bool>, last:Cell<Instant>,
}

// The threads that read from the servers wake the main loop with their news. Each
// collector has its own number, so news of an old one finds nobody.
enum News {Line(String),End(&'static str)}
thread_local! {
    static STRIPS:RefCell<Vec<Weak<Strip>>>=const {RefCell::new(Vec::new())};
    static NEXT:Cell<u64>=const {Cell::new(0)};
}
fn deliver(run:u64,news:News) {
    let strip=STRIPS.with(|all|{
        all.borrow_mut().retain(|s|s.strong_count()>0);
        all.borrow().iter().filter_map(Weak::upgrade).find(|s|s.generation.get()==run)
    });
    let Some(s)=strip else {return};
    match news {
        News::Line(line)=>if let Some((markup,text))=render(&line) {
            s.received.set(true);
            s.last.set(Instant::now());
            if s.label.label()!=markup {
                s.label.set_markup(&markup);
                s.label.set_tooltip_text(Some(&text));
            }
        },
        News::End(message)=>if (s.shared.get() && !s.received.get()) || s.interactive.get() {s.offer_login(message);}
            else {s.stop(message);},
    }
}

fn asks(r:&Remote)->bool {
    r.rdp.is_none() && (r.key.is_empty() ||
        r.jump.split(',').any(|h|!h.is_empty() && !r.profile.hop_keys.contains_key(h)))
}

impl Strip {
    pub fn snapshot(&self)->String {self.label.text().to_string()}
    pub fn attach(view:&gtk::Box,remote:&Remote)->Rc<Self> {
        let row=crate::padded(gtk::Orientation::Horizontal,5,3);
        let label=gtk::Label::new(Some("Remote monitoring"));
        label.set_xalign(0.);
        label.set_hexpand(true);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let button=gtk::Button::with_label("Start");
        button.add_css_class("flat");
        row.append(&label);
        row.append(&button);
        view.append(&row);
        button.set_sensitive(false);
        let strip=Rc::new(Self{socket:RefCell::new(None),separate:Cell::new(false),remote:remote.clone(),label,button,child:RefCell::new(None),generation:Cell::new(0),
            shared:Cell::new(false),interactive:Cell::new(false),received:Cell::new(false),last:Cell::new(Instant::now())});
        STRIPS.with(|all|all.borrow_mut().push(Rc::downgrade(&strip)));
        let weak=Rc::downgrade(&strip);
        strip.button.connect_clicked(move |_|if let Some(s)=weak.upgrade() {
            if s.child.borrow().is_some() {s.stop("Monitoring paused");}
            else if s.separate.replace(false) {s.collect(false,s.asks());}
            else {s.start();}
        });
        strip
    }
    // Use the login of the terminal. A second one counts against the limit of
    // failed logins, and asks again on servers with a second factor.
    fn sharing(&self)->bool {self.remote.rdp.is_none()}
    // A login of its own needs a question, unless all passwords are saved.
    fn asks(&self)->bool {asks(&self.remote)}
    pub fn prepare(&self,args:&mut Vec<String>) {
        self.socket.take();
        self.separate.set(false);
        self.button.set_sensitive(false);
        if self.sharing() {
            if let Ok(socket)=Socket::new() {
                master(args,&socket.0);
                self.socket.replace(Some(socket));
            }
        }
    }
    fn offer_login(&self,message:&str) {
        self.stop(message);
        self.separate.set(true);
        self.button.set_label("Separate login");
        self.button.set_sensitive(true);
    }
    pub fn stop(&self,message:&str) {
        self.generation.set(NEXT.with(|n|{n.set(n.get()+1);n.get()}));
        if let Some(mut child)=self.child.take() {
            let _=child.kill();
            thread::spawn(move ||{let _=child.wait();});
        }
        self.button.set_label("Start");
        self.label.set_text(message);
        self.label.set_tooltip_text(Some(message));
    }
    pub fn ended(&self) {
        self.stop("Monitoring stopped");
        self.socket.take();
        self.button.set_sensitive(false);
    }
    pub fn start(self:&Rc<Self>) {
        if !self.sharing() {self.collect(false,false); return;}
        self.stop("Waiting for SSH login…");
        self.button.set_sensitive(false);
        if self.socket.borrow().is_none() {
            self.offer_login("Cannot create private SSH socket");
            return;
        }
        let weak=Rc::downgrade(self);
        let generation=self.generation.get();
        let since=Instant::now();
        let mut seen=false;
        glib::timeout_add_local(Duration::from_millis(400),move ||{
            let Some(s)=weak.upgrade() else {return glib::ControlFlow::Break};
            if s.generation.get()!=generation {return glib::ControlFlow::Break;}
            let ready=s.socket.borrow().as_ref().is_some_and(|p|std::path::Path::new(&p.0).exists());
            // Give the interactive channel priority on single-session servers.
            if ready && seen {
                s.collect(true,false);
                return glib::ControlFlow::Break;
            }
            seen=ready;
            if since.elapsed().as_secs()>180 {
                s.stop("SSH login still pending · click Start after login");
                s.button.set_sensitive(true);
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
    }
    fn collect(self:&Rc<Self>,shared:bool,interactive:bool) {
        self.stop("Connecting monitor via SSH…");
        self.button.set_sensitive(true);
        let socket=self.socket.borrow();
        let path=if shared {socket.as_ref().map(|p|p.0.as_str())} else {None};
        let mut child=match command(&self.remote,path,interactive).and_then(|mut c|c.spawn().map_err(|e|e.to_string())) {
            Ok(c)=>c,Err(e)=>{self.stop(&e);return;}
        };
        let stdout=child.stdout.take().unwrap();
        let stderr=child.stderr.take().unwrap();
        let (errors,reason)=mpsc::channel();
        thread::spawn(move || {
            let mut input=BufReader::new(stderr);
            let mut message="Monitor offline · check Linux shell and SSH access";
            loop {
                let mut buf=Vec::new();
                match (&mut input).take(4096).read_until(b'\n',&mut buf) {
                    Ok(0)|Err(_)=>break,
                    _=>()
                }
                let line=String::from_utf8_lossy(&buf).to_ascii_lowercase();
                if line.contains("session open refused") || line.contains("session request failed") {
                    message="SSH refused the extra monitoring channel";
                } else if line.contains("permission denied") {
                    message="Monitor SSH login denied";
                } else if line.contains("host key verification failed") {
                    message="Monitor host key verification failed";
                } else if line.contains("not found") {
                    message="Monitor command unavailable · check the Linux shell and tools";
                }
            }
            let _=errors.send(message);
        });
        self.child.replace(Some(child));
        self.button.set_label("Pause");
        let run=self.generation.get();
        thread::spawn(move ||{
            let mut reader=BufReader::new(stdout);
            loop {
                let mut bytes=Vec::new();
                match (&mut reader).take(8192).read_until(b'\n',&mut bytes) {
                    Ok(0)|Err(_)=>break,
                    Ok(_) if bytes.last()!=Some(&b'\n')=>break,
                    _=>{bytes.pop();}
                }
                let line=String::from_utf8_lossy(&bytes).into_owned();
                if !line.starts_with("TF18\t") {continue;}
                glib::idle_add_once(move ||deliver(run,News::Line(line)));
                // The script sends one line in two seconds. A flood must not fill the queue.
                thread::sleep(Duration::from_millis(250));
            }
            // What SSH says can come a little later.
            let message=reason.recv_timeout(Duration::from_secs(5)).unwrap_or("Monitor disconnected");
            glib::idle_add_once(move ||deliver(run,News::End(message)));
        });
        self.shared.set(shared);
        self.interactive.set(!shared && interactive);
        self.received.set(false);
        self.last.set(Instant::now());
        self.watch(run);
    }
    // Look once for a connection that hangs, when it would be time for that.
    fn watch(self:&Rc<Self>,run:u64) {
        let limit=Duration::from_secs(45+u64::from(self.remote.profile.monitor_interval())*2);
        let weak=Rc::downgrade(self);
        glib::timeout_add_local_once(limit.saturating_sub(self.last.get().elapsed())+Duration::from_secs(1),move ||{
            let Some(s)=weak.upgrade().filter(|s|s.generation.get()==run) else {return};
            if s.last.get().elapsed()>limit {s.stop("Monitor timed out · check SSH access");} else {s.watch(run);}
        });
    }
}
impl Drop for Strip {
    fn drop(&mut self) {
        if let Some(mut child)=self.child.take() {
            let _=child.kill();
            thread::spawn(move ||{let _=child.wait();});
        }
    }
}

#[test]
fn separate_login_asks_only_without_saved_passwords() {
    let mut r=Remote::parse("demo@host.invalid","").unwrap();
    assert!(asks(&r));
    r.key="saved".into();
    assert!(!asks(&r));
    r.set_jump("gw").unwrap();
    assert!(asks(&r));
    r.profile.hop_keys.insert("gw".into(),"saved too".into());
    assert!(!asks(&r));
}

#[test]
fn escapes_server_output() {
    let (markup,_)=render("TF18\t<x>\tCPU 2%\t-\t-\t-\t-\t-").unwrap();
    assert!(markup.contains("&lt;x&gt;"));
    assert!(!markup.contains("<x>"));
    assert!(render("banner").is_none());
}

#[test]
fn shared_monitor_is_bound_to_the_pane() {
    let mut r=Remote::parse("demo@host.invalid","2222").unwrap();
    r.set_jump("first,second").unwrap();
    let mut args=vec!["ct".to_owned()];
    args.extend(r.command(false));
    master(&mut args,"/tmp/example/s");
    assert_eq!(&args[..4],["ct","/usr/bin/ssh","-o","ControlMaster=yes"]);
    assert!(args.iter().any(|a|a=="first,second"));
    let cmd=command(&r,Some("/tmp/example/s"),false).unwrap();
    let flags:Vec<_>=cmd.get_args().map(|s|s.to_str().unwrap()).collect();
    assert!(flags.windows(2).any(|p|p==["-S","/tmp/example/s"]));
    assert!(flags.contains(&"ProxyCommand=/usr/bin/false"));
    assert!(flags.contains(&"BatchMode=yes"));
    assert!(!flags.contains(&"-J"));
}
