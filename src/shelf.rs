// Tabs in several lines. GtkNotebook has only one line that scrolls, so this bar
// takes its place above or below the pages. The notebook keeps its own tabs, only
// hidden: every tab here copies title, icon and state from the original.
use gtk::{glib,prelude::*,subclass::prelude::*,Orientation::{Horizontal,Vertical}};
use std::{cell::{Cell,RefCell},rc::{Rc,Weak}};
use crate::{detach,tab_nav,terminal};

// Line and start of each tab, from left to right.
fn flow(widths:&[i32],room:i32)->Vec<(i32,i32)> {
    let (mut line,mut x)=(0,0);
    widths.iter().map(|&w|{
        if x>0 && x+w>room {line+=1;x=0;}
        let at=(line,x);
        x+=w;
        at
    }).collect()
}
// The first visible line. A line to show stays in view, and no space is wasted.
fn first(now:i32,shown:i32,total:i32,follow:Option<i32>)->i32 {
    let mut top=now;
    if let Some(line)=follow {top=top.min(line).max(line-shown+1);}
    top.min(total-shown).max(0)
}

mod imp {
    use super::*;
    #[derive(Default)]
    pub struct Lines {
        // The most lines to show. 0 has no limit.
        pub most:Cell<i32>,
        pub top:Cell<i32>,
        pub total:Cell<i32>,
        // Show the line of the current tab at the next layout.
        pub follow:Cell<bool>,
        pub height:Cell<i32>,
        pub told:Cell<(i32,i32)>,
        pub spots:RefCell<Vec<(i32,i32,i32)>>,
        pub changed:RefCell<Option<Box<dyn Fn()>>>,
    }
    #[glib::object_subclass]
    impl ObjectSubclass for Lines {
        const NAME:&'static str="TermForgeLines";
        type Type=super::Lines;
        type ParentType=gtk::LayoutManager;
    }
    impl ObjectImpl for Lines {}
    impl Lines {
        fn tabs(widget:&gtk::Widget)->Vec<gtk::Widget> {
            std::iter::successors(widget.first_child(),|w|w.next_sibling()).filter(|w|w.should_layout()).collect()
        }
        fn widths(tabs:&[gtk::Widget],room:i32)->Vec<i32> {
            tabs.iter().map(|t|{let (min,wish,..)=t.measure(Horizontal,-1);wish.min(room).max(min)}).collect()
        }
        fn height(tabs:&[gtk::Widget])->i32 {tabs.iter().map(|t|t.measure(Vertical,-1).1).max().unwrap_or(0)}
        fn shown(&self,total:i32)->i32 {if self.most.get()>0 {total.min(self.most.get())} else {total}}
    }
    impl LayoutManagerImpl for Lines {
        fn request_mode(&self,_:&gtk::Widget)->gtk::SizeRequestMode {gtk::SizeRequestMode::HeightForWidth}
        fn measure(&self,widget:&gtk::Widget,direction:gtk::Orientation,room:i32)->(i32,i32,i32,i32) {
            let tabs=Self::tabs(widget);
            if direction==Horizontal {
                let sizes:Vec<_>=tabs.iter().map(|t|t.measure(Horizontal,-1)).collect();
                let min=sizes.iter().map(|s|s.0).max().unwrap_or(0);
                return (min,sizes.iter().map(|s|s.1).sum::<i32>().max(min),-1,-1);
            }
            let room=if room<0 {i32::MAX} else {room};
            let total=flow(&Self::widths(&tabs,room),room).last().map_or(0,|l|l.0+1);
            let height=self.shown(total)*Self::height(&tabs);
            (height,height,-1,-1)
        }
        fn allocate(&self,widget:&gtk::Widget,width:i32,_:i32,_:i32) {
            let tabs=Self::tabs(widget);
            let (widths,height)=(Self::widths(&tabs,width),Self::height(&tabs));
            let spots=flow(&widths,width);
            let total=spots.last().map_or(0,|l|l.0+1);
            let shown=self.shown(total);
            let current=tabs.iter().position(|t|t.state_flags().contains(gtk::StateFlags::CHECKED));
            let follow=if self.follow.take() {current.map(|i|spots[i].0)} else {None};
            let top=first(self.top.get(),shown,total,follow);
            for ((tab,&(line,x)),&w) in tabs.iter().zip(&spots).zip(&widths) {
                let visible=line>=top && line<top+shown;
                tab.set_child_visible(visible);
                if visible {tab.size_allocate(&gtk::Allocation::new(x,(line-top)*height,w,height),-1);}
            }
            self.spots.replace(spots.iter().zip(&widths).map(|(&(line,x),&w)|(line-top,x,w)).collect());
            self.height.set(height);
            self.top.set(top);
            self.total.set(total);
            if self.told.replace((top,total))!=(top,total) {if let Some(f)=self.changed.borrow().as_ref() {f();}}
        }
    }
}
glib::wrapper! {
    pub struct Lines(ObjectSubclass<imp::Lines>) @extends gtk::LayoutManager;
}

