use crate::{Ui,files,padded,terminal,tray};
use gtk::{glib,prelude::*,Orientation::{Horizontal,Vertical}};
use std::{cell::{Cell,RefCell},rc::Rc,collections::BTreeMap,time::Duration};

#[derive(Clone,Copy)]
enum Kind { Check, Choice(&'static [&'static str]), Number(i32,i32,i32) }
use Kind::*;
type Field=(&'static str,&'static str,i32,Kind);
const BEHAVIOUR:&[Field]=&[
    ("startup","At startup",2,Choice(&["Standard size","Remember last size","Maximized"])),
    ("tray","Show system tray icon",1,Check),
    ("minimize_to_taskbar","Minimize to taskbar instead of hiding on tray click",0,Check),
    ("tray_close","Hide to tray instead of closing",0,Check),
    ("tray_start","Start hidden in the system tray",0,Check),
    ("confirm","Confirm exit when tabs are open",1,Check),
    ("single","Open connections with a single click",0,Check),
    ("collapsed","Always start with all folders collapsed (overrides saved layout)",0,Check),
    ("tab_previous","Ctrl+Tab switches to the last used tab",1,Check),
    ("tab_number","Alt+1 to Alt+0 selects tabs 1 to 10",1,Check),
];
const LOOK:&[Field]=&[
    ("start_tree","Start in",0,Choice(&["Connections","Favourites","History"])),
    ("right","Connections panel",0,Choice(&["Left","Right"])),
    ("tab_pos","Terminal tabs",0,Choice(&["Top","Bottom","Left","Right"])),
    ("theme","Appearance",0,Choice(&["System","Light","Dark"])),
    ("plain_tint","Standard connection colour",0,Choice(&["Theme","Foreground","Background"])),
    ("saved_tint","Saved password colour",0,Choice(&["Theme","Foreground","Background"])),
    ("icon_style","Connection, toolbar and SFTP icons",1,Choice(&["Monochrome","Colourful"])),
    ("icon_kind","Protocol icons in the list and in tabs",0,Choice(&["Pictures","Text · monochrome","Text · colourful"])),
    ("tab_lines","Lines of tabs · for tabs at the top or bottom",0,Choice(&["One line","Up to 2 lines","Up to 3 lines","As many as needed"])),
    ("tab_proto","Protocol in tab titles, such as SSH",0,Choice(&["Before the name","After the name","Hidden"])),
    ("tab_fit","Tab width",0,Choice(&["Fixed","Fits the title"])),
    ("tip_size","Connection pop-up",1,Choice(&["Short","Normal","All details"])),
    ("tree_title","Show tree title",1,Check),
    ("tree_lines","Show tree guides",0,Check),
    ("overlay","Overlay scrolling in connection list",1,Check),
    ("statistics","Show connection and tab counts",1,Check),
    ("copy_select","Copy terminal selection to clipboard",0,Check),
    ("mono_tray","Monochrome tray icon",0,Check),
    ("hide_panel","Hide connections on terminal open",0,Check),
    ("hide_tools","Hide toolbar on terminal open",0,Check),
    ("menubar","Show menu bar",1,Check),
    ("toolbar","Show main toolbar",1,Check),
    ("bottom","Place toolbar at the bottom",0,Check),
    ("status","Show status bar",1,Check),
    ("panel","Show Connections panel",1,Check),
    ("autohide","Auto-hide Connections panel · show it at the window edge",0,Check),
    ("tab_activity","Colour tab names on new output",1,Check),
    ("compact","Compact connection rows",0,Check),
    ("tips","Show connection pop-ups",1,Check),
    ("show_details","Show selected connection details below the list",1,Check),
    ("panel_top","Move connection actions to the top",0,Check),
];
const ADVANCED:&[Field]=&[
    ("history_limit","Recent entries this run",30,Number(0,200,5)),
    ("tab_width","Tab title width in characters · for fixed tab width",18,Number(8,40,1)),
    ("tab_rows","Rows in the list of open tabs",12,Number(5,40,1)),
    ("sidebar","Connections panel width in pixels",265,Number(220,700,5)),
    ("hide_single","Hide tab bar for one tab",0,Check),
];
const TERM:&[Field]=&[
    ("palette","Terminal colours",0,Choice(&["TermForge midnight","Black and white","Light","Green on black","Custom"])),
    ("scrollback","Scrollback lines",10000,Number(100,500000,100)),
    ("bell","Audible bell",0,Check),
    ("bold","Use bright colours for bold text",1,Check),
    ("scrollkey","Scroll to bottom on keystroke",1,Check),
    ("scrollout","Follow new output automatically",0,Check),
    ("highlight_on","Highlight SSH and local terminals",1,Check),
    ("engine","Highlighting engine",0,Choice(&["ChromaTerm (Rust if not installed)","Native Rust · same rules, faster"])),
];
const SHELL:&[Field]=&[
    ("autolocal","Open a local shell at startup",1,Check),
    ("shell","Local shell",0,Choice(&["System default","Bash","Zsh","Fish"])),
    ("login_shell","Use a login shell",0,Check),
];
const NETWORK:&[Field]=&[
    ("timeout","SSH connect timeout in seconds · 0 inherits",0,Number(0,300,5)),
    ("alive","SSH keepalive interval in seconds · 0 inherits",0,Number(0,600,5)),
    ("independent","Disable SSH connection sharing globally",0,Check),
    ("sftp_timeout","SFTP connect timeout in seconds",15,Number(1,300,1)),
    ("sftp_alive","SFTP keepalive interval in seconds",15,Number(1,600,1)),
];
const LOGS:&[Field]=&[
    ("session_log","Record session output",1,Check),
    ("command_history","Record dated command history",1,Check),
    ("log_local","Include local shells",1,Check),
    ("log_stamps","Timestamp transcript lines",1,Check),
    ("log_ansi","Preserve ANSI colour codes in files",0,Check),
    ("log_compress","Compress inactive files after 7 days",1,Check),
    ("log_days","Retention in days · 0 keeps files indefinitely",90,Number(0,3650,1)),
];
const GROUPS:&[(&str,&[Field])]=&[
    ("Behaviour",BEHAVIOUR),("Look and Feel",LOOK),("Advanced",ADVANCED),
    ("Terminal Options",TERM),("Local Shell Options",SHELL),("Network Settings",NETWORK),("Session Logging",LOGS)
];

