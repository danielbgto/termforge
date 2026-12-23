// Connections panel: docked beside the tabs, or hidden until it is needed.
// The hidden panel slides over the tabs. Showing it never resizes a terminal,
// so remote programs do not receive a new size and redraw.
use gtk::{glib,prelude::*};
use std::{cell::{Cell,RefCell},rc::{Rc,Weak},time::Duration};

const EDGE:f64=3.0;
const OPEN_DELAY:Duration=Duration::from_millis(250);
const CLOSE_DELAY:Duration=Duration::from_millis(400);

// True if x lies within the strip of this width on the panel side.
fn within(x:f64,total:f64,strip:f64,right:bool)->bool {
    if right {x>=total-strip} else {x<strip}
}

pub struct Drawer {
    pub over:gtk::Overlay,
    pub button:gtk::ToggleButton,
    me:Weak<Self>,
    pane:gtk::Paned,
    side:gtk::Box,
    list:gtk::ListView,
    tabs:gtk::Notebook,
    revealer:gtk::Revealer,
    // Paints behind the panel margins while it covers the tabs.
    sheet:gtk::Box,
    on:Cell<bool>,
    right:Cell<bool>,
    width:Cell<i32>,
    pointer:Cell<Option<f64>>,
    // Opened by key, button or menu. Stays until focus moves elsewhere.
    asked:Cell<bool>,
    opening:RefCell<Option<glib::SourceId>>,
    closing:RefCell<Option<glib::SourceId>>,
}

fn cancel(timer:&RefCell<Option<glib::SourceId>>) {
    if let Some(id)=timer.borrow_mut().take() {id.remove();}
}