struct Tab {
    page:glib::WeakRef<gtk::Widget>,
    // The theme sees the same parts as in a notebook.
    outer:gtk::Box,
    slot:gtk::Box,
    // Follows the icon of the original, as long as this tab exists.
    icon:gtk::Box,
    watch:Option<glib::SignalHandlerId>,
}
impl Drop for Tab {
    fn drop(&mut self) {if let Some(id)=self.watch.take() {self.icon.disconnect(id);}}
}
pub struct Shelf {
    // Holds this bar and the notebook, and owns this value. A strong reference
    // would keep closed windows in memory.
    frame:glib::WeakRef<gtk::Box>,
    book:glib::WeakRef<gtk::Notebook>,
    root:gtk::Box,
    header:gtk::Box,
    strip:gtk::Box,
    lines:Lines,
    menu:gtk::MenuButton,
    scroll:[gtk::Button;2],
    tabs:RefCell<Vec<Tab>>,
    on:Cell<bool>,
    me:Weak<Self>,
}
thread_local! {
    static SHELVES:RefCell<Vec<Weak<Shelf>>>=const {RefCell::new(Vec::new())};
}

fn part(name:&str,direction:gtk::Orientation)->gtk::Box {
    glib::Object::builder().property("css-name",name).property("orientation",direction).build()
}

pub fn of(book:&gtk::Notebook)->Option<Rc<Shelf>> {
    SHELVES.with(|s|s.borrow().iter().filter_map(|w|w.upgrade()).find(|s|s.book.upgrade().as_ref()==Some(book)))
}
// The bar, if it shows the tabs of this notebook now.
pub fn shown(book:&gtk::Notebook)->Option<Rc<Shelf>> {of(book).filter(|s|s.on.get())}