fn bounded(n:i32,k:Kind)->i32 {
    match k {Check=>n.clamp(0,1),Choice(values)=>n.clamp(0,values.len() as i32-1),Number(a,b,_)=>n.clamp(a,b)}
}
#[derive(Clone)]
pub struct Settings(BTreeMap<&'static str,i32>,pub crate::appearance::Style);
impl Settings {
    pub fn load(ui:&Ui)->Self {
        let mut saved=BTreeMap::new();
        if let Ok(mut statement)=ui.db.prepare("SELECT key,value FROM preferences") {
            if let Ok(rows)=statement.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i32>(1)?))) {
                saved.extend(rows.flatten());
            };
        }
        let mut values=BTreeMap::new();
        for &(_,fields) in GROUPS {
            for &(key,_,default,kind) in fields {
                let v=saved.get(key).copied().unwrap_or(default);
                values.insert(key,bounded(v,kind));
            }
        }
        Self(values,crate::appearance::Style::load(&ui.db))
    }
    pub fn get(&self,key:&str)->i32 {self.0[key]}
    pub fn on(&self,key:&str)->bool {self.get(key)!=0}
    fn save(&self,ui:&Ui,shortcuts:&[(&str,String,&str)])->rusqlite::Result<()> {
        let tx=ui.db.unchecked_transaction()?;
        for (&key,&value) in &self.0 {
            tx.execute("INSERT OR REPLACE INTO preferences(key,value) VALUES(?1,?2)",rusqlite::params![key,value])?;
        }
        self.1.save(&tx)?;
        for (id,key,default) in shortcuts {
            // Store no empty keys for the actions that have none by default.
            if key.is_empty() && default.is_empty() {tx.execute("DELETE FROM shortcuts WHERE action=?1",[id])?;continue;}
            tx.execute("INSERT OR REPLACE INTO shortcuts VALUES(?1,?2)",rusqlite::params![id,key])?;
        }
        tx.commit()
    }
}

// Menu, action, text and default keys.
pub type Shortcut=(&'static str,&'static str,&'static str,&'static str);
pub struct Desktop {
    pub ui:Rc<Ui>,pub pane:gtk::Paned,pub side:gtk::Box,pub manage:gtk::Box,
    pub strip:gtk::ScrolledWindow,pub status:gtk::Box,pub drawer:Rc<crate::drawer::Drawer>,
    shortcuts:Vec<Shortcut>,
    service:RefCell<Option<tray::Service>>,starting:Cell<bool>,asking:Cell<bool>,guarding:Cell<bool>,
    minimized:Cell<bool>,mono:Cell<bool>,
    // The last saved choices for the toolbar and the panel.
    bars:Cell<(bool,bool)>,
    prefs_window:glib::WeakRef<gtk::Window>,
}
// The saved shortcut of an action, or its default. A default that is new in this
// version gives way if another action already has the same keys.
pub fn shortcut(db:&rusqlite::Connection,id:&str,default:&str)->String {
    let saved=db.query_row("SELECT accelerator FROM shortcuts WHERE action=?1",[id],|r|r.get::<_,String>(0)).ok();
    if let Some(key)=saved.filter(|k|k.is_empty() || crate::tab_nav::usable(k)) {return key;}
    let keys=|text:&str|gtk::accelerator_parse(text).map(|(k,m)|(k.to_lower(),m));
    let others=db.prepare("SELECT accelerator FROM shortcuts WHERE action<>?1")
        .and_then(|mut q|q.query_map([id],|r|r.get::<_,String>(0))?.collect::<Result<Vec<_>,_>>()).unwrap_or_default();
    if others.iter().any(|k|!k.is_empty() && keys(k)==keys(default)) {String::new()} else {default.to_owned()}
}

