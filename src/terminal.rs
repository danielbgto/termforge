use crate::zoom::Key;
// A tab page owns its workspace until it is destroyed. The actions and all
// references from a terminal back to its workspace are weak.
use gtk::{gio,glib,prelude::*,Orientation::{self,Horizontal,Vertical}};
use vte4::prelude::*;
use std::{cell::{Cell,RefCell},rc::Rc};
use crate::{add_tab,engine::{self,Choice,Engine},padded,session::Remote};

#[derive(Clone)]
struct Launch {
    remote:Option<Remote>,
    icon:&'static str,
    zoom:Key,
    retry:bool,
    title:String,
    argv:Vec<String>,
    // Highlighting setting of the connection. None for programs that never use it.
    paint:Option<u32>,
    environment:Vec<String>,
}

impl Launch {
    // The same session once more, for a split or a new tab.
    fn again(&self)->Self {
        let mut next=self.clone();
        if let Some(r)=self.remote.as_ref().filter(|r|r.rdp.is_none() && !r.custom()) {
            let r=r.without_tunnels(true);
            if r.profile!=self.remote.as_ref().expect("SSH profile").profile {
                next.argv=r.command(false);
                next.remote=Some(r);
            }
        }
        next
    }
}

#[derive(Clone,Copy,PartialEq,Debug)]
enum State { Starting, Running, Ended }

#[path="fleet.rs"]
pub mod fleet;
struct Leaf {
    generation:Cell<u64>,
    embed:Option<Rc<crate::embedded::Desktop>>,
    local_pid:Cell<i32>,
    child:Cell<i32>,
    detected:RefCell<Option<Remote>>,
    recording:RefCell<Option<crate::record::Plan>>,
    engine:Cell<Option<Engine>>,
    rec:gtk::Button,
    monitor:Option<Rc<crate::monitor::Strip>>,
    owner:std::rc::Weak<Workspace>,
    view:gtk::Box,
    term:vte4::Terminal,
    label:gtk::Label,
    marker:gtk::Label,
    retry:gtk::Button,
    state:Cell<State>,
    retried:Cell<bool>,
    looking:Cell<bool>,
    started:Cell<Option<std::time::Instant>>,
    keys_after:Cell<Option<std::time::Instant>>,
    key_down:Cell<Option<u32>>,
    spec:Launch,
}

// Closing a pane hangs up its program. GTK can keep the last focused terminal
// widget for a while, so do not wait for the widget to go. The widget may also
// be disposed already, so do not use it here.
fn hang_up(pid:i32) {
    // VTE starts each program as the leader of its own session and group.
    if pid>1 {unsafe {libc::kill(-pid,libc::SIGHUP);}}
}
impl Drop for Leaf {
    fn drop(&mut self) {hang_up(self.child.get());}
}

// Keys typed while a connection drops belong to the old session. Wait for a
// short pause before they can reconnect or close. Held keys need a new press.
const KEY_PAUSE:std::time::Duration=std::time::Duration::from_millis(500);

#[derive(Clone,Copy,PartialEq,Debug)]
enum EndKey { Reconnect, Close }

fn end_key(key:gtk::gdk::Key,state:gtk::gdk::ModifierType)->Option<EndKey> {
    use gtk::gdk::{Key as K,ModifierType as M};
    if state.intersects(M::CONTROL_MASK|M::ALT_MASK|M::SUPER_MASK|M::META_MASK) {return None;}
    match key {
        K::Return|K::KP_Enter|K::ISO_Enter|K::r|K::R=>Some(EndKey::Reconnect),
        K::Escape=>Some(EndKey::Close),
        _=>None
    }
}

fn exit_reason(status:i32)->String {
    if libc::WIFEXITED(status) && libc::WEXITSTATUS(status)!=0 {
        format!("Session ended · exit code {}",libc::WEXITSTATUS(status))
    } else if libc::WIFSIGNALED(status) {
        format!("Session ended · signal {}",libc::WTERMSIG(status))
    } else {"Session ended".into()}
}

// A lost connection, not a normal end. SSH itself ends with 255. Every other code
// is the last command of the remote shell, such as 130 after Ctrl+C and exit.
// FreeRDP uses 2 to 5, 11 and 12 for a sign-out, a time limit and a session that
// another computer took over.
fn dropped(status:i32,ssh:bool)->bool {
    if libc::WIFSIGNALED(status) {return true;}
    match libc::WEXITSTATUS(status) {
        0=>false,
        code if ssh=>code==255,
        code=>!matches!(code,2..=5|11|12),
    }
}
// One retry for each lost connection. After a retry the session must last longer
// than an attempt to connect or log in, or this would go on forever.
const LASTED:std::time::Duration=std::time::Duration::from_secs(300);
fn may_retry(used:bool,ran:Option<std::time::Duration>)->bool {!used || ran.is_some_and(|t|t>=LASTED)}

// Undo modes left by a full-screen program and return to the normal screen.
const END_RESET:&str="\x1b[?47l\x1b[r\x1b[0m\x1b(B\x1b[?6l\x1b[?1l\x1b>\x1b[?7h\x1b[?25h\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?2004l";

// Display only. Never fed to the child or written to session logs. Row counts
// from 1 and is the last line in use, so existing output is not overwritten.
fn end_message(reason:&str,split:bool,columns:i64,row:usize)->String {
    let reason:String=reason.chars().map(|c|if c.is_control() {' '} else {c}).collect();
    let line="─".repeat(columns.clamp(10,40) as usize);
    let target=if split {"pane"} else {"tab"};
    format!("\x1b[{row};1H\r\n\x1b[90m{line}\x1b[0m\r\n\r\n\x1b[91m{reason}\x1b[0m\r\n\
        \x20   - Press \x1b[95m<Return>\x1b[0m or \x1b[95mR\x1b[0m to reconnect\r\n\
        \x20   - Press \x1b[95m<Esc>\x1b[0m to close this {target}\r\n\r\n")
}

// Look at each screen row. Joined text would count a wrapped line only once.
fn last_used_row(term:&vte4::Terminal)->usize {
    let (rows,columns)=(term.row_count(),term.column_count());
    let Some(view)=term.vadjustment() else {return rows as usize};
    // Keep the position of a user who scrolled back. Add the hint at the end.
    if view.value()+view.page_size()+0.5<view.upper() {return rows as usize;}
    let top=view.value().round() as i64;
    (0..rows).rev().find(|i|{
        let row=top+i;
        term.text_range_format(vte4::Format::Text,row,0,row,columns).0.is_some_and(|s|!s.trim().is_empty())
    }).map_or(1,|i|i as usize+1)
}