// Put the notebook into a frame that has room for the bar.
pub fn install(book:&gtk::Notebook,extra:Option<&gtk::Button>)->gtk::Box {
    let frame=gtk::Box::new(Vertical,0);
    let root=part("notebook",Vertical);
    let header=part("header",Horizontal);
    let strip=part("tabs",Horizontal);
    let lines:Lines=glib::Object::new();
    strip.set_layout_manager(Some(lines.clone()));
    strip.set_hexpand(true);
    strip.set_overflow(gtk::Overflow::Hidden);
    header.append(&strip);
    let end=gtk::Box::new(Horizontal,2);
    end.set_valign(gtk::Align::Start);
    let scroll=[("go-up-symbolic","Show the tabs above"),("go-down-symbolic","Show the tabs below")].map(|(icon,tip)|{
        let b=gtk::Button::from_icon_name(icon);
        b.set_tooltip_text(Some(tip));
        b.set_visible(false);
        b.set_focus_on_click(false);
        b.set_has_frame(false);
        b.add_css_class("tf-more");
        end.append(&b);
        b
    });
    if let Some(b)=extra {end.append(b);}
    let menu=tab_nav::list(book);
    end.append(&menu);
    header.append(&end);
    root.append(&header);
    root.set_visible(false);
    root.set_vexpand(false);
    frame.append(&root);
    book.set_vexpand(true);
    frame.append(book);
    let shelf=Rc::new_cyclic(|me|Shelf{frame:frame.downgrade(),book:book.downgrade(),root,header,strip,lines:lines.clone(),menu,
        scroll,tabs:RefCell::default(),on:Cell::new(false),me:me.clone()});
    SHELVES.with(|s|{
        let mut all=s.borrow_mut();
        all.retain(|w|w.strong_count()>0);
        all.push(Rc::downgrade(&shelf));
    });
    for (i,b) in shelf.scroll.iter().enumerate() {
        let weak=lines.downgrade();
        b.connect_clicked(move |_|if let Some(l)=weak.upgrade() {
            l.imp().top.set((l.imp().top.get()+if i==0 {-1} else {1}).max(0));
            l.layout_changed();
        });
    }
    // Widgets must not change while they get their size.
    let me=Rc::downgrade(&shelf);
    lines.imp().changed.replace(Some(Box::new(move ||{
        let me=me.clone();
        glib::idle_add_local_once(move ||if let Some(s)=me.upgrade() {s.arrows();});
    })));
    let me=Rc::downgrade(&shelf);
    book.connect_page_added(move |_,_,_|if let Some(s)=me.upgrade() {s.sync(false);});
    let me=Rc::downgrade(&shelf);
    book.connect_page_removed(move |_,_,_|if let Some(s)=me.upgrade() {s.sync(false);});
    let me=Rc::downgrade(&shelf);
    book.connect_page_reordered(move |_,_,_|if let Some(s)=me.upgrade() {s.sync(false);});
    let me=Rc::downgrade(&shelf);
    book.connect_switch_page(move |_,page,_|if let Some(s)=me.upgrade() {s.mark(page);});
    let weak=book.downgrade();
    tab_nav::wheel(&shelf.strip,move ||weak.upgrade());
    crate::keep(&frame,shelf);
    frame
}

impl Shelf {
    // Lines 0 gives the tabs back to the notebook.
    pub fn configure(&self,lines:i32,visible:bool,bottom:bool) {
        let Some(book)=self.book.upgrade() else {return};
        let on=lines>0;
        self.on.set(on);
        book.set_show_tabs(visible && !on);
        self.root.set_visible(visible && on);
        if let Some(frame)=self.frame.upgrade() {
            if bottom {frame.reorder_child_after(&self.root,Some(&book));}
            else {frame.reorder_child_after(&self.root,None::<&gtk::Widget>);}
        }
        self.header.remove_css_class(if bottom {"top"} else {"bottom"});
        self.header.add_css_class(if bottom {"bottom"} else {"top"});
        // The last choice has no limit.
        let most=if lines>=LIMITS {0} else {lines+1};
        if self.lines.imp().most.replace(most)!=most {
            // The arrows depend on the limit as well. Let the next layout report again.
            self.lines.imp().told.set((-1,-1));
            self.lines.layout_changed();
        }
        self.sync(true);
    }

    pub fn frame(&self)->Option<gtk::Widget> {self.frame.upgrade().map(|f|f.upcast())}
    pub fn menu(&self)->&gtk::MenuButton {&self.menu}

    fn arrows(&self) {
        let l=self.lines.imp();
        let (top,total,most)=(l.top.get(),l.total.get(),l.most.get());
        for (i,b) in self.scroll.iter().enumerate() {
            b.set_visible(most>0 && total>most);
            b.set_sensitive(if i==0 {top>0} else {top+most<total});
        }
    }

    fn sync(&self,again:bool) {
        let Some(book)=self.book.upgrade() else {return};
        if !self.on.get() {
            for tab in self.tabs.take() {self.strip.remove(&tab.outer);}
            return;
        }
        let mut old=self.tabs.take();
        let mut tabs=Vec::new();
        for i in 0..book.n_pages() {
            let Some(page)=book.nth_page(Some(i)) else {continue};
            let known=old.iter().position(|t|t.page.upgrade().as_ref()==Some(&page)).map(|i|old.remove(i));
            let fresh=known.is_none();
            let Some(tab)=known.or_else(||self.tab(&book,&page)) else {continue};
            if fresh {self.strip.append(&tab.outer);}
            if fresh || again {tab.paint();}
            tabs.push(tab);
        }
        for tab in old {self.strip.remove(&tab.outer);}
        let mut last=None::<gtk::Box>;
        for tab in &tabs {
            if tab.outer.prev_sibling()!=last.clone().map(|w|w.upcast()) {self.strip.reorder_child_after(&tab.outer,last.as_ref());}
            last=Some(tab.outer.clone());
        }
        self.tabs.replace(tabs);
        if let Some(page)=book.nth_page(book.current_page()) {self.mark(&page);}
    }