impl Drawer {
    pub fn new(pane:&gtk::Paned,side:&gtk::Box,list:&gtk::ListView,tabs:&gtk::Notebook)->Rc<Self> {
        let revealer=gtk::Revealer::builder().transition_duration(140).build();
        let sheet=gtk::Box::new(gtk::Orientation::Vertical,0);
        for class in ["background","tf-drawer"] {sheet.add_css_class(class);}
        revealer.set_child(Some(&sheet));
        let over=gtk::Overlay::new();
        over.set_child(Some(pane));
        over.add_overlay(&revealer);
        let button=gtk::ToggleButton::new();
        button.add_css_class("flat");
        button.set_focus_on_click(false);
        button.connect_clicked(|b|{let _=b.activate_action("win.sidebar",None);});
        let d=Rc::new_cyclic(|me|Self{over,button,me:me.clone(),pane:pane.clone(),side:side.clone(),
            list:list.clone(),tabs:tabs.clone(),revealer,sheet,on:Cell::new(false),right:Cell::new(false),
            width:Cell::new(265),pointer:Cell::new(None),asked:Cell::new(false),
            opening:RefCell::default(),closing:RefCell::default()});

        let motion=gtk::EventControllerMotion::new();
        motion.set_propagation_phase(gtk::PropagationPhase::Capture);
        let me=d.me.clone();
        motion.connect_enter(move |c,x,_|if let Some(d)=me.upgrade(){d.moved(Some(x),c.current_event_state());});
        let me=d.me.clone();
        motion.connect_motion(move |c,x,_|if let Some(d)=me.upgrade(){d.moved(Some(x),c.current_event_state());});
        let me=d.me.clone();
        motion.connect_leave(move |c|if let Some(d)=me.upgrade(){d.moved(None,c.current_event_state());});
        d.over.add_controller(motion);

        let keys=gtk::EventControllerKey::new();
        let me=d.me.clone();
        keys.connect_key_pressed(move |_,key,_,_|{
            if let Some(d)=me.upgrade().filter(|d|key==gtk::gdk::Key::Escape && d.on.get() && d.shown()) {
                d.hide();
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        side.add_controller(keys);

        let me=d.me.clone();
        side.connect_visible_notify(move |_|if let Some(d)=me.upgrade(){d.sync();});
        let me=d.me.clone();
        let watched=Cell::new(false);
        d.over.connect_map(move |over|{
            // The window maps again after the tray. Watch its focus once.
            if watched.replace(true) {return;}
            let Some(win)=over.root().and_downcast::<gtk::Window>() else {return};
            let me=me.clone();
            win.connect_focus_widget_notify(move |_|if let Some(d)=me.upgrade(){d.settle();});
        });
        // A new tab needs the whole width. An empty window needs the panel.
        let me=d.me.clone();
        tabs.connect_page_added(move |_,_,_|{
            let me=me.clone();
            glib::idle_add_local_once(move ||if let Some(d)=me.upgrade().filter(|d|d.on.get()){d.hide();});
        });
        let me=d.me.clone();
        tabs.connect_page_removed(move |tabs,_,_|{
            if tabs.n_pages()>0 {return;}
            if let Some(d)=me.upgrade().filter(|d|d.on.get()) {d.reveal(false);}
        });
        d.sync();
        d
    }

    pub fn automatic(&self)->bool {self.on.get()}

    pub fn shown(&self)->bool {
        if self.on.get() {self.revealer.reveals_child()} else {self.side.get_visible()}
    }

    // Apply saved settings. Other preference changes leave an open panel open.
    pub fn configure(&self,on:bool,right:bool,width:i32,visible:bool) {
        self.right.set(right);
        self.width.set(width);
        self.revealer.set_halign(if right {gtk::Align::End} else {gtk::Align::Start});
        self.revealer.set_transition_type(if right {gtk::RevealerTransitionType::SlideLeft}
            else {gtk::RevealerTransitionType::SlideRight});
        let names=if right {["sidebar-show-right-symbolic","sidebar-show-symbolic"]}
            else {["sidebar-show-symbolic","view-list-symbolic"]};
        self.button.set_child(Some(&gtk::Image::from_gicon(&gtk::gio::ThemedIcon::from_names(&names))));
        let changed=self.on.replace(on)!=on;
        if on {
            if changed {
                self.pane.set_start_child(None::<&gtk::Widget>);
                self.side.set_visible(true);
                self.revealer.set_reveal_child(false);
                self.side.set_vexpand(true);
                self.sheet.append(&self.side);
                if self.tabs.n_pages()==0 {self.reveal(false);}
            }
            self.sheet.set_size_request(width,-1);
        } else {
            if changed {
                self.stop();
                self.revealer.set_reveal_child(false);
                self.sheet.remove(&self.side);
                self.pane.set_start_child(Some(&self.side));
            }
            self.pane.set_position(width);
            self.side.set_visible(visible);
        }
        self.sync();
    }

    // Show the panel because the user asked for it.
    pub fn show(&self,focus:bool) {
        if self.on.get() {
            self.reveal(true);
            if focus && !self.list.grab_focus() {self.side.child_focus(gtk::DirectionType::TabForward);}
        } else {self.side.set_visible(true);}
    }

    pub fn toggle(&self) {
        if self.shown() {self.hide();} else {self.show(true);}
    }

    fn reveal(&self,asked:bool) {
        self.stop();
        self.asked.set(asked);
        self.revealer.set_reveal_child(true);
        self.sync();
    }

    fn hide(&self) {
        self.stop();
        self.asked.set(false);
        let inside=self.focus().is_some_and(|w|w.is_ancestor(&self.side));
        self.revealer.set_reveal_child(false);
        self.sync();
        if !inside {return;}
        let Some(page)=self.tabs.nth_page(self.tabs.current_page()) else {return};
        if !page.has_css_class("termforge-terminal") || page.activate_action("session.focus-tab",None).is_err() {
            page.child_focus(gtk::DirectionType::TabForward);
        }
    }

    fn stop(&self) {
        cancel(&self.opening);
        cancel(&self.closing);
    }

    fn sync(&self) {
        let shown=self.shown();
        self.button.set_active(shown);
        self.button.set_tooltip_text(Some(if shown {"Hide connections"} else {"Show connections"}));
    }

    fn focus(&self)->Option<gtk::Widget> {
        self.over.root().and_downcast::<gtk::Window>().and_then(|w|GtkWindowExt::focus(&w))
    }

    fn hovered(&self)->bool {
        self.pointer.get().is_some_and(|x|within(x,self.over.width().into(),self.width.get().into(),self.right.get()))
    }

    fn at_edge(&self)->bool {
        self.pointer.get().is_some_and(|x|within(x,self.over.width().into(),EDGE,self.right.get()))
    }

    fn needed(&self)->bool {
        if self.tabs.n_pages()==0 || self.hovered() {return true;}
        self.focus().filter(|w|w.is_ancestor(&self.side)).is_some_and(|w|{
            // Keep it for a search in progress and for an open context menu.
            self.asked.get() || w.is::<gtk::Text>() || w.is::<gtk::Popover>()
                || w.ancestor(gtk::Popover::static_type()).is_some()
        })
    }

    fn moved(&self,x:Option<f64>,state:gtk::gdk::ModifierType) {
        use gtk::gdk::ModifierType as M;
        self.pointer.set(x);
        if !self.on.get() {return;}
        if self.shown() {
            if self.hovered() {self.asked.set(false);}
            self.settle();
            return;
        }
        // A held button is a text selection or scrollbar drag, not a request.
        if !self.at_edge() || state.intersects(M::BUTTON1_MASK|M::BUTTON2_MASK|M::BUTTON3_MASK) {
            cancel(&self.opening);
            return;
        }
        if self.opening.borrow().is_some() {return;}
        let me=self.me.clone();
        let id=glib::timeout_add_local_once(OPEN_DELAY,move ||if let Some(d)=me.upgrade() {
            d.opening.borrow_mut().take();
            if d.on.get() && d.at_edge() {d.reveal(false);}
        });
        self.opening.replace(Some(id));
    }

    fn settle(&self) {
        if !self.on.get() || !self.shown() || self.needed() {cancel(&self.closing);return;}
        if self.closing.borrow().is_some() {return;}
        let me=self.me.clone();
        let id=glib::timeout_add_local_once(CLOSE_DELAY,move ||if let Some(d)=me.upgrade() {
            d.closing.borrow_mut().take();
            if d.on.get() && !d.needed() {d.hide();}
        });
        self.closing.replace(Some(id));
    }
}

#[test]
fn edge_follows_the_panel_side() {
    assert!(within(0.,1000.,EDGE,false) && !within(3.,1000.,EDGE,false));
    assert!(within(999.,1000.,EDGE,true) && !within(996.,1000.,EDGE,true));
    assert!(within(800.,1000.,265.,true) && !within(700.,1000.,265.,true));
    assert!(within(264.,1000.,265.,false) && !within(700.,1000.,265.,false));
}