#[test]
fn ended_session_keys_and_message() {
    use gtk::gdk::{Key as K,ModifierType as M};
    for key in [K::Return,K::KP_Enter,K::r,K::R] {assert_eq!(end_key(key,M::empty()),Some(EndKey::Reconnect));}
    assert_eq!(end_key(K::R,M::SHIFT_MASK|M::LOCK_MASK),Some(EndKey::Reconnect));
    assert_eq!(end_key(K::Escape,M::empty()),Some(EndKey::Close));
    for (key,state) in [(K::R,M::CONTROL_MASK|M::SHIFT_MASK),(K::Return,M::ALT_MASK),(K::c,M::empty()),(K::space,M::empty())] {
        assert_eq!(end_key(key,state),None);
    }
    assert_eq!(exit_reason(0),"Session ended");
    assert_eq!(exit_reason(255<<8),"Session ended · exit code 255");
    assert_eq!(exit_reason(9),"Session ended · signal 9");
    let text=end_message("bad\x1b[2J\nname",true,80,7);
    assert!(text.contains("bad [2J name") && text.contains("close this pane"));
    assert!(text.starts_with("\x1b[7;1H\r\n"));
    assert!(end_message("x",false,80,1).contains("close this tab"));
}

impl Leaf {
    fn new(ws:&Rc<Workspace>, spec:Launch) -> Rc<Self> {
        let term=vte4::Terminal::new();
        register(&term);
        term.set_font_scale(spec.zoom.scale());
        let view=gtk::Box::new(Vertical,0);
        view.set_hexpand(true);
        view.set_vexpand(true);
        let scroll=gtk::ScrolledWindow::builder().child(&term).vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::Never).build();
        scroll.set_margin_start(6);
        scroll.set_margin_top(5);

        let bar=padded(Horizontal,6,3);
        let marker=gtk::Label::new(Some("○"));
        bar.append(&marker);
        let label=gtk::Label::new(None);
        label.set_xalign(0.0);
        label.set_hexpand(true);
        label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        bar.append(&label);
        let rec=gtk::Button::with_label("Recording off");
        rec.add_css_class("flat");
        rec.set_visible(false);
        bar.append(&rec);
        let embed=if let Some(r)=spec.remote.as_ref().filter(|r|r.rdp.is_some() && r.profile.display==8) {
            Some(crate::embedded::Desktop::new(&view,&scroll,&bar,&r.profile))
        } else {view.append(&scroll);None};
        let retry=gtk::Button::with_label("Reconnect");
        retry.set_visible(false);
        bar.append(&retry);
        let close=gtk::Button::with_label("×");
        close.add_css_class("flat");
        close.set_tooltip_text(Some("Close this pane"));
        bar.append(&close);
        view.append(&bar);
        let monitor=spec.remote.as_ref().filter(|r|r.profile.monitor_active(r.rdp.is_some())).map(|r|crate::monitor::Strip::attach(&view,r));
        let leaf=Rc::new(Self{generation:Cell::new(0),embed,local_pid:Cell::new(0),child:Cell::new(0),detected:RefCell::new(None),rec,recording:RefCell::new(None),engine:Cell::new(None),monitor,owner:Rc::downgrade(ws),view,term,label,marker,retry,state:Cell::new(State::Ended),retried:Cell::new(false),looking:Cell::new(false),started:Cell::new(None),keys_after:Cell::new(None),key_down:Cell::new(None),spec});

        let me=Rc::downgrade(&leaf);
        leaf.rec.connect_clicked(move |_|if let Some(p)=me.upgrade(){p.pause();});
        // The pane under the pointer, which need not be the active one.
        let me=Rc::downgrade(&leaf);
        crate::tab_nav::zoom_wheel(&leaf.term,move |step|if let Some(p)=me.upgrade(){p.zoom(step*10);});
        let me=Rc::downgrade(&leaf);
        leaf.term.connect_child_exited(move |_,status| {
            if let Some(p)=me.upgrade() {
                p.child.set(0);
                p.ended(&exit_reason(status));
                let ssh=p.spec.remote.as_ref().is_none_or(|r|r.rdp.is_none());
                if p.spec.retry && dropped(status,ssh) && may_retry(p.retried.get(),p.started.get().map(|t|t.elapsed())) {
                    p.retried.set(true);
                    p.label.set_text("Disconnected · retrying once in 5 seconds");
                    let weak=Rc::downgrade(&p);
                    glib::timeout_add_local_once(std::time::Duration::from_secs(5),move ||{
                        if let Some(p)=weak.upgrade() {
                            if p.term.is_mapped() && p.term.has_focus() {p.spawn();}
                            else if p.state.get()==State::Ended {p.ended("Reconnect when ready");}
                        }
                    });
                }
            }
        });
        let me=Rc::downgrade(&leaf);
        leaf.retry.connect_clicked(move |_| {
            if let Some(p)=me.upgrade() {p.again();}
        });
        let (owner,me)=(Rc::downgrade(ws),Rc::downgrade(&leaf));
        close.connect_clicked(move |_| {
            if let (Some(w),Some(p))=(owner.upgrade(),me.upgrade()) {w.close(&p);}
        });
        let (owner,me)=(Rc::downgrade(ws),Rc::downgrade(&leaf));
        leaf.term.connect_contents_changed(move |_|{
            if let Some(w)=owner.upgrade() {w.activity();}
            if let Some(p)=me.upgrade() {p.printed();}
        });
        let focus=gtk::EventControllerFocus::new();
        let (owner,me)=(Rc::downgrade(ws),Rc::downgrade(&leaf));
        focus.connect_enter(move |_| {
            if let (Some(w),Some(p))=(owner.upgrade(),me.upgrade()) {w.select(&p);}
        });
        leaf.term.add_controller(focus);
        if let Some(d)=&leaf.embed {
            let focus=gtk::EventControllerFocus::new();
            let (owner,me)=(Rc::downgrade(ws),Rc::downgrade(&leaf));
            focus.connect_enter(move |_| {
                if let (Some(w),Some(p))=(owner.upgrade(),me.upgrade()) {w.select(&p);}
            });
            d.area.add_controller(focus);
        }

        let keys=gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (owner,me)=(Rc::downgrade(ws),Rc::downgrade(&leaf));
        keys.connect_key_pressed(move |_,key,code,state| {
            let (Some(w),Some(p))=(owner.upgrade(),me.upgrade()) else {return glib::Propagation::Proceed};
            let held=p.key_down.replace(Some(code))==Some(code);
            if p.state.get()!=State::Ended {return glib::Propagation::Proceed;}
            let now=std::time::Instant::now();
            let early=p.keys_after.get().is_some_and(|t|now<t);
            if early {p.keys_after.set(Some(now+KEY_PAUSE));}
            let Some(action)=end_key(key,state) else {return glib::Propagation::Proceed};
            if !early && !held {
                // Finish this key event before its widget can be removed.
                glib::idle_add_local_once(move ||match action {
                    EndKey::Reconnect=>p.again(),
                    EndKey::Close if p.state.get()==State::Ended=>w.close(&p),
                    EndKey::Close=>(),
                });
            }
            glib::Propagation::Stop
        });
        let me=Rc::downgrade(&leaf);
        keys.connect_key_released(move |_,_,_,_|if let Some(p)=me.upgrade(){p.key_down.set(None);});
        leaf.term.add_controller(keys);
        let me=Rc::downgrade(&leaf);
        let away=gtk::EventControllerFocus::new();
        away.connect_leave(move |_|if let Some(p)=me.upgrade(){p.key_down.set(None);});
        leaf.term.add_controller(away);

