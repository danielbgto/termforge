// Which highlighter a session uses, and the toolbar button that shows and
// changes it. A change must never end or restart a session that is open.
use crate::{prefs,terminal};
use gtk::{gio,glib,prelude::*};
use std::{cell::{Cell,RefCell},path::{Path,PathBuf},rc::{Rc,Weak}};

#[derive(Clone,Copy,PartialEq,Debug)]
pub enum Choice {ChromaTerm,Rust,Off}
impl Choice {
    pub fn name(self)->&'static str {match self {Self::ChromaTerm=>"ChromaTerm",Self::Rust=>"Rust",Self::Off=>"Off"}}
    fn parse(name:&str)->Option<Self> {[Self::ChromaTerm,Self::Rust,Self::Off].into_iter().find(|c|c.name()==name)}
}

// What a session was started with. ChromaTerm is the parent of SSH, and a plain
// session has no highlighter at all. Both keep that until they end. Only Live
// listens to the switch.
#[derive(Clone,Copy,PartialEq,Debug)]
pub enum Engine {Plain,ChromaTerm,Rust,Live}
impl Engine {
    fn follows(self,choice:Choice)->bool {
        match choice {
            Choice::ChromaTerm=>self==Self::ChromaTerm,
            Choice::Rust=>matches!(self,Self::Rust|Self::Live),
            Choice::Off=>matches!(self,Self::Plain|Self::Live),
        }
    }
    fn name(self)->&'static str {match self {Self::Plain=>"no highlighting",Self::ChromaTerm=>"ChromaTerm",_=>"Rust"}}
}

// Open Rust sessions read one character from a private file when a signal tells
// them to. Without the file, or if it cannot be read, they stay as they are.
pub const SWITCH:&str="TERMFORGE_HIGHLIGHT_SWITCH";
pub fn read(path:&Path)->Option<bool> {
    match std::fs::read(path).ok()?.first()? {b'1'=>Some(true),b'0'=>Some(false),_=>None}
}
thread_local! {
    static CHOICE:Cell<Choice>=const {Cell::new(Choice::Off)};
    static DIR:RefCell<Option<tempfile::TempDir>>=const {RefCell::new(None)};
    static BUTTON:RefCell<Weak<Button>>=const {RefCell::new(Weak::new())};
}
pub fn choice()->Choice {CHOICE.with(Cell::get)}
pub fn set(choice:Choice) {CHOICE.with(|c|c.set(choice));}
pub fn switch()->Option<PathBuf> {DIR.with(|d|d.borrow().as_ref().map(|d|d.path().join("on")))}
pub fn cleanup() {DIR.with(|d|d.take());}
fn publish(on:bool)->std::io::Result<()> {
    DIR.with(|d| {
        let mut dir=d.borrow_mut();
        if dir.is_none() {*dir=Some(tempfile::Builder::new().prefix("termforge-switch-").tempdir_in(glib::user_runtime_dir())?);}
        std::fs::write(dir.as_ref().unwrap().path().join("on"),if on {"1"} else {"0"})
    })
}

// Use the saved preferences. Returns a message if the choice changed.
pub fn apply(cfg:&prefs::Settings)->Option<String> {
    let before=choice();
    let now=if !cfg.on("highlight_on") {Choice::Off} else {terminal::preferred_engine()};
    set(now);
    let result=publish(now!=Choice::Off);
    terminal::nudge();
    refresh();
    if let Err(e)=result {return Some(format!("Open sessions keep their highlighting · {e}"));}
    (before!=now).then(||message(now,&terminal::engines()))
}

fn message(choice:Choice,open:&[Engine])->String {
    let waiting:Vec<_>=open.iter().copied().filter(|e|!e.follows(choice)).collect();
    let Some(&first)=waiting.first() else {
        return if choice==Choice::Off {"Highlighting is off".into()} else {format!("Highlighting: {}",choice.name())};
    };
    let head=if choice==Choice::Off {"Highlighting is off in new tabs".to_owned()} else {format!("{} is active in new tabs",choice.name())};
    let n=waiting.len();
    let (noun,s)=if n==1 {("session","s")} else {("sessions","")};
    if waiting.iter().any(|e|e.name()!=first.name()) {return format!("{head} · {n} open sessions stay as they are");}
    if first==Engine::Plain {return format!("{head} · {n} open {noun} continue{s} without highlighting");}
    format!("{head} · {n} open {noun} continue{s} with {}",first.name())
}

// The text and the tooltip for the session on screen.
fn describe(choice:Choice,shown:Option<(Engine,bool)>)->(String,String) {
    let text=format!("Highlighting: {}",choice.name());
    let general=if choice==Choice::Off {"SSH and local terminals are not highlighted".to_owned()}
        else {format!("{} highlights SSH and local terminals",choice.name())};
    let Some((engine,own))=shown.filter(|(e,_)|!e.follows(choice)) else {return (text,general)};
    let new=if choice==Choice::Off {"New tabs open without highlighting".to_owned()} else {format!("{} is active in new tabs",choice.name())};
    let this=if own {format!("This connection has its own setting: {}",engine.name())}
        else {format!("This session continues with {} until it ends",engine.name())};
    (format!("{text} · new tabs"),format!("{new}\n{this}"))
}