    fn mark(&self,page:&gtk::Widget) {
        for tab in self.tabs.borrow().iter() {
            let current=tab.page.upgrade().as_ref()==Some(page);
            if current {tab.outer.set_state_flags(gtk::StateFlags::CHECKED,false);}
            else {tab.outer.unset_state_flags(gtk::StateFlags::CHECKED);}
            tab.outer.update_state(&[gtk::accessible::State::Selected(Some(current))]);
        }
        self.lines.imp().follow.set(true);
        self.lines.layout_changed();
    }

    fn tab(&self,book:&gtk::Notebook,page:&gtk::Widget)->Option<Tab> {
        let from=book.tab_label(page)?;
        let icon=from.first_child().and_downcast::<gtk::Box>()?;
        let title=tab_nav::title(book,page)?;
        let outer:gtk::Box=glib::Object::builder().property("css-name","tab")
            .property("accessible-role",gtk::AccessibleRole::Tab).build();
        // Themes style tabs that can move in their own way.
        outer.add_css_class("reorderable-page");
        let inner=gtk::Box::new(Horizontal,6);
        inner.set_hexpand(true);
        let slot=gtk::Box::new(Horizontal,0);
        let label=gtk::Label::new(None);
        label.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
        label.set_hexpand(true);
        for name in ["label","tooltip-text","css-classes","attributes","width-chars","max-width-chars"] {title.bind_property(name,&label,name).sync_create().build();}
        // Marks of the original, such as for clusters.
        from.bind_property("css-classes",&inner,"css-classes").sync_create().build();
        let close=gtk::Button::with_label("×");
        close.add_css_class("flat");
        close.set_tooltip_text(Some("Close tab"));
        close.set_focus_on_click(false);
        let weak=page.downgrade();
        close.connect_clicked(move |_|if let Some(page)=weak.upgrade() {
            if let Some(book)=detach::home(&page) {crate::close_tab(&book,&page,false);}
        });
        inner.append(&slot);inner.append(&label);inner.append(&close);
        outer.append(&inner);
        // Select on press, as the notebook does. The close button comes first.
        let click=gtk::GestureClick::new();
        click.set_button(1);
        let weak=page.downgrade();
        click.connect_pressed(move |_,_,_,_|if let Some(page)=weak.upgrade() {
            if let Some(book)=detach::home(&page) {tab_nav::select(&book,&page);}
        });
        outer.add_controller(click);
        let weak=page.downgrade();
        crate::on_middle_click(&outer,move ||if let Some(page)=weak.upgrade() {
            if let Some(book)=detach::home(&page) {crate::close_tab(&book,&page,true);}
        });
        let (me,weak)=(self.me.clone(),page.downgrade());
        let watch=icon.connect_notify_local(Some("name"),move |_,_|{
            let (Some(s),Some(page))=(me.upgrade(),weak.upgrade()) else {return};
            let tabs=s.tabs.borrow();
            if let Some(t)=tabs.iter().find(|t|t.page.upgrade().as_ref()==Some(&page)) {t.paint();}
        });
        Some(Tab{page:page.downgrade(),outer,slot,icon,watch:Some(watch)})
    }