        let click=gtk::GestureClick::new();
        click.set_button(3);
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (owner,me)=(Rc::downgrade(ws),Rc::downgrade(&leaf));
        click.connect_pressed(move |gesture,_,x,y| {
            let (Some(w),Some(p))=(owner.upgrade(),me.upgrade()) else {return};
            gesture.set_state(gtk::EventSequenceState::Claimed);
            w.select(&p);
            p.term.grab_focus();
            let mut items=vec![("Copy","copy"),("Paste","paste"),("SFTP files…","sftp"),("Split right","right"),
                ("Split below","below"),("Duplicate in new tab","clone-session")];
            if let Some(plan)=p.recording.borrow().as_ref() {
                if plan.logs {items.push(("Open session log","current-log"));}
                if p.state.get()==State::Running {items.push((if plan.paused() {"Resume recording"} else {"Pause recording"},"pause-log"));}
            }
            items.push(("Command history","commands"));
            items.push(("Open log directory","log-folder"));
            if p.state.get()==State::Ended {items.push(("Reconnect","reconnect"));}
            items.push(("Close pane","close-pane"));
            crate::popup(&p.term,x,y,&items);
        });
        leaf.term.add_controller(click);
        fleet::track(&leaf);
        LEAVES.with(|l|{let mut l=l.borrow_mut();l.retain(|w|w.strong_count()>0);l.push(Rc::downgrade(&leaf));});
        leaf
    }

    fn nudge(&self) {
        let pid=self.child.get();
        // SAFETY: this signal ends no program, and the process has not been waited for.
        if self.engine.get()==Some(Engine::Live) && pid>0 {unsafe {libc::kill(pid,libc::SIGWINCH);}}
    }
    // Something was printed. A moment later, look at what may have changed with it.
    fn printed(self:&Rc<Self>) {
        if self.looking.replace(true) {return;}
        let weak=Rc::downgrade(self);
        glib::timeout_add_local_once(std::time::Duration::from_millis(650),move ||{
            let Some(p)=weak.upgrade() else {return};
            p.looking.set(false);
            if p.state.get()==State::Ended {return;}
            // A local shell gets a new name when SSH starts or ends in it.
            if p.spec.icon=="local" {p.detect_local();}
            if p.recording.borrow().as_ref().is_some_and(|plan|plan.file("error").exists()) {
                p.rec.set_label("Log error");
                p.rec.set_sensitive(false);
                p.rec.set_tooltip_text(Some("Recording failed. Check free space and directory permissions."));
            }
        });
    }
    fn pause(&self) {
        if self.state.get()!=State::Running {return;}
        if let Some(plan)=self.recording.borrow().as_ref() {
            if let Err(e)=plan.toggle() {self.rec.set_label("Pause failed");self.rec.set_tooltip_text(Some(&e.to_string()));return;}
            self.indicate(plan);
        }
    }
    fn indicate(&self,plan:&crate::record::Plan) {
        self.rec.set_label(if plan.paused() {"Ⅱ Paused"} else if plan.logs && plan.commands {"● REC + history"}
            else if plan.logs {"● REC"} else {"● History"});
        self.rec.set_tooltip_text(Some("Click to pause or resume output and command history"));
    }
    fn record(&self,args:&mut Vec<String>) {
        self.recording.take();
        self.rec.set_visible(false);
        let local=self.spec.icon=="local";
        if !local && !self.spec.remote.as_ref().is_some_and(|r|r.rdp.is_none()) {return;}
        let profile=self.spec.remote.as_ref().map(|r|r.profile.clone()).unwrap_or_default();
        let host=if local {std::env::var("USER").map(|u|format!("{u}@localhost")).unwrap_or_else(|_|"localhost".into())}
            else {self.spec.remote.as_ref().unwrap().target.clone()};
        let result=PREFS.with(|p|p.borrow().as_ref().map(|c|crate::journal::prepare(c,&profile,&self.spec.title,&host,local,args)));
        self.rec.set_visible(true);self.rec.set_sensitive(false);
        let plan=match result {
            Some(Ok(Some(plan)))=>plan,
            Some(Err(e))=>{self.rec.set_label("Log error");self.rec.set_tooltip_text(Some(&e));return;}
            _=>{self.rec.set_label("Recording off");self.rec.set_tooltip_text(None);return;}
        };
        self.indicate(&plan);
        self.rec.set_sensitive(true);
        self.recording.replace(Some(plan));
        crate::available::soon();
    }
    fn detect_local(&self) -> Option<Remote> {
        let pid=self.local_pid.get();
        if pid<=0 || self.state.get()!=State::Running {return None;}
        let current=crate::foreground::current(pid);
        if self.detected.borrow().as_ref()!=current.as_ref() {
            self.detected.replace(current.clone());
            let title=self.caption();
            self.label.set_text(&title);
            self.label.set_tooltip_text(Some(&title));
            if let Some(ws)=self.owner.upgrade(){ws.refresh_tab();}
        }
        current
    }

    // The title for tab and pane. A title that the user wrote stays as it is.
    fn caption(&self)->String {
        let mode=option("tab_proto").unwrap_or(0);
        if let Some(r)=self.detected.borrow().as_ref() {return crate::tab_nav::arrange(&crate::foreground::caption(r),mode);}
        let title=&self.spec.title;
        if self.spec.remote.as_ref().is_some_and(|r|&r.profile.title==title) {return title.clone();}
        crate::tab_nav::arrange(title,mode)
    }

    fn update_state(&self,state:State) {
        if state!=State::Running {
            self.local_pid.set(0);
            self.detected.take();
        }
        self.state.set(state);
        if let Some(strip)=&self.monitor {
            match state {State::Running=>strip.start(),State::Ended=>strip.ended(),State::Starting=>()}
        }
        if state==State::Ended {self.label.add_css_class("tf-ended");}
        else {self.label.remove_css_class("tf-ended");}
        if let Some(ws)=self.owner.upgrade() {ws.refresh_tab();}
    }

    fn show_end(self:&Rc<Self>,reason:&str) {
        self.term.feed(END_RESET.as_bytes());
        // VTE handles fed bytes later. Find the last line once it has switched
        // back from a full-screen program, whose cursor position is unrelated.
        let (me,generation,reason)=(Rc::downgrade(self),self.generation.get(),reason.to_owned());
        glib::timeout_add_local_once(std::time::Duration::from_millis(80),move || {
            let Some(p)=me.upgrade() else {return};
            if p.state.get()!=State::Ended || p.generation.get()!=generation {return;}
            let row=last_used_row(&p.term);
            let split=p.view.parent().is_some_and(|w|w.is::<gtk::Paned>());
            p.term.feed(end_message(&reason,split,p.term.column_count() as i64,row).as_bytes());
        });
    }

    fn ended(self:&Rc<Self>,reason:&str) {
        if self.state.get()!=State::Ended {
            self.show_end(reason);
            self.keys_after.set(Some(std::time::Instant::now()+KEY_PAUSE));
        }
        if let Some(d)=&self.embed {d.stop();}
        self.update_state(State::Ended);
        self.rec.set_visible(false);
        let text=format!("{} · {reason}",self.caption());
        self.label.set_text(&text);
        self.label.set_tooltip_text(Some(&text));
        self.retry.set_visible(true);
    }

    // Reconnect because the user asked for it. That allows a new retry.
    fn again(self:&Rc<Self>) {self.retried.set(false);self.spawn();}

    fn spawn(self:&Rc<Self>) {
        if self.state.get()!=State::Ended {return;}
        self.generation.set(self.generation.get()+1);
        self.update_state(State::Starting);
        self.retry.set_visible(false);
        if let Some(remote)=self.spec.remote.as_ref().filter(|r|!r.custom() && r.rdp.is_none() && !r.profile.ssh_start.is_empty()) {
            let cmd=&remote.profile.ssh_start;
            if cmd.len()>4096 || cmd.chars().any(char::is_control) {
                self.ended("Invalid startup command. Edit this profile first.");return;
            }
            let Some(parent)=self.view.root().and_then(|r|r.downcast::<gtk::Window>().ok()) else {
                self.ended("Reopen the connection to review its command.");return;
            };
            let dialog=gtk::AlertDialog::builder().message("Run this command on the SSH server?")
                .detail(format!("{}\n\n{cmd:?}\n\nOnly run commands you trust.",remote.target))
                .cancel_button(0).default_button(1).build();
            dialog.set_buttons(&["Cancel","Connect only","Connect and run"]);
            let me=Rc::downgrade(self);
            dialog.choose(Some(&parent),None::<&gio::Cancellable>,move |answer|{
                let Some(p)=me.upgrade() else {return};
                match answer {
                    Ok(1)=>p.spawn_checked(false),
                    Ok(2)=>p.spawn_checked(true),
                    _=>p.ended("Connection cancelled"),
                }
            });
            return;
        }
        self.spawn_checked(false);
    }

    fn spawn_checked(self:&Rc<Self>,run:bool) {
        if self.state.get()!=State::Starting {return;}
        self.label.set_text("Starting…");
        self.term.grab_focus();
        // The activating list row or closing modal can reclaim focus later
        // in this event. Only focus the active pane on the visible page.
        let weak=Rc::downgrade(self);
        glib::idle_add_local_once(move ||{
            if let Some(p)=weak.upgrade() {
                let active=p.owner.upgrade().and_then(|ws|ws.current.borrow().upgrade());
                if p.state.get()!=State::Ended && p.term.is_mapped() && active.is_some_and(|a|Rc::ptr_eq(&a,&p)) {
                    p.term.grab_focus();
                }
            }
        });
        // Decide now and not when the tab opened, so that a reconnect uses the
        // current choice.
        let mut args=self.spec.argv.clone();
        let mut env=self.spec.environment.clone();
        crate::me::refresh(&mut args,&mut env);
        let engine=self.spec.paint.map(|mode|paint(&mut args,mode));
        self.engine.set(engine);
        if let Some(path)=crate::engine::switch().filter(|_|engine==Some(Engine::Live)) {
            env.push(format!("{}={}",crate::engine::SWITCH,path.display()));
        }
        crate::engine::refresh();
        if run {
            let Some(remote)=self.spec.remote.as_ref() else {self.ended("Missing SSH profile");return;};
            if !add_remote_command(&mut args,&remote.profile.ssh_start) {
                self.ended("Cannot prepare the SSH command");return;
            }
        }
        if let Some(strip)=&self.monitor {strip.prepare(&mut args);}
        self.record(&mut args);
        if let Some(d)=&self.embed {
            if let Err(e)=d.start(&mut args){self.ended(&e.to_string());return;}
        }
        let argv: Vec<&str>=args.iter().map(String::as_str).collect();
        let me=Rc::downgrade(self);
        let env:Vec<&str>=env.iter().map(String::as_str).collect();
        self.term.spawn_async(vte4::PtyFlags::empty(),None,&argv,&env,
            glib::SpawnFlags::SEARCH_PATH,||{},-1,None::<&gio::Cancellable>,move |result| {
                let Some(p)=me.upgrade() else {
                    // The tab was closed while its program started.
                    if let Ok(pid)=result {hang_up(pid.0);}
                    return;
                };
                if let Ok(pid)=&result {p.child.set(pid.0);}
                if p.state.get()!=State::Starting {return;}
                match result {
                    Ok(pid) => {
                        if p.spec.icon=="local" {p.local_pid.set(pid.0);}
                        p.started.set(Some(std::time::Instant::now()));
                        p.update_state(State::Running);
                        p.nudge();
                        let title=p.caption();
                        p.label.set_text(&title);
                        p.label.set_tooltip_text(Some(&title));
                    }
                    Err(e)=>p.ended(&e.to_string()),
                }
            });
    }
}