thread_local! {
    static DESKTOP:RefCell<std::rc::Weak<Desktop>>=const {RefCell::new(std::rc::Weak::new())};
}
pub fn tray_event() {
    let Some(d)=DESKTOP.with(|d|d.borrow().upgrade()) else {return};
    let window=d.ui.window.upgrade();
    if let Some(w)=window {d.poll(&w);}
}

impl Desktop {
    pub fn new(ui:Rc<Ui>,pane:&gtk::Paned,side:&gtk::Box,manage:&gtk::Box,strip:&gtk::ScrolledWindow,
               status:&gtk::Box,drawer:Rc<crate::drawer::Drawer>,shortcuts:Vec<Shortcut>)->Rc<Self> {
        Rc::new(Self{ui,pane:pane.clone(),side:side.clone(),manage:manage.clone(),strip:strip.clone(),
            status:status.clone(),drawer,shortcuts,
            service:RefCell::new(None),starting:Cell::new(false),asking:Cell::new(false),guarding:Cell::new(false),
            minimized:Cell::new(false),mono:Cell::new(false),bars:Cell::default(),prefs_window:glib::WeakRef::new()})
    }
    fn active(&self)->bool {
        self.service.borrow().as_ref().is_some_and(|s|s.online && !s.closed())
    }
    fn setup_tray(self:&Rc<Self>,startup:bool) {
        let config=Settings::load(&self.ui);
        if !config.on("tray") {
            self.service.borrow_mut().take();
            return;
        }
        let mono=config.on("mono_tray");
        if self.starting.get() {return;}
        if self.mono.replace(mono)!=mono {self.service.borrow_mut().take();}
        if self.service.borrow().is_some() || self.starting.replace(true) {return;}
        let weak=Rc::downgrade(self);
        files::worker(move ||tray::Service::start(mono),move |result| {
            let Some(d)=weak.upgrade() else {return};
            d.starting.set(false);
            let config=Settings::load(&d.ui);
            if !config.on("tray") {return;}
            if config.on("mono_tray")!=mono {drop(result);d.setup_tray(false);return;}
            match result {
                Ok(s)=>{
                    d.service.replace(Some(s));
                    if startup && config.on("tray_start") && d.active() {
                        if let Some(w)=d.ui.window.upgrade() {w.set_visible(false);d.guard();}
                    }
                    // Events that came before the service was in its place.
                    tray_event();
                }
                Err(e)=>d.ui.note.set_text(&e),
            }
        });
    }
    // Without a window and without a tray icon there would be no way back. The icon
    // says when it goes, but not if its helper ends for another reason.
    fn guard(self:&Rc<Self>) {
        if self.guarding.replace(true) {return;}
        let weak=Rc::downgrade(self);
        glib::timeout_add_seconds_local(5,move ||{
            let Some(d)=weak.upgrade() else {return glib::ControlFlow::Break};
            let Some(w)=d.ui.window.upgrade().filter(|w|!w.is_visible()) else {d.guarding.set(false);return glib::ControlFlow::Break};
            d.poll(&w);
            glib::ControlFlow::Continue
        });
    }
    fn stow(self:&Rc<Self>,w:&gtk::ApplicationWindow) {
        if Settings::load(&self.ui).on("minimize_to_taskbar") {
            self.minimized.set(true);
            w.minimize();
        } else {
            if !w.is_maximized() && !w.is_fullscreen() && w.width()>0 && w.height()>0 {
                w.set_default_size(w.width(),w.height());
            }
            w.set_visible(false);
            self.guard();
        }
    }
    fn restore(&self,w:&gtk::ApplicationWindow) {
        self.minimized.set(false);
        w.unminimize();
        w.present();
    }
    fn poll(self:&Rc<Self>,w:&gtk::ApplicationWindow) {
        use tray::Event::*;
        let mut events=vec![];
        let mut closed=false;
        if let Some(s)=self.service.borrow_mut().as_mut() {
            while let Ok(event)=s.events.try_recv() {
                match event { Offline=>s.online=false,Online=>s.online=true,_=>{} }
                events.push(event);
            }
            closed=s.closed();
        }
        if closed {self.service.borrow_mut().take();events.push(Offline);}
        for event in events {
            match event {
                Offline=>{
                    self.restore(w);
                    self.ui.note.set_text("System tray unavailable. Window restored.");
                }
                Online=>self.ui.note.set_text("System tray available"),
                Show=>self.restore(w),
                Toggle if !self.minimized.get() && w.is_visible() && self.active() && self.prefs_window.upgrade().is_none() && !self.asking.get()=>self.stow(w),
                Toggle=>self.restore(w),
                _=>{
                    if let Some(p)=self.prefs_window.upgrade() {p.present();continue;}
                    if self.asking.get() {continue;}
                    self.restore(w);
                    let action=match event {Local=>"local",Quick=>"quick",Preferences=>"preferences",Quit=>"quit",_=>continue};
                    let _=gtk::prelude::WidgetExt::activate_action(w,&format!("win.{action}"),None);
                }
            }
        }
    }
    fn remember_size(&self,w:&gtk::ApplicationWindow) {
        if w.is_maximized() || w.is_fullscreen() || w.width()<400 || w.height()<300 {return;}
        for (k,v) in [("win_w",w.width()),("win_h",w.height())] {
            let _=self.ui.db.execute("INSERT OR REPLACE INTO preferences VALUES(?1,?2)",rusqlite::params![k,v]);
        }
    }
    pub fn exit(self:&Rc<Self>,w:&gtk::ApplicationWindow,explicit:bool) {
        if self.asking.get() {return;}
        let cfg=Settings::load(&self.ui);
        self.remember_size(w);
        if !explicit && cfg.on("tray") && cfg.on("tray_close") && self.active() {
            self.stow(w);
            return;
        }
        let Some(app)=w.application() else {return};
        let copies=crate::files::transfers();
        if copies==0 && (!cfg.on("confirm") || crate::detach::total()==0) {app.quit();return;}
        self.asking.set(true);
        self.restore(w);
        let dialog=gtk::Window::builder().title("Quit TermForge?").modal(true)
            .transient_for(w).destroy_with_parent(true).build();
        let body=padded(Vertical,14,18);
        let message=gtk::Label::new(Some(&match copies {
            0=>"Quitting closes all tabs, also in separate windows.".to_owned(),
            1=>"Files are being copied in one tab. Quitting stops that and closes all tabs. Files that are complete stay.".into(),
            n=>format!("Files are being copied in {n} tabs. Quitting stops that and closes all tabs. Files that are complete stay."),
        }));
        message.set_max_width_chars(60);
        message.set_wrap(true);
        body.append(&message);
        let actions=gtk::Box::new(Horizontal,8);
        actions.set_halign(gtk::Align::End);
        let cancel=gtk::Button::with_label("Cancel");
        let quit=gtk::Button::with_label("Quit");
        quit.add_css_class("destructive-action");
        actions.append(&cancel);actions.append(&quit);body.append(&actions);
        dialog.set_child(Some(&body));
        let weak=dialog.downgrade();
        cancel.connect_clicked(move |_|if let Some(d)=weak.upgrade(){d.close();});
        crate::escape_cancels(&dialog,&cancel);
        let d=self.clone();
        dialog.connect_close_request(move |_| {d.asking.set(false);glib::Propagation::Proceed});
        let (text,back)=(message.clone(),cancel.clone());
        quit.connect_clicked(move |b|{
            crate::files::stop_transfers();
            if crate::files::transfers()==0 {app.quit();return;}
            // Leave time to remove incomplete files. A dead server must not block the exit.
            for w in [b,&back] {w.set_sensitive(false);}
            text.set_text("Stopping the file transfer…");
            let (app,since)=(app.clone(),std::time::Instant::now());
            glib::timeout_add_local(Duration::from_millis(50),move ||{
                if crate::files::transfers()>0 && since.elapsed().as_secs()<8 {return glib::ControlFlow::Continue;}
                app.quit();
                glib::ControlFlow::Break
            });
        });
        dialog.present();
        cancel.grab_focus();
    }
    pub fn start(self:&Rc<Self>,w:&gtk::ApplicationWindow) {
        let cfg=Settings::load(&self.ui);
        crate::journal::maintain(&cfg,&self.ui.note);
        // An update replaces the program on disk. This window still runs the old one.
        let weak=w.downgrade();
        let check=Rc::new(move ||if let Some(w)=weak.upgrade() {
            let hint=" · restart to finish the update";
            let title=w.title().unwrap_or_default();
            if !title.ends_with(hint) && crate::me::replaced() {w.set_title(Some(&format!("{title}{hint}")));}
        });
        let test=check.clone();
        w.connect_is_active_notify(move |_|test());
        self.ui.tabs.connect_switch_page(move |_,_,_|check());
        let daily=Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_secs(86400),move ||{
            let Some(d)=daily.upgrade() else {return glib::ControlFlow::Break};
            crate::journal::maintain(&Settings::load(&d.ui),&d.ui.note);
            glib::ControlFlow::Continue
        });
        if cfg.get("startup")==1 {
            let size=|k:&str,default:i32|self.ui.db.query_row("SELECT value FROM preferences WHERE key=?1",[k],|r|r.get::<_,i32>(0)).unwrap_or(default);
            w.set_default_size(size("win_w",1100).clamp(600,8192),size("win_h",720).clamp(380,8192));
        } else if cfg.get("startup")==2 {w.maximize();}
        if cfg.on("collapsed") {
            if let Err(e)=crate::store::fold_all(&self.ui.db,true) {
                self.ui.note.set_text(&e.to_string());
            }
        }
        match cfg.get("start_tree") {1=>self.ui.stars.set_active(true),2=>self.ui.recent.set_active(true),_=>{}}
        let owner=Rc::downgrade(self);
        w.connect_notify_local(Some("is-active"),move |win,_|{
            if win.is_active() {
                if let Some(d)=owner.upgrade() {d.minimized.set(false);}
            }
        });
        self.apply(&cfg,true);
        let d=self.clone();
        w.connect_close_request(move |win|{d.exit(win,false);glib::Propagation::Stop});
        DESKTOP.with(|d|d.replace(Rc::downgrade(self)));
        tray_event();
        // Whatever a change forgot to report is right before the pointer or the keyboard
        // reaches the menus and the buttons.
        for part in [Some(self.strip.clone().upcast::<gtk::Widget>()),self.menu_bar()].into_iter().flatten() {
            let (pointer,focus)=(gtk::EventControllerMotion::new(),gtk::EventControllerFocus::new());
            pointer.connect_enter(|_,_,_|crate::zoom::with_owner(crate::available::update));
            focus.connect_enter(|_|crate::zoom::with_owner(crate::available::update));
            part.add_controller(pointer);
            part.add_controller(focus);
        }
        w.connect_is_active_notify(|_|crate::available::soon());
        crate::available::soon();
        w.present();
        if cfg.on("autolocal") {crate::local(&self.ui.tabs);}
    }
    pub fn change(self:&Rc<Self>,key:&'static str,value:i32) {
        if key=="right" {self.change_all(&[(key,value),("panel",1)]);} else {self.change_all(&[(key,value)]);}
    }
    pub fn change_all(self:&Rc<Self>,values:&[(&'static str,i32)]) {
        let mut cfg=Settings::load(&self.ui);
        cfg.0.extend(values.iter().copied());
        if let Err(e)=cfg.save(&self.ui,&[]) {self.ui.note.set_text(&e.to_string());return;}
        self.apply(&cfg,false);
    }
    pub fn menu_bar(&self)->Option<gtk::Widget> {
        self.strip.parent()?.first_child().filter(|w|w.is::<gtk::PopoverMenuBar>())
    }
    pub fn reload_import(self:&Rc<Self>) {
        if let Some(app)=self.ui.window.upgrade().and_then(|w|w.application()) {
            for &(_,id,_,default) in &self.shortcuts {
                let key=shortcut(&self.ui.db,id,default);
                let action=format!("win.{id}");
                if key.is_empty() {app.set_accels_for_action(&action,&[]);}
                else {app.set_accels_for_action(&action,&[key.as_str()]);}
            }
        }
        self.apply(&Settings::load(&self.ui),false);
    }
    fn apply(self:&Rc<Self>,cfg:&Settings,startup:bool) {
        use gtk::TextDirection::{Ltr,Rtl};
        self.ui.tab_keys.set((cfg.on("tab_previous"),cfg.on("tab_number")));
        // Flip just the handle geometry. Never reparent the VTE widgets.
        self.side.set_direction(Ltr);
        self.pane.set_direction(if cfg.on("right"){Rtl}else{Ltr});
        self.pane.queue_allocate();
        // An open terminal can hide the toolbar and the panel. Another option must
        // not bring them back.
        let tabs=&self.ui.tabs;
        let open=(0..tabs.n_pages()).any(|i|tabs.nth_page(Some(i)).is_some_and(|p|p.has_css_class("termforge-terminal")));
        let (tools,panel)=(cfg.on("toolbar"),cfg.on("panel"));
        let (old_tools,old_panel)=self.bars.replace((tools,panel));
        let keep=open && cfg.on("hide_panel") && panel==old_panel && !self.drawer.automatic();
        // Auto-hide replaces the plain show setting.
        self.drawer.configure(cfg.on("autohide"),cfg.on("right"),cfg.get("sidebar"),if keep {self.side.get_visible()} else {panel});
        if !(open && cfg.on("hide_tools") && tools==old_tools) {self.strip.set_visible(tools);}
        if let Some(menu)=self.menu_bar() {
            // Without a toolbar button or a shortcut there would be no way back.
            // A toolbar that hides itself for terminals does not count.
            let key=|id:&str|self.ui.window.upgrade().and_then(|w|w.application())
                .is_some_and(|a|!a.accels_for_action(&format!("win.{id}")).is_empty());
            menu.set_visible(cfg.on("menubar") || !((cfg.on("toolbar") && !cfg.on("hide_tools")) || key("menubar") || key("preferences")));
        }
        if let Some(root)=self.strip.parent().and_then(|w|w.downcast::<gtk::Box>().ok()) {
            if cfg.on("bottom") {root.reorder_child_after(&self.strip,Some(&self.status));}
            else if let Some(menu)=root.first_child() {root.reorder_child_after(&self.strip,Some(&menu));}
        }
        self.status.set_visible(cfg.on("status"));
        self.ui.details.set_visible(cfg.on("show_details"));
        cfg.1.label(&self.ui.details,"info",None);
        self.ui.heading.set_visible(cfg.on("tree_title"));
        self.ui.stats.set_visible(cfg.on("statistics"));
        if let Some(scroll)=self.ui.list.ancestor(gtk::ScrolledWindow::static_type())
            .and_then(|w|w.downcast::<gtk::ScrolledWindow>().ok()) {
            scroll.set_overlay_scrolling(cfg.on("overlay"));
        }
        if cfg.on("panel_top") {self.side.reorder_child_after(&self.manage,None::<&gtk::Widget>);}
        else if let Some(scroll)=self.ui.list.ancestor(gtk::ScrolledWindow::static_type()) {
            self.side.reorder_child_after(&self.manage,Some(&scroll));
        }
        crate::look::apply(cfg.get("theme"));
        self.ui.history.borrow_mut().truncate(cfg.get("history_limit") as usize);
        terminal::configure(cfg);
        crate::detach::style(cfg);
        crate::session::configure(cfg.get("timeout"),cfg.get("alive"),cfg.on("independent"),cfg.get("sftp_timeout"),cfg.get("sftp_alive"));
        self.ui.refresh(self.ui.selected().map(|x|x.id));
        let message=crate::engine::apply(cfg);
        if let Some(text)=message.filter(|_|!startup) {self.ui.note.set_text(&text);}
        self.setup_tray(startup);
    }
}

enum Input { Tick(gtk::CheckButton), Select(gtk::DropDown), Spin(gtk::SpinButton) }
impl Input {
    fn set(&self,value:i32) {
        match self {
            Self::Tick(w)=>w.set_active(value!=0),
            Self::Select(w)=>w.set_selected(value as u32),
            Self::Spin(w)=>w.set_value(value as f64),
        }
    }
    fn value(&self)->i32 {
        match self {
            Self::Tick(w)=>i32::from(w.is_active()),
            Self::Select(w)=>w.selected() as i32,
            Self::Spin(w)=>w.value_as_int(),
        }
    }
}
impl Desktop {
    pub fn edit(self:&Rc<Self>,parent:&gtk::ApplicationWindow) {
        if let Some(existing)=self.prefs_window.upgrade() {existing.present();return;}
        let cfg=Settings::load(&self.ui);
        let win=gtk::Window::builder().transient_for(parent).modal(true).destroy_with_parent(true)
            .title("TermForge · Preferences").default_width(990).default_height(710).build();
        crate::icons::window(&win);
        self.prefs_window.set(Some(&win));
        let body=padded(Vertical,10,14);
        win.set_child(Some(&body));
        let top=gtk::Box::new(Horizontal,10);
        let heading=gtk::Label::new(Some("Preferences"));
        heading.add_css_class("title-1");
        heading.set_hexpand(true);
        heading.set_xalign(0.0);
        top.append(&gtk::Image::from_icon_name("preferences-system-symbolic"));
        top.append(&heading);
        top.append(&gtk::Label::new(Some(if self.active() {"Tray connected"} else {"Tray inactive"})));
        body.append(&top);
        body.append(&gtk::Separator::new(Horizontal));
        let content=gtk::Box::new(Horizontal,12);
        content.set_vexpand(true);
        let stack=gtk::Stack::new();
        stack.set_hexpand(true);
        let nav=gtk::StackSidebar::new();
        nav.set_stack(&stack);
        content.append(&nav);
        content.append(&stack);
        body.append(&content);
        let tabs=gtk::Notebook::new();
        stack.add_titled(&tabs,Some("main"),"Main Options");
        let mut inputs=vec![];
        let directory=gtk::Entry::new();
        directory.set_placeholder_text(Some("Default · ~/.local/share/termforge/logs"));
        let exclusions=gtk::Entry::new();
        exclusions.set_placeholder_text(Some("Additional sensitive terms, comma separated"));
        for (e,k) in [(&directory,"logs_dir"),(&exclusions,"log_exclude")] {
            if let Some(value)=cfg.1.0.get(k) {e.set_text(value);}
        }
        let mut pickers=crate::appearance::Pickers::default();
        for (index,&(title,fields)) in GROUPS.iter().enumerate() {
            let page=padded(Vertical,10,14);
            let scroll=gtk::ScrolledWindow::builder().child(&page).hscrollbar_policy(gtk::PolicyType::Never).build();
            if index<3 {tabs.append_page(&scroll,Some(&gtk::Label::new(Some(title))));}
            else {
                stack.add_titled(&scroll,Some(title),title);
                let label=gtk::Label::new(Some(title));
                label.add_css_class("heading");
                label.set_xalign(0.0);
                page.append(&label);
            }
            if index==1 || index==3 {pickers.add(&page,index==3);}
            let checks=gtk::Grid::builder().column_spacing(14).row_spacing(6).build();
            let mut n=0;
            for &(key,text,default,kind) in fields {
                let row=gtk::Box::new(Horizontal,12);
                let input=match kind {
                    Check=>{
                        let w=gtk::CheckButton::with_label(text);
                        row.append(&w);
                        Input::Tick(w)
                    }
                    other=>{
                        let label=gtk::Label::new(Some(text));
                        label.set_xalign(0.0);
                        label.set_hexpand(true);
                        label.set_wrap(true);
                        row.append(&label);
                        if let Choice(options)=other {
                            let w=gtk::DropDown::from_strings(options);
                            row.append(&w);Input::Select(w)
                        } else if let Number(lo,hi,step)=other {
                            let w=gtk::SpinButton::with_range(lo as f64,hi as f64,step as f64);
                            row.append(&w);Input::Spin(w)
                        } else {unreachable!()}
                    }
                };
                input.set(cfg.get(key));
                if index==1 && matches!(kind,Check) {
                    if n==0 {page.append(&checks);}
                    row.set_hexpand(true);
                    checks.attach(&row,n%2,n/2,1,1);
                    n+=1;
                } else {page.append(&row);}
                inputs.push((key,default,input));
            }
            if index==3 {page.append(&crate::highlight::controls());}
            if index==6 {
                for (title,w) in [("Private log directory · absolute path",&directory),("Additional redactions",&exclusions)] {
                    let name=gtk::Label::new(Some(title));name.set_xalign(0.);page.append(&name);page.append(w);
                }
            }
            let caption=match index {
                6=>"Applies to new sessions. Output may contain secrets even after filtering. Pause before sensitive work. History uses visible prompts and may be incomplete. Retention uses the last write time of closed sessions in this directory.",
                0=>"Hiding keeps sessions running. File → Quit always exits after any confirmation. If the tray is unavailable, closing follows the normal exit settings.",
                1=>"Font and colour changes apply on save. Choose the terminal font in Terminal Options. The toolbar button shows or hides the panel. F9 does too, except in a terminal or remote desktop. Copy on selection also copies sensitive text.",
                2=>"Set recent entries to zero to disable history. Shorter history limits remove older entries.",
                3=>"Both engines use the same rules file. Saved changes reach open terminals within a few seconds with Rust, and new sessions with ChromaTerm. Choose a monospace font for consistent spacing. Select Custom for the two colour swatches. Zoom is saved separately per connection.",
                4=>"Changes affect new local sessions. The selected shell must be installed.",
                _=>"Applies to new native SSH and SFTP connections. OpenSSH still handles server key verification.",
            };
            let tip=gtk::Label::new(Some(caption));
            tip.set_wrap(true);
            tip.set_xalign(0.0);
            tip.set_max_width_chars(62);
            tip.add_css_class("dim-label");
            page.append(&tip);
        }
        pickers.set(&cfg.1);
        let keys=padded(Vertical,8,12);
        let guide=gtk::Label::new(Some("Enter GTK shortcuts such as <Control><Shift>t or F9. Leave a field blank to remove the shortcut. In a terminal, F keys, Ctrl+letter and Alt+letter go to the program, except Full screen and shortcuts you change here."));
        guide.set_wrap(true);
        guide.set_max_width_chars(55);
        guide.set_xalign(0.0);
        keys.append(&guide);
        let mut bindings=Vec::new();
        let mut group="";
        for &(menu,id,label,default) in &self.shortcuts {
            if menu!=group {
                group=menu;
                let title=gtk::Label::new(Some(menu));
                title.add_css_class("heading");
                title.set_xalign(0.0);
                title.set_margin_top(8);
                keys.append(&title);
            }
            let line=gtk::Box::new(Horizontal,10);
            let name=gtk::Label::new(Some(label));
            name.set_hexpand(true);
            name.set_xalign(0.0);
            let entry=gtk::Entry::new();
            entry.set_width_chars(24);
            // What works now, also if a new default gave way to another shortcut.
            entry.set_text(&shortcut(&self.ui.db,id,default));
            line.append(&name);line.append(&entry);
            keys.append(&line);
            bindings.push((id,label,default,entry));
        }
        let keyscroll=gtk::ScrolledWindow::builder().child(&keys).hscrollbar_policy(gtk::PolicyType::Never).build();
        stack.add_titled(&keyscroll,Some("keys"),"Keybindings");
        stack.add_titled(&crate::passwords::page(&win,self.ui.clone()),Some("passwords"),"Password Management");
        let info=gtk::Label::new(None);
        info.set_wrap(true);
        info.add_css_class("error");
        body.append(&info);
        let bottom=gtk::Box::new(Horizontal,8);
        let reset=gtk::Button::with_label("Reset to defaults");
        let cancel=gtk::Button::with_label("Close without saving");
        let save=gtk::Button::with_label("Save and close");
        save.add_css_class("suggested-action");
        let gap=gtk::Box::new(Horizontal,0);
        gap.set_hexpand(true);
        bottom.append(&reset);bottom.append(&gap);bottom.append(&cancel);bottom.append(&save);
        body.append(&bottom);
        let weak=win.downgrade();
        cancel.connect_clicked(move |_|if let Some(w)=weak.upgrade(){w.close();});
        crate::escape_cancels(&win,&cancel);
        let inputs=Rc::new(inputs);
        let defaults=inputs.clone();
        let reset_keys=bindings.clone();
        let restore=pickers.clone();
        let clear=(directory.clone(),exclusions.clone());
        reset.connect_clicked(move |_|{
            clear.0.set_text("");clear.1.set_text("");
            restore.set(&crate::appearance::Style::default());
            for (_,value,input) in defaults.iter(){input.set(*value);}
            for (_,_,default,entry) in &reset_keys {entry.set_text(default);}
        });
        let d=self.clone();
        let weak=win.downgrade();
        save.connect_clicked(move |_|{
            let mut cfg=Settings::load(&d.ui);
            for (key,_,input) in inputs.iter() {cfg.0.insert(*key,input.value());}
            if !cfg.on("tray") && (cfg.on("tray_close") || cfg.on("tray_start")) {
                info.set_text("Enable the tray icon or turn off both hide-to-tray options.");return;
            }
            cfg.1=pickers.read();
            let path=directory.text().trim().to_owned();
            if !path.is_empty() {
                let folder=std::path::Path::new(&path);
                if !folder.is_absolute() {info.set_text("Use an absolute log directory path or leave it blank.");return;}
                if let Err(e)=crate::record::private(folder) {info.set_text(&e.to_string());return;}
            }
            cfg.1.0.insert("logs_dir".into(),path);
            cfg.1.0.insert("log_exclude".into(),exclusions.text().to_string());
            let shell=terminal::preferred_shell(cfg.get("shell"));
            if !std::path::Path::new(&shell).is_file() {
                info.set_text("Selected local shell is unavailable.");return;
            }
            let mut shortcuts=Vec::new();
            let mut used=std::collections::HashMap::new();
            for (id,label,default,entry) in &bindings {
                let key=entry.text().trim().to_owned();
                if !key.is_empty() {
                    let Some((code,mods))=gtk::accelerator_parse(key.as_str()) else {
                        info.set_text(&format!("Invalid shortcut for {label}"));return;
                    };
                    if gtk::accelerator_valid(code,mods) && !crate::tab_nav::usable(&key) {
                        info.set_text(&format!("{label} needs Ctrl, Alt or Super with this key, or a function key. Alone it would stop normal typing."));return;
                    }
                    if !gtk::accelerator_valid(code,mods) {info.set_text(&format!("Invalid shortcut for {label}"));return;}
                    if let Some(other)=used.insert(gtk::accelerator_name(code,mods).to_string(),*label) {
                        info.set_text(&format!("{} is used twice: {other} and {label}",gtk::accelerator_get_label(code,mods)));return;
                    }
                }
                shortcuts.push((*id,key,*default));
            }
            if let Err(e)=cfg.save(&d.ui,&shortcuts) {info.set_text(&e.to_string());return;}
            if let Some(app)=d.ui.window.upgrade().and_then(|w|w.application()) {
                for (id,key,_) in &shortcuts {
                    let action=format!("win.{id}");
                    if key.is_empty() {app.set_accels_for_action(&action,&[]);}
                    else {app.set_accels_for_action(&action,&[key.as_str()]);}
                }
            }
            d.apply(&cfg,false);
            if let Some(w)=weak.upgrade(){w.close();}
        });
        win.present();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn definitions() {
        let mut keys=std::collections::HashSet::new();
        for &(_,fields) in GROUPS {
            for &(key,_,v,kind) in fields {
                assert!(keys.insert(key));
                assert_eq!(v,bounded(v,kind));
            }
        }
        assert_eq!(bounded(9,Choice(&["Left","Right"])),1);
        assert_eq!(bounded(-1,Check),0);
    }
}