    fn visible(&self)->Vec<(gtk::Widget,gtk::Widget)> {
        self.tabs.borrow().iter().filter(|t|t.outer.is_mapped())
            .filter_map(|t|Some((t.page.upgrade()?,t.outer.clone().upcast()))).collect()
    }
    pub fn bar(&self)->Option<gtk::Widget> {Some(self.header.clone().upcast()).filter(|w:&gtk::Widget|w.is_mapped())}
    // The tab at a point of the bar.
    pub fn at(&self,from:&gtk::Widget,x:f64,y:f64)->Option<gtk::Widget> {
        self.visible().into_iter().find(|(_,tab)|{
            from.compute_point(tab,&gtk::graphene::Point::new(x as f32,y as f32)).is_some_and(|p|tab.contains(p.x().into(),p.y().into()))
        }).map(|(page,_)|page)
    }
    pub fn tab_of(&self,page:&gtk::Widget)->Option<gtk::Widget> {
        self.tabs.borrow().iter().find(|t|t.page.upgrade().as_ref()==Some(page)).map(|t|t.outer.clone().upcast())
    }
    // Position for a page among the others, from a point of the bar.
    pub fn place(&self,page:&gtk::Widget,from:&gtk::Widget,x:f64,y:f64)->Option<u32> {
        let p=from.compute_point(&self.strip,&gtk::graphene::Point::new(x as f32,y as f32))?;
        let tabs=self.tabs.borrow();
        let height=self.lines.imp().height.get().max(1);
        let line=(f64::from(p.y())/f64::from(height)).floor() as i32;
        let spots=self.lines.imp().spots.borrow();
        let others:Vec<_>=tabs.iter().zip(spots.iter()).filter(|(t,_)|t.page.upgrade().as_ref()!=Some(page)).map(|(_,&s)|s).collect();
        Some(before(&others,line,p.x().into()))
    }
    // Show where a dragged tab would go. None ends it.
    pub fn hint(&self,target:Option<(&gtk::Widget,u32)>) {
        let tabs=self.tabs.borrow();
        for t in tabs.iter() {for class in ["tf-before","tf-after","tf-moving"] {t.outer.remove_css_class(class);}}
        let Some((page,at))=target else {return};
        let others:Vec<_>=tabs.iter().filter(|t|{
            let moving=t.page.upgrade().as_ref()==Some(page);
            if moving {t.outer.add_css_class("tf-moving");}
            !moving
        }).collect();
        if let Some(t)=others.get(at as usize) {t.outer.add_css_class("tf-before");}
        else if let Some(t)=others.last() {t.outer.add_css_class("tf-after");}
    }
}

fn before(spots:&[(i32,i32,i32)],line:i32,x:f64)->u32 {
    spots.iter().filter(|&&(l,start,width)|l<line || (l==line && f64::from(start)+f64::from(width)/2.<x)).count() as u32
}

impl Tab {
    fn paint(&self) {
        if let Some(old)=self.slot.first_child() {self.slot.remove(&old);}
        let Some(page)=self.page.upgrade() else {return};
        let Some(icon)=detach::home(&page).and_then(|b|b.tab_label(&page)).and_then(|h|h.first_child()) else {return};
        self.slot.append(&terminal::tab_image(icon.widget_name().as_str()));
    }
}

// Preferences: one line, up to 2 or 3 lines, or as many as needed.
pub const LIMITS:i32=3;

#[test]
fn tabs_flow_into_lines() {
    assert_eq!(flow(&[100,100,100],250),[(0,0),(0,100),(1,0)]);
    assert_eq!(flow(&[100,100],200),[(0,0),(0,100)]);
    // A tab wider than the bar gets a line of its own.
    assert_eq!(flow(&[50,300,50],200),[(0,0),(1,0),(2,0)]);
    assert!(flow(&[],200).is_empty());
}
#[test]
fn current_line_stays_in_view() {
    assert_eq!(first(0,2,5,Some(4)),3);
    assert_eq!(first(3,2,5,Some(0)),0);
    assert_eq!(first(2,2,5,Some(3)),2);
    assert_eq!(first(3,2,3,None),1);
    assert_eq!(first(4,1,1,None),0);
}
#[test]
fn drop_position_in_lines() {
    let spots=[(-1,0,100),(0,0,100),(0,100,100),(1,0,100)];
    assert_eq!(before(&spots,0,20.),1);
    assert_eq!(before(&spots,0,70.),2);
    assert_eq!(before(&spots,0,900.),3);
    assert_eq!(before(&spots,1,10.),3);
    assert_eq!(before(&spots,1,90.),4);
}