// Only the interactive SSH client receives the command. No simulated
// keystrokes, so authentication prompts cannot consume the command.
fn add_remote_command(args:&mut Vec<String>,cmd:&str)->bool {
    let Some(pos)=args.iter().position(|v|v=="/usr/bin/ssh") else {return false};
    if cmd.is_empty() || cmd.len()>4096 || cmd.chars().any(char::is_control) {return false;}
    args.insert(pos+1,"-tt".into());
    args.push(format!("{cmd}\nexec \"${{SHELL:-/bin/sh}}\" -i"));
    true
}

#[test]
fn interactive_start_command(){
    let mut args=vec!["ct".to_owned(),"/usr/bin/ssh".into(),"--".into(),"lab".into()];
    assert!(add_remote_command(&mut args,"cd /tmp"));
    assert_eq!(args[2],"-tt");
    assert_eq!(args[4],"lab");
    assert!(args[5].starts_with("cd /tmp\nexec "));
    assert!(!add_remote_command(&mut args,"oops\nexit"));
}
struct Workspace {
    page:glib::WeakRef<gtk::Box>,
    leaves:RefCell<Vec<Rc<Leaf>>>,
    current:RefCell<std::rc::Weak<Leaf>>,
    left:Cell<Option<std::time::Instant>>,
}

// Programs that track focus, such as vim and tmux, redraw when a tab is left.
const LEAVE_PAUSE:std::time::Duration=std::time::Duration::from_millis(500);

// Replace a child in either the notebook page's root box or a nested split.
enum Slot { Root(gtk::Box), Start(gtk::Paned), End(gtk::Paned) }
impl Slot {
    fn of(child:&gtk::Widget) -> Option<Self> {
        let parent=child.parent()?;
        if let Some(split)=parent.downcast_ref::<gtk::Paned>() {
            if split.start_child().as_ref()==Some(child) {return Some(Self::Start(split.clone()));}
            if split.end_child().as_ref()==Some(child) {return Some(Self::End(split.clone()));}
            return None;
        }
        parent.downcast::<gtk::Box>().ok().map(Self::Root)
    }
    fn replace(&self,old:&gtk::Widget,new:&gtk::Widget) {
        match self {
            Self::Root(root)=>{root.remove(old);root.append(new);}
            Self::Start(parent)=>parent.set_start_child(Some(new)),
            Self::End(parent)=>parent.set_end_child(Some(new)),
        }
    }
}

