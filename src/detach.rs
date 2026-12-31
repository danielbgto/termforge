// Tabs in their own window. A page keeps its widgets, and so its sessions,
// while it moves between notebooks. Code must ask `home` for the notebook that
// holds a page now, and not keep the one it was created in.
//
// GtkNotebook can detach tabs itself, but only when the system reports "no
// target". Plasma on Wayland reports a cancelled drag instead, so a tab dropped
// on the desktop would go nowhere. Dragging is therefore handled here.
use gtk::{gdk,gio,glib,prelude::*,Orientation::{Horizontal,Vertical}};
use std::{cell::{Cell,RefCell},rc::{Rc,Weak}};
use crate::{prefs::{Desktop,Settings},tab_nav,terminal};

// Pixels outside the tab strip before a tab comes loose. Less only reorders.
const LOOSE:f64=28.;
const CLASS:&str="tf-detached";

struct Moving {page:glib::WeakRef<gtk::Widget>,taken:Cell<bool>,done:Cell<bool>,performed:Cell<bool>}
thread_local! {
    static BOOKS:RefCell<Vec<glib::WeakRef<gtk::Notebook>>>=const {RefCell::new(Vec::new())};
    static MOVING:RefCell<Option<Rc<Moving>>>=const {RefCell::new(None)};
    static OWNER:RefCell<Weak<Desktop>>=const {RefCell::new(Weak::new())};
    static COUNT:RefCell<Option<Box<dyn Fn(u32,u32)>>>=const {RefCell::new(None)};
    static ACTIONS:RefCell<Vec<&'static str>>=const {RefCell::new(Vec::new())};
}

pub fn home(page:&impl IsA<gtk::Widget>)->Option<gtk::Notebook> {
    page.ancestor(gtk::Notebook::static_type()).and_downcast()
}
pub fn window_of(widget:&impl IsA<gtk::Widget>)->Option<gtk::ApplicationWindow> {
    widget.root().and_downcast()
}
// The main window comes first.
pub fn books()->Vec<gtk::Notebook> {
    BOOKS.with(|b|{
        b.borrow_mut().retain(|w|w.upgrade().is_some());
        b.borrow().iter().filter_map(|w|w.upgrade()).collect()
    })
}
fn main_book()->Option<gtk::Notebook> {books().into_iter().find(|b|!detached(b))}
pub fn detached(book:&gtk::Notebook)->bool {book.has_css_class(CLASS)}
pub fn total()->u32 {books().iter().map(|b|b.n_pages()).sum()}
fn pages(book:&gtk::Notebook)->Vec<gtk::Widget> {
    (0..book.n_pages()).filter_map(|i|book.nth_page(Some(i))).collect()
}

pub fn summary(main:u32,all:u32)->String {
    let tabs=if main==1 {"tab"} else {"tabs"};
    if all>main {format!("{main} {tabs} · {} in windows",all-main)} else {format!("{main} {tabs}")}
}