pub struct Button {
    pub widget:gtk::MenuButton,
    label:gtk::Label,
    tools:gtk::Box,
    tabs:gtk::Notebook,
    strip:RefCell<Option<gtk::ScrolledWindow>>,
    queued:Cell<bool>,
}
// Update the button soon. Several changes in a row need one update.
pub fn refresh() {
    let Some(button)=BUTTON.with(|b|b.borrow().upgrade()) else {return};
    if button.queued.replace(true) {return;}
    glib::idle_add_local_once(move ||{button.queued.set(false);button.update();});
}
impl Button {
    pub fn new(tools:&gtk::Box,tabs:&gtk::Notebook)->Rc<Self> {
        // Some themes do not draw the arrow of a button with text.
        let label=gtk::Label::new(None);
        let content=gtk::Box::new(gtk::Orientation::Horizontal,6);
        content.append(&label);
        content.append(&crate::icons::image("pan-down-symbolic"));
        let widget=gtk::MenuButton::builder().child(&content).build();
        widget.set_create_popup_func(|b| {
            let installed=terminal::chromaterm_installed();
            let menu=gio::Menu::new();
            menu.append(Some(if installed {"ChromaTerm"} else {"ChromaTerm (not installed)"}),
                Some(if installed {"win.highlight::ChromaTerm"} else {"win.unavailable"}));
            menu.append(Some("Rust"),Some("win.highlight::Rust"));
            menu.append(Some("Off"),Some("win.highlight::Off"));
            b.set_menu_model(Some(&menu));
        });
        let me=Rc::new(Self{widget,label,tools:tools.clone(),tabs:tabs.clone(),strip:RefCell::default(),queued:Cell::new(false)});
        BUTTON.with(|b|b.replace(Rc::downgrade(&me)));
        // After the menu, typing goes to the terminal again.
        let book=tabs.downgrade();
        me.widget.connect_active_notify(move |b| {
            let Some(book)=book.upgrade().filter(|_|!b.is_active()) else {return};
            glib::idle_add_local_once(move ||if let Some(page)=book.nth_page(book.current_page()) {
                let _=page.activate_action("session.focus-tab",None);
            });
        });
        tabs.connect_switch_page(|_,_,_|refresh());
        tabs.connect_page_removed(|_,_,_|refresh());
        me
    }
    pub fn fit(&self,strip:&gtk::ScrolledWindow) {
        self.strip.replace(Some(strip.clone()));
        strip.hadjustment().connect_page_size_notify(|_|refresh());
    }
    fn update(&self) {
        let shown=self.tabs.nth_page(self.tabs.current_page()).and_then(|page|terminal::engine_of(&page));
        let (text,tip)=describe(choice(),shown);
        self.label.set_text(&text);
        self.widget.set_tooltip_text(Some(&tip));
        let width=self.strip.borrow().as_ref().map_or(0,|s|s.width());
        if width>0 && self.tools.measure(gtk::Orientation::Horizontal,-1).1>width {
            // A short text for a narrow window. Keep the part that says something.
            self.label.set_text(if text.ends_with("new tabs") {text.trim_start_matches("Highlighting: ")} else {"Highlighting"});
            self.widget.set_tooltip_text(Some(&format!("{text}\n{tip}")));
        }
        self.widget.update_property(&[gtk::accessible::Property::Label(&text)]);
        if let Some(action)=self.widget.root().and_downcast::<gtk::ApplicationWindow>()
            .and_then(|w|w.lookup_action("highlight")).and_downcast::<gio::SimpleAction>() {
            action.set_state(&choice().name().to_variant());
        }
    }
    // The menu only saves the choice. Preferences and imports take the same way.
    pub fn connect(&self,win:&gtk::ApplicationWindow,desktop:&Rc<prefs::Desktop>) {
        let action=gio::SimpleAction::new_stateful("highlight",Some(glib::VariantTy::STRING),&choice().name().to_variant());
        let desktop=Rc::downgrade(desktop);
        action.connect_activate(move |_,value| {
            let (Some(d),Some(choice))=(desktop.upgrade(),value.and_then(|v|v.str()).and_then(Choice::parse)) else {return};
            d.change_all(&match choice {
                Choice::Off=>vec![("highlight_on",0)],
                Choice::Rust=>vec![("highlight_on",1),("engine",1)],
                Choice::ChromaTerm=>vec![("highlight_on",1),("engine",0)],
            });
        });
        win.add_action(&action);
    }
}

#[test]
fn texts() {
    use {Choice::*,Engine::{Live,Plain}};
    assert_eq!(message(Rust,&[]),"Highlighting: Rust");
    assert_eq!(message(Off,&[Live,Live,Plain]),"Highlighting is off");
    assert_eq!(message(Rust,&[Engine::ChromaTerm,Live,Engine::ChromaTerm]),"Rust is active in new tabs · 2 open sessions continue with ChromaTerm");
    assert_eq!(message(Off,&[Engine::ChromaTerm,Live]),"Highlighting is off in new tabs · 1 open session continues with ChromaTerm");
    assert_eq!(message(ChromaTerm,&[Live,Plain]),"ChromaTerm is active in new tabs · 2 open sessions stay as they are");
    assert_eq!(message(Rust,&[Plain]),"Rust is active in new tabs · 1 open session continues without highlighting");
    assert_eq!(describe(Rust,None).0,"Highlighting: Rust");
    assert_eq!(describe(Off,Some((Live,false))).0,"Highlighting: Off");
    let (text,tip)=describe(Rust,Some((Engine::ChromaTerm,false)));
    assert_eq!(text,"Highlighting: Rust · new tabs");
    assert!(tip.ends_with("continues with ChromaTerm until it ends"));
    assert!(describe(Off,Some((Engine::Rust,true))).1.ends_with("own setting: Rust"));
}
#[test]
fn unreadable_switch_changes_nothing() {
    let dir=tempfile::tempdir().unwrap();
    let path=dir.path().join("on");
    assert_eq!(read(&path),None);
    for (text,expected) in [("",None),("x",None),("0",Some(false)),("1",Some(true))] {
        std::fs::write(&path,text).unwrap();
        assert_eq!(read(&path),expected);
    }
}