impl Workspace {
    // The tab can move between windows. Always ask where it is now.
    fn book(&self)->Option<gtk::Notebook> {crate::detach::home(&self.page.upgrade()?)}

    fn title_label(&self)->Option<gtk::Label> {
        crate::tab_nav::title(&self.book()?,self.page.upgrade()?.upcast_ref())
    }

    // Mark output in a tab that is not on screen. Opening the tab clears it.
    fn activity(&self) {
        if self.page.upgrade().is_none_or(|p|p.is_mapped()) {return;}
        if self.left.get().is_some_and(|t|t.elapsed()<LEAVE_PAUSE) {return;}
        if !PREFS.with(|p|p.borrow().as_ref().is_some_and(|c|c.on("tab_activity"))) {return;}
        if let Some(label)=self.title_label() {label.add_css_class("tf-activity");}
    }

    fn select(&self,leaf:&Rc<Leaf>) {
        self.current.replace(Rc::downgrade(leaf));
        for other in self.leaves.borrow().iter() {
            other.marker.set_text(if Rc::ptr_eq(other,leaf) {"●"} else {"○"});
        }
        self.refresh_tab();
    }

    fn refresh_tab(&self) {
        crate::available::soon();
        let Some(leaf)=self.current.borrow().upgrade() else {return};
        let (Some(tabs),Some(page))=(self.book(),self.page.upgrade()) else {return};
        let Some(tab)=tabs.tab_label(&page) else {return};
        let detected=leaf.detected.borrow();
        let title=leaf.caption();
        set_tab_icon(&tab,detected.as_ref().map(ssh_icon).unwrap_or(leaf.spec.icon));
        let Some(label)=tab.first_child().and_then(|c|c.next_sibling()).and_then(|c|c.downcast::<gtk::Label>().ok()) else {return};
        let panes=self.leaves.borrow();
        let ended=panes.iter().filter(|p|p.state.get()==State::Ended).count();
        if ended == panes.len() { page.add_css_class("tf-all-ended"); }
        else { page.remove_css_class("tf-all-ended"); }
        label.remove_css_class("tf-ended");
        label.remove_css_class("tf-partial");
        label.set_text(&title);
        PREFS.with(|p|if let Some(c)=p.borrow().as_ref() {fit(&label,c);});
        let hint=if ended==0 {title.clone()}
            else if ended==panes.len() {
                label.add_css_class("tf-ended");
                format!("{} · Session ended",title)
            } else {
                label.add_css_class("tf-partial");
                format!("{} · {ended} of {} panes ended",title,panes.len())
            };
        label.set_tooltip_text(Some(&hint));
        crate::engine::refresh();
    }

    fn split(self:&Rc<Self>,p:&Rc<Leaf>,direction:Orientation,spec:Launch) {
        let Some(slot)=Slot::of(p.view.upcast_ref()) else {return};
        let next=Leaf::new(self,spec);
        if next.spec.zoom==p.spec.zoom {next.term.set_font_scale(p.term.font_scale());}
        let size=if direction==Horizontal {p.view.width()} else {p.view.height()};
        let split=gtk::Paned::new(direction);
        split.set_wide_handle(true);
        split.set_hexpand(true);
        split.set_vexpand(true);
        slot.replace(p.view.upcast_ref(),split.upcast_ref());
        split.set_start_child(Some(&p.view));
        split.set_end_child(Some(&next.view));
        if size>0 {split.set_position(size/2);}
        self.leaves.borrow_mut().push(next.clone());
        self.select(&next);
        next.spawn();
    }

    fn close(self:&Rc<Self>,p:&Rc<Leaf>) {
        let Some(tabs)=self.book() else {return};
        let Some(parent)=p.view.parent() else {return};
        if !parent.is::<gtk::Paned>() {
            if let Some(page)=self.page.upgrade() {
                crate::close_tab(&tabs,page.upcast_ref(),false);
            }
        } else if p.state.get()==State::Ended {
            self.remove_pane(p);
        } else {
            let (owner,leaf)=(Rc::downgrade(self),Rc::downgrade(p));
            crate::confirm_session_close(&tabs,&p.spec.title,"Close active pane?",
                "Closing this pane ends its active session. Other panes stay open.","Close pane",move || {
                    if let (Some(w),Some(p))=(owner.upgrade(),leaf.upgrade()) {w.remove_pane(&p);}
                });
        }
    }

    fn remove_pane(&self,p:&Rc<Leaf>) {
        let Some(parent)=p.view.parent() else {return};
        let Some(split)=parent.downcast_ref::<gtk::Paned>() else {return};
        let Some(slot)=Slot::of(split.upcast_ref()) else {return};
        let (Some(start),Some(end))=(split.start_child(),split.end_child()) else {return};
        let keep=if start==p.view.clone().upcast::<gtk::Widget>() {end} else {start};
        split.set_start_child(None::<&gtk::Widget>);
        split.set_end_child(None::<&gtk::Widget>);
        slot.replace(split.upcast_ref(),&keep);
        self.leaves.borrow_mut().retain(|x|!Rc::ptr_eq(x,p));
        let next=self.leaves.borrow().iter().find(|x| {
            x.view.clone().upcast::<gtk::Widget>()==keep || x.view.is_ancestor(&keep)
        }).cloned();
        if let Some(next)=next {self.select(&next);next.term.grab_focus();}
    }

    // Whether an action of the current pane has something to do.
    fn can(&self,id:&str)->bool {
        let Some(p)=self.current.borrow().upgrade() else {return false};
        match id {
            "reconnect"=>p.state.get()==State::Ended,
            "pause-log"=>p.state.get()==State::Running && p.recording.borrow().is_some(),
            "current-log"=>p.recording.borrow().as_ref().is_some_and(|plan|plan.logs),
            _=>true,
        }
    }