pub fn on_change(f:impl Fn(u32,u32)+'static) {COUNT.with(|c|c.replace(Some(Box::new(f))));}
fn count() {
    let main=main_book().map_or(0,|b|b.n_pages());
    COUNT.with(|c|if let Some(f)=c.borrow().as_ref() {f(main,total());});
}

// Tab position, icons and colours follow the preferences in every window.
pub fn style(cfg:&Settings) {
    for book in books() {
        book.set_direction(gtk::TextDirection::Ltr);
        book.set_tab_pos(match cfg.get("tab_pos") {
            1=>gtk::PositionType::Bottom,2=>gtk::PositionType::Left,3=>gtk::PositionType::Right,_=>gtk::PositionType::Top
        });
        if let Some(w)=window_of(&book) {
            if cfg.on("icon_style") {w.add_css_class("tf-colour");} else {w.remove_css_class("tf-colour");}
        }
        terminal::tab_style(&book);
    }
}

// Move a page. The terminal, its process and its tab label stay the same.
fn transfer(page:&gtk::Widget,to:&gtk::Notebook,at:Option<u32>) {
    let Some(from)=home(page) else {return};
    if &from==to {
        to.reorder_child(page,at);
        tab_nav::select(to,page);
        return;
    }
    let (Some(header),Some(index))=(from.tab_label(page),from.page_num(page)) else {return};
    let page=page.clone();
    from.remove_page(Some(index));
    to.insert_page(&page,Some(&header),at);
    to.set_tab_reorderable(&page,true);
    // Leave the keyboard in a terminal of the old window, not on a button.
    if let Some(next)=from.nth_page(from.current_page()) {tab_nav::select(&from,&next);}
    tab_nav::select(to,&page);
    terminal::tab_style(to);
    let (book,page)=(to.downgrade(),page.downgrade());
    glib::idle_add_local_once(move ||if let (Some(book),Some(page))=(book.upgrade(),page.upgrade()) {
        // Focus again once the new window is on screen.
        if book.nth_page(book.current_page()).as_ref()==Some(&page) {tab_nav::select(&book,&page);}
    });
}

fn attach(list:&[gtk::Widget]) {
    let Some(main)=main_book() else {return};
    for page in list {transfer(page,&main,None);}
    if let Some(w)=window_of(&main) {w.present();}
}
pub fn attach_all() {
    let list:Vec<_>=books().iter().filter(|b|detached(b)).flat_map(pages).collect();
    attach(&list);
}

// The current tab leaves the main window, or returns to it.
pub fn toggle(book:&gtk::Notebook) {
    let Some(page)=book.nth_page(book.current_page()) else {return};
    if detached(book) {attach(&[page]);} else {tear(&page);}
}

fn tear(page:&gtk::Widget) {
    let Some(from)=home(page) else {return};
    if detached(&from) && from.n_pages()<2 {return;}
    let Some(book)=open(&from) else {return};
    transfer(page,&book,None);
    if let Some(w)=window_of(&book) {w.present();}
}

fn open(from:&gtk::Notebook)->Option<gtk::Notebook> {
    let desktop=OWNER.with(|o|o.borrow().upgrade())?;
    let app=desktop.ui.window.upgrade()?.application()?;
    let win=gtk::ApplicationWindow::builder().application(&app).title("TermForge")
        .default_width(from.width().max(600)).default_height(from.height().max(380)).build();
    crate::icons::window(&win);
    terminal::fleet::bind_escape(&win);
    let book=gtk::Notebook::new();
    book.add_css_class(CLASS);
    book.set_scrollable(true);
    let back=back_button();
    let above=back_button();
    tab_nav::install(&book,Some(&back));
    win.set_child(Some(&crate::shelf::install(&book,Some(&above))));
    tab_nav::shortcuts(&desktop.ui,&win,&book);
    install(&book,&win);

    for id in ACTIONS.with(|a|a.borrow().clone()) {
        let action=gio::SimpleAction::new(id,None);
        let (owner,target,window)=(Rc::downgrade(&desktop),book.downgrade(),win.downgrade());
        action.connect_activate(move |_,_|{
            let (Some(d),Some(book),Some(w))=(owner.upgrade(),target.upgrade(),window.upgrade()) else {return};
            if d.ui.tab_action(&w,&book,id) {return;}
            // Everything else belongs to the main window.
            if let Some(main)=d.ui.window.upgrade() {
                main.present();
                let _=gtk::prelude::WidgetExt::activate_action(&main,&format!("win.{id}"),None);
            }
        });
        win.add_action(&action);
    }

    let (title,window)=(RefCell::new(None::<glib::Binding>),win.downgrade());
    book.connect_switch_page(move |book,page,_|{
        if let Some(old)=title.take() {old.unbind();}
        let Some(w)=window.upgrade() else {return};
        let Some(label)=tab_nav::title(book,page) else {return};
        title.replace(Some(label.bind_property("label",&w,"title").sync_create()
            .transform_to(|_,name:String|Some(format!("{name} · TermForge"))).build()));
    });
    let window=win.downgrade();
    book.connect_page_removed(move |book,_,_|{
        terminal::tab_style(book);
        if book.n_pages()>0 {return;}
        let (window,book)=(window.clone(),book.downgrade());
        glib::idle_add_local_once(move ||if let (Some(w),Some(book))=(window.upgrade(),book.upgrade()) {
            if book.n_pages()==0 {w.destroy();}
        });
    });
    let target=book.downgrade();
    win.connect_close_request(move |w|{
        let Some(book)=target.upgrade() else {return glib::Propagation::Proceed};
        if pages(&book).iter().any(|p|crate::protected(p,true)) {
            ask_close(w,&book);
            return glib::Propagation::Stop;
        }
        close(&book);
        glib::Propagation::Proceed
    });
    style(&Settings::load(&desktop.ui));
    Some(book)
}

fn back_button()->gtk::Button {
    let back=gtk::Button::new();
    let content=gtk::Box::new(Horizontal,6);
    content.append(&gtk::Image::from_icon_name("view-restore-symbolic"));
    content.append(&gtk::Label::new(Some("Attach back")));
    back.set_child(Some(&content));
    for class in ["flat","tf-attach"] {back.add_css_class(class);}
    back.set_tooltip_text(Some("Return this tab to the main window"));
    back.set_action_name(Some("win.detach-tab"));
    back
}

fn close(book:&gtk::Notebook) {
    while book.n_pages()>0 {book.remove_page(Some(0));}
}

fn ask_close(parent:&gtk::ApplicationWindow,book:&gtk::Notebook) {
    let many=book.n_pages()>1;
    let d=gtk::Window::builder().transient_for(parent).modal(true).destroy_with_parent(true)
        .title("Close this window?").build();
    let body=crate::padded(Vertical,14,18);
    let text=gtk::Label::new(Some(if many {"Closing this window ends the sessions in its tabs."}
        else {"Closing this window ends the session in its tab."}));
    body.append(&text);
    let row=gtk::Box::new(Horizontal,8);
    row.set_halign(gtk::Align::End);
    let cancel=gtk::Button::with_label("Cancel");
    let end=gtk::Button::with_label(if many {"Close tabs"} else {"Close tab"});
    end.add_css_class("destructive-action");
    let back=gtk::Button::with_label(if many {"Attach tabs back"} else {"Attach back"});
    back.add_css_class("suggested-action");
    for b in [&cancel,&end,&back] {row.append(b);}
    body.append(&row);
    d.set_child(Some(&body));
    d.set_default_widget(Some(&back));
    crate::escape_cancels(&d,&cancel);
    let weak=d.downgrade();
    cancel.connect_clicked(move |_|if let Some(d)=weak.upgrade() {d.close();});
    for (button,keep) in [(&end,false),(&back,true)] {
        let (dialog,target)=(d.downgrade(),book.downgrade());
        button.connect_clicked(move |_|{
            if let Some(d)=dialog.upgrade() {d.close();}
            let Some(book)=target.upgrade() else {return};
            if keep {attach(&pages(&book));} else {close(&book);}
        });
    }
    d.present();
    back.grab_focus();
}

// ---- Dragging ----

fn outside(x:f64,y:f64,area:(f64,f64,f64,f64))->f64 {
    let (left,top,width,height)=area;
    let dx=(left-x).max(x-left-width).max(0.);
    let dy=(top-y).max(y-top-height).max(0.);
    dx.max(dy)
}
// Position among the other tabs, from the middle of each along the strip.
fn slot(pointer:f64,middles:&[f64])->u32 {
    middles.iter().filter(|&&m|m<pointer).count() as u32
}

fn bounds(widget:&gtk::Widget,book:&gtk::Notebook)->Option<(f64,f64,f64,f64)> {
    let r=widget.compute_bounds(book)?;
    Some((r.x() as f64,r.y() as f64,r.width() as f64,r.height() as f64))
}
// The whole bar, also its empty part, and not only the tabs.
fn strip(book:&gtk::Notebook)->Option<(f64,f64,f64,f64)> {
    if let Some(shelf)=crate::shelf::shown(book) {return bounds(&shelf.bar()?,book);}
    let mut w=book.tab_label(&book.nth_page(Some(0))?)?;
    loop {
        let parent=w.parent()?;
        if &parent==book.upcast_ref::<gtk::Widget>() {break;}
        w=parent;
    }
    if w.is_mapped() {bounds(&w,book)} else {None}
}
fn on_strip(book:&gtk::Notebook,x:f64,y:f64)->bool {
    strip(book).is_some_and(|area|outside(x,y,area)<=0.)
}
fn tab_at(book:&gtk::Notebook,x:f64,y:f64)->Option<gtk::Widget> {
    if !on_strip(book,x,y) {return None;}
    if let Some(shelf)=crate::shelf::shown(book) {return shelf.at(book.upcast_ref(),x,y);}
    pages(book).into_iter().find(|page|{
        book.tab_label(page).and_then(|h|h.parent()).filter(|t|t.is_mapped())
            .and_then(|t|bounds(&t,book)).is_some_and(|area|outside(x,y,area)<=0.)
    })
}
fn place(book:&gtk::Notebook,page:&gtk::Widget,x:f64,y:f64)->Option<u32> {
    if !on_strip(book,x,y) {return None;}
    if let Some(shelf)=crate::shelf::shown(book) {return shelf.place(page,book.upcast_ref(),x,y);}
    let side=matches!(book.tab_pos(),gtk::PositionType::Left|gtk::PositionType::Right);
    let middles:Vec<_>=pages(book).iter().filter(|p|*p!=page)
        .filter_map(|p|bounds(&book.tab_label(p)?,book))
        .map(|(x,y,w,h)|if side {y+h/2.} else {x+w/2.}).collect();
    Some(slot(if side {y} else {x},&middles))
}

fn point(book:&gtk::Notebook,event:&gdk::Event)->Option<(f64,f64)> {
    let native=book.native()?;
    // Surface positions include the window shadow.
    let (x,y)=event.position()?;
    let (left,top)=native.surface_transform();
    let p=native.upcast_ref::<gtk::Widget>().compute_point(book,&gtk::graphene::Point::new((x-left) as f32,(y-top) as f32))?;
    Some((p.x() as f64,p.y() as f64))
}

// The widget with the tabs and the pages. Events of both bars pass through it.
fn frame(book:&gtk::Notebook)->gtk::Widget {
    crate::shelf::of(book).and_then(|s|s.frame()).unwrap_or_else(||book.clone().upcast())
}
// The visible tab of a page.
fn tab_widget(book:&gtk::Notebook,page:&gtk::Widget)->Option<gtk::Widget> {
    match crate::shelf::shown(book) {Some(shelf)=>shelf.tab_of(page),None=>book.tab_label(page)}
}

// Watch only. GTK still selects and reorders tabs inside its own strip. Tabs in
// lines move here, once the button is released.
fn watch(book:&gtk::Notebook) {
    let events=gtk::EventControllerLegacy::new();
    events.set_propagation_phase(gtk::PropagationPhase::Capture);
    let held=RefCell::new(None::<glib::WeakRef<gtk::Widget>>);
    let (start,target)=(Cell::new((0.,0.)),Cell::new(None::<u32>));
    let weak=book.downgrade();
    events.connect_event(move |_,event|{
        use gdk::EventType as E;
        let Some(book)=weak.upgrade() else {return glib::Propagation::Proceed};
        match event.event_type() {
            E::ButtonPress=>{
                let first=event.downcast_ref::<gdk::ButtonEvent>().is_some_and(|b|b.button()==1);
                let page=if first {
                    point(&book,event).filter(|&(x,y)|!on_button(&book,x,y)).and_then(|(x,y)|tab_at(&book,x,y))
                } else {None};
                if page.is_some() {start.set(point(&book,event).unwrap_or_default());}
                held.replace(page.map(|p|p.downgrade()));
            }
            E::ButtonRelease|E::GrabBroken=>{
                let page=held.take().and_then(|w|w.upgrade());
                let Some(at)=target.take() else {return glib::Propagation::Proceed};
                if let Some(shelf)=crate::shelf::shown(&book) {shelf.hint(None);}
                if event.event_type()==E::ButtonRelease {if let Some(page)=page {book.reorder_child(&page,Some(at));}}
            }
            E::MotionNotify if held.borrow().is_some()=>{
                if !event.modifier_state().contains(gdk::ModifierType::BUTTON1_MASK) {
                    held.take();
                    if target.take().is_some() {if let Some(s)=crate::shelf::shown(&book) {s.hint(None);}}
                }
                else if let (Some((x,y)),Some(area))=(point(&book,event),strip(&book)) {
                    if outside(x,y,area)>LOOSE {
                        let page=held.take().and_then(|w|w.upgrade());
                        target.set(None);
                        if let Some(shelf)=crate::shelf::shown(&book) {shelf.hint(None);}
                        if let Some(page)=page.filter(|p|book.page_num(p).is_some()) {begin(&book,&page,event);}
                    } else if let Some(shelf)=crate::shelf::shown(&book) {
                        let from=start.get();
                        let page=held.borrow().as_ref().and_then(|w|w.upgrade());
                        if target.get().is_none() && (x-from.0).abs().max((y-from.1).abs())<8. {return glib::Propagation::Proceed;}
                        if let Some(at)=page.as_ref().and_then(|p|place(&book,p,x,y)) {
                            if target.replace(Some(at))!=Some(at) {shelf.hint(page.as_ref().map(|p|(p,at)));}
                        }
                    }
                }
            }
            _=>()
        }
        glib::Propagation::Proceed
    });
    frame(book).add_controller(events);
}
// Right click anywhere on a tab, also on its edge.
fn menu(book:&gtk::Notebook) {
    let click=gtk::GestureClick::new();
    click.set_button(3);
    click.set_propagation_phase(gtk::PropagationPhase::Capture);
    let weak=book.downgrade();
    click.connect_pressed(move |gesture,_,x,y|{
        let Some(book)=weak.upgrade() else {return};
        let Some(at)=gesture.widget().and_then(|w|w.compute_point(&book,&gtk::graphene::Point::new(x as f32,y as f32))) else {return};
        let (x,y)=(at.x() as f64,at.y() as f64);
        let Some(page)=tab_at(&book,x,y) else {return};
        gesture.set_state(gtk::EventSequenceState::Claimed);
        let Some(header)=tab_widget(&book,&page) else {return};
        let Some(p)=book.compute_point(&header,&gtk::graphene::Point::new(x as f32,y as f32)) else {return};
        // The entries act on the current tab.
        tab_nav::select(&book,&page);
        let mut items=vec![(if detached(&book) {"Attach back to main window"} else {"Move to new window"},"detach-tab")];
        if page.has_css_class("termforge-terminal") {items.push(("Duplicate in new tab","clone-session"));}
        items.push(("Close tab","close"));
        crate::popup(&header,p.x() as f64,p.y() as f64,&items);
    });
    frame(book).add_controller(click);
}
// The close button in a tab keeps its normal press and release.
fn on_button(book:&gtk::Notebook,x:f64,y:f64)->bool {
    let frame=frame(book);
    let Some(p)=book.compute_point(&frame,&gtk::graphene::Point::new(x as f32,y as f32)) else {return false};
    frame.pick(p.x() as f64,p.y() as f64,gtk::PickFlags::DEFAULT).is_some_and(|w|w.is::<gtk::Button>() || w.ancestor(gtk::Button::static_type()).is_some())
}

fn begin(book:&gtk::Notebook,page:&gtk::Widget,event:&gdk::Event) {
    let (Some(surface),Some(device))=(book.native().and_then(|n|n.surface()),event.device()) else {return};
    let Some(tab)=tab_widget(book,page) else {return};
    let picture=gtk::WidgetPaintable::new(Some(&tab)).current_image();
    // End GTK's own reordering first, or it would move another tab later.
    let controllers=book.observe_controllers();
    for i in 0..controllers.n_items() {
        if let Some(click)=controllers.item(i).and_downcast::<gtk::GestureClick>() {click.reset();}
    }
    let token=glib::BoxedAnyObject::new("termforge tab");
    let mut content=vec![gdk::ContentProvider::for_value(&token.to_value())];
    // GNOME accepts this type on the desktop and reports a finished drag. GTK
    // must not see it on X11, where it would wait for someone to take the drop.
    if book.display().type_().name()=="GdkWaylandDisplay" {
        content.push(gdk::ContentProvider::for_bytes("application/x-rootwindow-drop",&glib::Bytes::from_static(b"")));
    }
    let content=gdk::ContentProvider::new_union(&content);
    let Some(drag)=gdk::Drag::begin(&surface,&device,&content,gdk::DragAction::MOVE,0.,0.) else {return};
    gtk::DragIcon::set_from_paintable(&drag,&picture,-8,-8);
    let state=Rc::new(Moving{page:page.downgrade(),taken:Cell::new(false),done:Cell::new(false),performed:Cell::new(false)});
    MOVING.with(|m|m.replace(Some(state.clone())));
    let s=state.clone();
    drag.connect_drop_performed(move |_|s.performed.set(true));
    let s=state.clone();
    drag.connect_cancel(move |_,reason|finish(&s,loose(reason,s.performed.get())));
    drag.connect_dnd_finished(move |_|finish(&state,true));
}

// Escape cancels without a drop. A drop that nobody takes is "no target" on
// X11. KWin sends "dropped" and then "cancelled".
fn loose(reason:gdk::DragCancelReason,dropped:bool)->bool {
    match reason {
        gdk::DragCancelReason::NoTarget=>true,
        gdk::DragCancelReason::UserCancelled=>false,
        _=>dropped
    }
}
fn finish(state:&Rc<Moving>,window:bool) {
    if state.done.replace(true) {return;}
    MOVING.with(|m|m.take());
    for book in books() {book.remove_css_class("tf-drop");}
    if !window || state.taken.get() {return;}
    // Let GTK finish the drag before the widgets move.
    let page=state.page.clone();
    glib::idle_add_local_once(move ||if let Some(page)=page.upgrade() {tear(&page);});
}

fn accepts(book:&gtk::Notebook,window:&gtk::ApplicationWindow,x:f64,y:f64)->Option<(gtk::Widget,Option<u32>)> {
    let page=MOVING.with(|m|m.borrow().as_ref().and_then(|s|s.page.upgrade()))?;
    let p=window.compute_point(book,&gtk::graphene::Point::new(x as f32,y as f32))?;
    let (x,y)=(p.x() as f64,p.y() as f64);
    // Inside its own window, only the tab strip keeps the tab.
    if home(&page).as_ref()==Some(book) && !on_strip(book,x,y) {return None;}
    let at=place(book,&page,x,y);
    Some((page,at))
}

pub fn install(book:&gtk::Notebook,window:&gtk::ApplicationWindow) {
    BOOKS.with(|b|b.borrow_mut().push(book.downgrade()));
    book.connect_page_added(|_,_,_|{count();crate::available::soon();});
    book.connect_page_removed(|_,_,_|{count();crate::available::soon();});
    book.connect_switch_page(|_,_,_|crate::available::soon());
    watch(book);
    menu(book);
    let drop=gtk::DropTarget::new(glib::BoxedAnyObject::static_type(),gdk::DragAction::MOVE);
    drop.set_propagation_phase(gtk::PropagationPhase::Capture);
    let (b,w)=(book.downgrade(),window.downgrade());
    drop.connect_motion(move |_,x,y|{
        let (Some(book),Some(window))=(b.upgrade(),w.upgrade()) else {return gdk::DragAction::empty()};
        if accepts(&book,&window,x,y).is_some() {
            book.add_css_class("tf-drop");
            gdk::DragAction::MOVE
        } else {
            book.remove_css_class("tf-drop");
            gdk::DragAction::empty()
        }
    });
    let b=book.downgrade();
    drop.connect_leave(move |_|if let Some(book)=b.upgrade() {book.remove_css_class("tf-drop");});
    let (b,w)=(book.downgrade(),window.downgrade());
    drop.connect_drop(move |_,_,x,y|{
        let (Some(book),Some(window))=(b.upgrade(),w.upgrade()) else {return false};
        let Some((page,at))=accepts(&book,&window,x,y) else {return false};
        MOVING.with(|m|if let Some(s)=m.borrow().as_ref() {s.taken.set(true);});
        glib::idle_add_local_once(move ||{
            transfer(&page,&book,at);
            window.present();
        });
        true
    });
    window.add_controller(drop);
}

pub fn setup(desktop:&Rc<Desktop>,actions:Vec<&'static str>) {
    OWNER.with(|o|o.replace(Rc::downgrade(desktop)));
    ACTIONS.with(|a|a.replace(actions));
}

#[test]
fn only_a_real_drop_opens_a_window() {
    use gdk::DragCancelReason::{Error,NoTarget,UserCancelled};
    assert!(loose(NoTarget,false));
    assert!(loose(Error,true));
    assert!(!loose(Error,false));
    assert!(!loose(UserCancelled,true));
}

#[test]
fn tab_strip_geometry() {
    let area=(0.,40.,800.,36.);
    assert_eq!(outside(20.,50.,area),0.);
    assert_eq!(outside(20.,30.,area),10.);
    assert_eq!(outside(830.,90.,area),30.);
    assert_eq!(slot(10.,&[50.,150.]),0);
    assert_eq!(slot(100.,&[50.,150.]),1);
    assert_eq!(slot(400.,&[50.,150.]),2);
    assert_eq!(summary(3,3),"3 tabs");
    assert_eq!(summary(1,1),"1 tab");
    assert_eq!(summary(2,3),"2 tabs · 1 in windows");
}
