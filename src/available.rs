// Which menu items can do something now. The others are greyed out, together
// with their toolbar buttons and entries in context menus.
use crate::{detach,session::Remote,Ui};
use gtk::{gio,glib,prelude::*};
use std::cell::{Cell,RefCell};

type Check=Box<dyn Fn(&str)->bool>;
thread_local! {
    static PAGES:RefCell<Vec<(glib::WeakRef<gtk::Widget>,std::rc::Rc<Check>)>>=const {RefCell::new(Vec::new())};
}

// A tab says which of its own actions work. Without an answer none do.
pub fn provide(page:&impl IsA<gtk::Widget>,check:impl Fn(&str)->bool+'static) {
    PAGES.with(|p|p.borrow_mut().push((page.upcast_ref().downgrade(),std::rc::Rc::new(Box::new(check)))));
    soon();
}
fn can(page:&gtk::Widget,id:&str)->bool {
    let check=PAGES.with(|p|{
        let mut pages=p.borrow_mut();
        pages.retain(|(w,_)|w.upgrade().is_some());
        pages.iter().find(|(w,_)|w.upgrade().as_ref()==Some(page)).map(|(_,c)|c.clone())
    });
    check.is_some_and(|c|c(id))
}

// What the sidebar selection is.
#[derive(Clone,Copy,PartialEq,Debug)]
enum Row {None,Folder,Ssh,Other}
fn row(remote:Option<Option<&Remote>>)->Row {
    match remote {
        None=>Row::None,
        Some(None)=>Row::Folder,
        Some(Some(r)) if !r.custom() && r.rdp.is_none()=>Row::Ssh,
        Some(Some(_))=>Row::Other,
    }
}

struct Now<'a> {row:Row,folders:bool,history:bool,windows:bool,tabs:bool,page:&'a dyn Fn(&str)->bool}
impl Now<'_> {
    fn allows(&self,id:&str)->bool {
        match id {
            "connect"|"edit"|"delete"=>self.row!=Row::None,
            "duplicate"|"favorite"=>matches!(self.row,Row::Ssh|Row::Other),
            "sftp-selected"=>self.row==Row::Ssh,
            "expand"|"collapse"=>self.folders,
            "clear-history"=>self.history,
            "attach-all"=>self.windows,
            "detach-tab"|"find-tab"|"close"=>self.tabs,
            "host-right"|"host-below"=>self.row==Row::Ssh && (self.page)("other"),
            "right"|"below"|"clone-session"|"reconnect"|"close-pane"|"larger"|"smaller"|"reset"
                |"copy"|"paste"|"current-log"|"pause-log"=>(self.page)(id),
            _=>true,
        }
    }
}

// Says why a shortcut did nothing.
pub fn reason(id:&str)->&'static str {
    match id {
        "connect"|"edit"|"delete"=>"Select a connection or folder first",
        "duplicate"|"favorite"=>"Select a connection first",
        "sftp-selected"=>"Select an SSH connection first",
        "host-right"|"host-below"=>"Select a saved SSH connection and open a terminal tab first",
        "reconnect"=>"This session is still running, or no terminal tab is open",
        "pause-log"|"current-log"=>"This tab has no recording",
        "detach-tab"|"find-tab"|"close"=>"No tab is open",
        _=>"Open a terminal tab first",
    }
}

// Something changed that can matter here. Several changes in a row need one look.
pub fn soon() {
    thread_local! {static QUEUED:Cell<bool>=const {Cell::new(false)};}
    if QUEUED.with(|q|q.replace(true)) {return;}
    glib::idle_add_local_once(||{
        QUEUED.with(|q|q.set(false));
        crate::zoom::with_owner(update);
    });
}
pub fn update(ui:&Ui) {
    let selected=ui.selected();
    let row=row(selected.as_ref().map(|x|x.remote.as_ref()));
    let folders=ui.index.borrow().items.iter().any(|x|x.remote.is_none());
    let history=!ui.history.borrow().is_empty();
    let books=detach::books();
    let windows=books.iter().any(detach::detached);
    for book in &books {
        let Some(window)=detach::window_of(book) else {continue};
        let current=book.nth_page(book.current_page());
        let page=|id:&str|current.as_ref().is_some_and(|p|can(p,id));
        let now=Now{row,folders,history,windows,tabs:current.is_some(),page:&page};
        for id in window.list_actions() {
            if let Some(action)=window.lookup_action(&id).and_downcast::<gio::SimpleAction>() {action.set_enabled(now.allows(&id));}
        }
    }
}

#[test]
fn rules() {
    let (none,all)=(|_:&str|false,|_:&str|true);
    let empty=Now{row:Row::None,folders:false,history:false,windows:false,tabs:false,page:&none};
    for id in ["connect","edit","delete","duplicate","favorite","sftp-selected","expand","collapse","clear-history","attach-all",
        "detach-tab","close","host-right","right","reconnect","copy","paste","larger"] {assert!(!empty.allows(id),"{id}");}
    for id in ["new","folder","quick","local","sftp","sftp-other","preferences","quit","about","clusters","fullscreen","find","commands",
        "session-logs","log-folder","export-config","toolbar","dark"] {assert!(empty.allows(id),"{id}");}
    let folder=Now{row:Row::Folder,folders:true,history:true,windows:true,tabs:true,page:&all};
    for id in ["connect","edit","delete","expand","clear-history","attach-all","close","right"] {assert!(folder.allows(id),"{id}");}
    for id in ["duplicate","favorite","sftp-selected","host-right"] {assert!(!folder.allows(id),"{id}");}
    assert!(Now{row:Row::Ssh,..folder}.allows("host-right"));
    let ssh=Remote::parse("me@lab","").unwrap();
    let mut desk=ssh.clone();
    desk.rdp=Some("me".into());
    assert_eq!([row(None),row(Some(None)),row(Some(Some(&ssh))),row(Some(Some(&desk))),row(Some(Some(&Remote::local_profile())))],
        [Row::None,Row::Folder,Row::Ssh,Row::Other,Row::Other]);
}