    fn act(self:&Rc<Self>,id:&str, param:Option<&glib::Variant>) {
        let active=self.current.borrow().upgrade();
        let Some(p)=active else {return};
        match id {
            "focus-tab"=>{
                if let Some(d)=p.embed.as_ref().filter(|d|d.area.is_mapped()){d.area.grab_focus();}
                else {p.term.grab_focus();}
            }
            "right" | "below"=>self.split(&p,if id=="right" {Horizontal} else {Vertical},p.spec.again()),
            "other" => {
                let Some((title,target,port,below,key,independent,jump,encoded,id))=param.and_then(|v|v.get::<Other>()) else {return};
                if let Ok(mut r)=Remote::parse(&target,&port) {
                    let Ok(profile)=crate::session::Profile::decode(&encoded) else {return};
                    r.profile=profile;
                    r.key=key; r.independent=independent;
                    if r.set_jump(&jump).is_err() {return;}
                    self.split(&p,if below {Vertical} else {Horizontal},
                        Launch{remote:Some(r.clone()),icon:ssh_icon(&r),zoom:Key::new(id,Some(&r)),retry:r.profile.retry,title:r.profile.caption(&format!("SSH · {title}")).to_owned(),argv:r.command(false),paint:Some(r.profile.highlight),environment:crate::auth::environment(&r)});
                }
            }
            "sftp"=>if let Some(tabs)=self.book() {
                let Some(win)=tabs.root().and_then(|root|root.downcast::<gtk::ApplicationWindow>().ok()) else {return};
                let visible=p.detected.borrow().clone();
                if let Some(remote)=p.detect_local() {
                    // A change since the last visible title needs confirmation.
                    if visible.as_ref()==Some(&remote) {
                        crate::files::open(&tabs,&remote.title(),&remote);
                    } else {
                        crate::files::confirm_host(&win,&tabs,&remote,&remote.title());
                    }
                } else if let Some(remote)=sftp_target(p.state.get(),p.spec.remote.as_ref()) {
                    crate::files::confirm_host(&win,&tabs,remote,&remote.title());
                } else if !crate::files::ask_selected(&win,&tabs) {
                    let _=gtk::prelude::WidgetExt::activate_action(&win,"win.sftp-other",None);
                }
            },
            "clone-session"=>if let Some(tabs)=self.book() {
                launch(&tabs,p.spec.again());
            },
            "reconnect"=>p.again(),
            "close-pane"=>self.close(&p),
            "pause-log"=>p.pause(),
            "current-log"=>if let (Some(tabs),Some(plan))=(self.book(),p.recording.borrow().as_ref()) {
                if let Some(dir)=plan.base.parent().and_then(|f|f.parent()) {
                    crate::journal::show(&tabs,dir.to_owned(),false,plan.base.to_string_lossy().into_owned());
                }
            },
            "insert"=>if let Some(s)=param.and_then(|v|v.get::<String>()) {
                if p.state.get()==State::Running && !s.chars().any(char::is_control) {p.term.paste_text(&s);}
            },
            "copy"=>p.term.copy_clipboard_format(vte4::Format::Text),
            "paste"=>p.term.paste_clipboard(),
            "larger"=>p.zoom(10),
            "smaller"=>p.zoom(-10),
            "reset"=>p.zoom(0),
            _=>(),
        }
    }
}

// The selected sidebar row is unrelated to the active terminal. Preserve
// the precise launch configuration, including Quick Connect and split routes.
fn sftp_target(state:State, remote:Option<&Remote>) -> Option<&Remote> {
    remote.filter(|r|state!=State::Ended && r.rdp.is_none() && !r.custom())
}

type Other=(String,String,String,bool,String,bool,String,String,i64);

pub fn open_retry(tabs:&gtk::Notebook,title:&str,command:Vec<String>,retry:bool,zoom:Key,icon:&'static str,remote:Option<Remote>) {
    let environment=remote.as_ref().map(crate::auth::environment).unwrap_or_default();
    launch(tabs,Launch{remote,icon,zoom,retry,title:title.into(),argv:command,paint:None,environment});
}

pub fn ssh(tabs:&gtk::Notebook,title:&str,r:&Remote,id:i64) {
    launch(tabs,Launch{remote:Some(r.clone()),icon:ssh_icon(r),zoom:Key::new(id,Some(r)),retry:r.profile.retry,title:r.profile.caption(title).to_owned(),argv:r.command(false),paint:Some(r.profile.highlight),environment:crate::auth::environment(r)});
}

fn launch(tabs:&gtk::Notebook,spec:Launch) {
    let title=spec.title.clone();
    let page=gtk::Box::new(Vertical,0);
    page.add_css_class("termforge-terminal");
    let ws=Rc::new(Workspace{page:page.downgrade(),
        leaves:RefCell::default(),current:RefCell::default(),left:Cell::new(None)});
    let me=Rc::downgrade(&ws);
    page.connect_map(move |_|if let Some(label)=me.upgrade().and_then(|w|w.title_label()) {
        label.remove_css_class("tf-activity");
    });
    let me=Rc::downgrade(&ws);
    page.connect_unmap(move |_|if let Some(w)=me.upgrade() {w.left.set(Some(std::time::Instant::now()));});
    let first=Leaf::new(&ws,spec);
    ws.leaves.borrow_mut().push(first.clone());
    page.append(&first.view);
    let group=gio::SimpleActionGroup::new();
    for id in ["sftp","focus-tab","right","below","other","clone-session","reconnect","close-pane",
               "copy","paste","larger","smaller","reset","pause-log","current-log","insert"] {
        let action=if id=="other" {
            gio::SimpleAction::new(id,Some(Other::static_variant_type().as_ref()))
        } else if id=="insert" {gio::SimpleAction::new(id,Some(String::static_variant_type().as_ref()))}
        else {gio::SimpleAction::new(id,None)};
        let owner=Rc::downgrade(&ws);
        action.connect_activate(move |_,param|if let Some(w)=owner.upgrade() {w.act(id,param);});
        group.add_action(&action);
    }
    page.insert_action_group("session",Some(&group));
    // Child widgets keep the action group alive after the page. Were it the
    // owner, closed tabs would keep their terminal and its program running.
    crate::keep(&page,ws.clone());
    let me=Rc::downgrade(&ws);
    crate::available::provide(&page,move |id|me.upgrade().is_some_and(|w|w.can(id)));
    add_tab(tabs,&page,&title);
    ws.select(&first);
    first.spawn();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sftp_uses_only_the_live_ssh_pane() {
        let mut r=Remote::parse("me@second","2222").unwrap();
        r.set_jump("ops@jump:2200").unwrap();
        r.profile.identity="/tmp/test-key".into();
        assert_eq!(sftp_target(State::Running,Some(&r)),Some(&r));
        assert_eq!(sftp_target(State::Starting,Some(&r)),Some(&r));
        assert!(sftp_target(State::Ended,Some(&r)).is_none());
        assert!(sftp_target(State::Running,None).is_none());
        assert!(sftp_target(State::Running,Some(&Remote::local_profile())).is_none());
        r.rdp=Some("test".into());
        assert!(sftp_target(State::Running,Some(&r)).is_none());
    }

    #[test]
    fn selected_host_action_round_trip() {
        let input:Other=("Test host".into(),"demo@lab".into(),"2222".into(),true,String::new(),false,String::new(),"{}".into(),1);
        let value=input.to_variant();
        let other=value.get::<Other>().unwrap();
        assert_eq!(other,input);
        let parsed=Remote::parse(&other.1,&other.2).unwrap();
        assert_eq!(parsed.command(false),["/usr/bin/ssh","-p","2222","--","demo@lab"]);
    }

    #[test]
    #[ignore = "Needs a GTK display"]
    fn nested_split_slots() {
        gtk::init().unwrap();
        let page=gtk::Box::new(Vertical,0);
        let a=gtk::Box::new(Vertical,0);
        page.append(&a);
        let split=gtk::Paned::new(Horizontal);
        Slot::of(a.upcast_ref()).unwrap().replace(a.upcast_ref(),split.upcast_ref());
        split.set_start_child(Some(&a));
        let b=gtk::Box::new(Vertical,0);
        split.set_end_child(Some(&b));
        let nested=gtk::Paned::new(Vertical);
        Slot::of(b.upcast_ref()).unwrap().replace(b.upcast_ref(),nested.upcast_ref());
        nested.set_start_child(Some(&b));
        assert_eq!(split.end_child(),Some(nested.clone().upcast::<gtk::Widget>()));
        nested.set_start_child(None::<&gtk::Widget>);
        Slot::of(nested.upcast_ref()).unwrap().replace(nested.upcast_ref(),b.upcast_ref());
        assert_eq!(split.end_child(),Some(b.upcast::<gtk::Widget>()));
        assert_eq!(split.start_child(),Some(a.upcast::<gtk::Widget>()));
    }
}
// Only wrap local shells and dedicated SSH launches. Generic commands, SFTP,
// FreeRDP and the askpass executable never go through the colour filter.
thread_local! {
    static LEAVES:RefCell<Vec<std::rc::Weak<Leaf>>>=const {RefCell::new(Vec::new())};
}
impl Leaf {
    // 0 resets to 100%.
    fn zoom(&self,change:i32) {
        let old=(self.term.font_scale()*100.).round() as i32;
        let value=if change==0 {100} else {(old+change).clamp(50,300)};
        if value==old && change!=0 {return;}
        self.term.set_font_scale(value as f64/100.);
        self.spec.zoom.save(value);
    }
    fn active_engine(&self)->Option<Engine> {self.engine.get().filter(|_|self.state.get()!=State::Ended)}
}
// The switch for highlighting has changed. The signal for a new window size makes a
// session read it. All other programs only look at their size, or ignore it.
pub fn nudge() {for p in leaves() {p.nudge();}}
fn leaves()->Vec<Rc<Leaf>> {LEAVES.with(|l|l.borrow().iter().filter_map(|w|w.upgrade()).collect())}
// The highlighters of all open sessions.
pub fn engines()->Vec<Engine> {leaves().iter().filter_map(|p|p.active_engine()).collect()}
// The highlighter of the current pane in a tab, and whether the connection sets it.
pub fn engine_of(page:&gtk::Widget)->Option<(Engine,bool)> {
    let ws=leaves().iter().filter_map(|p|p.owner.upgrade()).find(|w|w.page.upgrade().is_some_and(|p|p.upcast_ref::<gtk::Widget>()==page))?;
    let leaf=ws.current.borrow().upgrade()?;
    Some((leaf.active_engine()?,leaf.spec.paint!=Some(0)))
}

fn find_ct()->Option<String> {
    use std::{env,path::PathBuf,os::unix::fs::PermissionsExt};
    let mut paths=Vec::new();
    if let Some(path)=env::var_os("TERMFORGE_CT") {
        paths.push(PathBuf::from(path));
    } else {
        if let Some(home)=env::var_os("HOME") {paths.push(PathBuf::from(home).join(".local/bin/ct"));}
        paths.extend([PathBuf::from("/usr/local/bin/ct"),PathBuf::from("/usr/bin/ct")]);
    }
    {
        paths.into_iter().find(|p|p.is_absolute() && p.is_file() &&
            p.metadata().is_ok_and(|m|m.permissions().mode() & 0o111 != 0))
            .and_then(|p|p.into_os_string().into_string().ok())
    }
}

// Keep the interpreter from pip's ct entry point, including virtualenv paths.
// Custom launchers and non-Python executables keep their original behaviour.
fn ct_python(header:&str)->Option<&str> {
    let line=header.lines().next()?.strip_prefix("#!")?.trim();
    if !header.contains("from chromaterm.__main__ import main") {return None;}
    if !line.starts_with('/') || line.chars().any(char::is_whitespace) {return None;}
    let suffix=std::path::Path::new(line).file_name()?.to_str()?.strip_prefix("python")?;
    if suffix.chars().all(|c|c.is_ascii_digit() || c=='.') {Some(line)} else {None}
}

fn with_ct(mut command:Vec<String>,ct:String)->Vec<String> {
    use std::io::Read;
    {
        let mut header=String::new();
        if let Ok(file)=std::fs::File::open(&ct) {
            let _=file.take(4096).read_to_string(&mut header);
        }
        if let Some(python)=ct_python(&header) {
            let mut args=vec![python.to_owned(),"-P".into(),"-c".into(),include_str!("ct.py").into()];
            args.append(&mut command);
            command=args;
        } else {
            command.insert(0,ct.clone());
        }
    }
    command
}

#[test]
fn ct_interpreter_selection() {
    assert_eq!(ct_python("#!/home/demo/.venv/bin/python3.15\nfrom chromaterm.__main__ import main\n"),Some("/home/demo/.venv/bin/python3.15"));
    assert_eq!(ct_python("#!/usr/bin/python3\nprint('custom')"),None);
    assert_eq!(ct_python("#!/bin/sh\nfrom chromaterm.__main__ import main"),None);
}

pub fn chromaterm_installed()->bool {find_ct().is_some()}
// The engine in Preferences. Rust replaces a missing ChromaTerm.
pub fn preferred_engine()->Choice {
    let rust=PREFS.with(|p|p.borrow().as_ref().is_some_and(|c|c.get("engine")==1));
    if rust || !chromaterm_installed() {Choice::Rust} else {Choice::ChromaTerm}
}

// 0 follows the toolbar. A connection can also ask for 1 ChromaTerm, 2 Rust or 3 none.
fn paint(command:&mut Vec<String>,mode:u32)->Engine {
    let choice=match mode {1=>Choice::ChromaTerm,2=>Choice::Rust,3=>Choice::Off,_=>engine::choice()};
    if choice==Choice::Off {return Engine::Plain;}
    if choice==Choice::ChromaTerm {
        if let Some(ct)=find_ct() {*command=with_ct(std::mem::take(command),ct);return Engine::ChromaTerm;}
    }
    let Some(exe)=crate::me::program() else {return Engine::Plain};
    command.splice(0..0,[exe,crate::relay::FLAG.to_owned()]);
    if mode==0 && engine::switch().is_some() {Engine::Live} else {Engine::Rust}
}

pub fn local(tabs:&gtk::Notebook) {saved_local(tabs,0,"Local",&crate::session::Profile::default());}
pub fn saved_local(tabs:&gtk::Notebook,id:i64,title:&str,profile:&crate::session::Profile) {
    let args=PREFS.with(|p|{
        let c=p.borrow();
        let mut args=vec![preferred_shell(c.as_ref().map(|s|s.get("shell")).unwrap_or(0))];
        if c.as_ref().is_some_and(|s|s.on("login_shell")) {args.push("-l".into());}
        args
    });
    let mut r=Remote::local_profile();
    r.profile=profile.clone();
    r.profile.monitor_disabled=true;
    launch(tabs,Launch{icon:"local",zoom:Key::new(id,None),retry:false,title:title.into(),argv:args,paint:Some(0),
        environment:crate::auth::environment(&r),remote:Some(r)});
}

#[test]
fn colorizer_keeps_argument_boundaries() {
    let args=vec!["/usr/bin/ssh".to_owned(),"-J".into(),"gw".into(),"--".into(),"me@server".into()];
    let mut out=args.clone();
    assert_eq!(paint(&mut out,2),Engine::Rust);
    assert_eq!(out[1],crate::relay::FLAG);
    assert_eq!(&out[2..],args.as_slice());
    engine::set(Choice::Off);
    let mut out=args.clone();
    assert_eq!(paint(&mut out,0),Engine::Plain);
    assert_eq!(out,args);
    assert_eq!(paint(&mut out,3),Engine::Plain);
    assert_eq!(out,args);
}

thread_local! {
    static PREFS:RefCell<Option<crate::prefs::Settings>>=const {RefCell::new(None)};
    static LIVE:RefCell<Vec<glib::WeakRef<vte4::Terminal>>>=const {RefCell::new(Vec::new())};
}

fn style(t:&vte4::Terminal,c:&crate::prefs::Settings) {
    use gtk::gdk::RGBA;
    let (bg,fg)=match c.get("palette") {
        4=>(c.1.color("background"),c.1.color("foreground")),
        1=>(RGBA::new(0.,0.,0.,1.),RGBA::new(0.93,0.93,0.93,1.)),
        2=>(RGBA::new(1.,1.,1.,1.),RGBA::new(0.1,0.12,0.15,1.)),
        3=>(RGBA::new(0.,0.,0.,1.),RGBA::new(0.3,1.,0.46,1.)),
        _=>(RGBA::new(0.055,0.075,0.11,1.),RGBA::new(0.88,0.91,0.96,1.))
    };
    t.set_color_background(&bg);
    t.set_color_foreground(&fg);
    t.set_scrollback_lines(c.get("scrollback") as _);
    t.set_audible_bell(c.on("bell"));
    t.set_bold_is_bright(c.on("bold"));
    t.set_scroll_on_keystroke(c.on("scrollkey"));
    t.set_scroll_on_output(c.on("scrollout"));
    let scale=t.font_scale();
    t.set_font(c.1.font("terminal").as_ref());
    t.set_font_scale(scale);
}

fn register(t:&vte4::Terminal) {
    t.connect_selection_changed(|term|{
        if term.has_selection() && PREFS.with(|p|p.borrow().as_ref().is_some_and(|c|c.on("copy_select"))) {
            term.copy_clipboard_format(vte4::Format::Text);
        }
    });
    PREFS.with(|p|if let Some(c)=p.borrow().as_ref(){style(t,c);});
    LIVE.with(|v|{
        let mut live=v.borrow_mut();
        live.retain(|w|w.upgrade().is_some());
        live.push(t.downgrade());
    });
}
pub fn configure(c:&crate::prefs::Settings) {
    PREFS.with(|p|{p.replace(Some(c.clone()));});
    for p in leaves() {
        if p.state.get()==State::Running {
            let title=p.caption();
            p.label.set_text(&title);
            p.label.set_tooltip_text(Some(&title));
        }
        if let Some(ws)=p.owner.upgrade() {ws.refresh_tab();}
    }
    LIVE.with(|v|for w in v.borrow().iter() {if let Some(t)=w.upgrade(){style(&t,c);}});
}
pub fn preferred_shell(index:i32)->String {
    match index {1=>"/bin/bash".into(),2=>"/usr/bin/zsh".into(),3=>"/usr/bin/fish".into(),_=>crate::session::shell()}
}
fn ssh_icon(r:&Remote)->&'static str {
    if r.jump.is_empty() {"network-server-symbolic"} else {"network-transmit-receive-symbolic"}
}

fn set_tab_icon(tab:&gtk::Widget,symbol:&str) {
    let Some(slot)=tab.first_child().and_then(|w|w.downcast::<gtk::Box>().ok()) else {return};
    slot.set_widget_name(symbol);
    if let Some(old)=slot.first_child() {slot.remove(&old);}
    slot.append(&tab_image(symbol));
}

pub fn option(key:&str)->Option<i32> {PREFS.with(|p|p.borrow().as_ref().map(|s|s.get(key)))}

pub fn tab_image(symbol:&str)->gtk::Widget {
    let icon=crate::icons::connection(symbol,option("icon_style")==Some(1),option("icon_kind").unwrap_or(0));
    if let Some(img)=icon.downcast_ref::<gtk::Image>() {img.set_pixel_size(16);}
    icon
}

// Give a tab the fixed width, or the width of its title. Tabs that do not fit
// scroll, so only very long titles are cut.
const LONGEST:i32=60;
fn fit(label:&gtk::Label,c:&crate::prefs::Settings) {
    let own=c.on("tab_fit");
    if own && label.text().chars().count()<=LONGEST as usize {
        label.set_ellipsize(gtk::pango::EllipsizeMode::None);
        label.set_width_chars(-1);
        label.set_max_width_chars(-1);
        return;
    }
    let width=if own {LONGEST} else {c.get("tab_width")};
    label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
    label.set_width_chars(width);
    label.set_max_width_chars(width);
}

pub fn tab_style(tabs:&gtk::Notebook) {
    PREFS.with(|p|{
        let settings=p.borrow();
        let Some(c)=settings.as_ref() else {return};
        let count=tabs.n_pages();
        let visible=!c.on("hide_single") || count>1 || crate::detach::detached(tabs);
        for i in 0..count {
            let Some(page)=tabs.nth_page(Some(i)) else {continue};
            let Some(header)=tabs.tab_label(&page) else {continue};
            let Some(slot)=header.first_child() else {continue};
            set_tab_icon(&header,slot.widget_name().as_str());
            if let Some(label)=slot.next_sibling().and_then(|w|w.downcast::<gtk::Label>().ok()) {
                c.1.label(&label,"tabs",None);
                // Terminals write their own titles. This one belongs to a file tab.
                if !page.has_css_class("termforge-terminal") && !page.has_css_class("termforge-web") {
                    let title=crate::tab_nav::arrange(&label.widget_name(),c.get("tab_proto"));
                    label.set_text(&title);
                    label.set_tooltip_text(Some(&title));
                }
                fit(&label,c);
                if !c.on("tab_activity") {label.remove_css_class("tf-activity");}
            }
        }
        // Tabs at the side are a list already.
        let side=c.get("tab_pos")>1;
        if let Some(shelf)=crate::shelf::of(tabs) {
            shelf.configure(if side {0} else {c.get("tab_lines")},visible,c.get("tab_pos")==1);
        } else {tabs.set_show_tabs(visible);}
    });
}

#[test]
fn retry_only_after_a_lost_connection() {
    let exit=|code:i32|code<<8;
    for (status,ssh,expected) in [(exit(255),true,true),(9,true,true),(exit(0),true,false),(exit(1),true,false),(exit(130),true,false),
        (exit(1),false,true),(exit(131),false,true),(9,false,true),(exit(0),false,false),(exit(2),false,false),(exit(5),false,false),(exit(12),false,false)] {
        assert_eq!(dropped(status,ssh),expected,"{status} {ssh}");
    }
    let s=|n|Some(std::time::Duration::from_secs(n));
    assert!(may_retry(false,None) && may_retry(false,s(1)) && may_retry(true,s(300)));
    assert!(!may_retry(true,None) && !may_retry(true,s(130)));
}
