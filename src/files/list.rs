// The file list of one side. Only the rows on screen have widgets, so a folder with
// many thousands of files opens at once.
use super::{icons,safe_name,Outcome};
use gtk::{gio,glib,prelude::*,Orientation::Horizontal};
use std::{cell::{Cell,RefCell},cmp::Ordering,collections::{HashMap,HashSet},ffi::{CStr,OsStr,OsString},fs,
    os::unix::fs::MetadataExt,path::Path,rc::Rc};
use crate::sftp;

#[derive(Clone,Copy,PartialEq,Debug)]
pub(super) enum Column {Name,Size,Time,Mode,Owner}
use Column::*;
// Title and a long text, for the width.
const COLUMNS:[(Column,&str,&str);5]=[(Name,"Name","a longer file name.txt"),(Size,"Size","1,023.9 MB"),(Time,"Modified","2026-12-30 22:58"),
    (Mode,"Permissions","rwxrwxrwx"),(Owner,"Owner","www-data:root")];
// All columns without the name, one bit each.
pub(super) const ALL:i32=15;

#[derive(Clone,Copy,PartialEq,Debug)]
pub(super) struct Order {pub column:Column,pub down:bool}
impl Order {
    pub fn number(self)->i32 {self.column as i32*2+i32::from(self.down)}
    pub fn from(n:i32)->Self {
        let column=usize::try_from(n/2).ok().and_then(|i|COLUMNS.get(i)).map_or(Name,|c|c.0);
        Self{column,down:n%2==1}
    }
}

#[derive(Clone,PartialEq,Debug)]
pub(super) struct Entry {
    pub name:OsString,
    pub folder:bool,
    pub link:bool,
    // Where a link leads, and if that is a folder. Empty if nobody asked.
    pub target:String,
    pub leads:bool,
    pub size:u64,
    time:i64,
    // Zero if the attributes are not known.
    mode:u32,
    owner:String,
    key:glib::FilenameCollationKey,
}
impl Entry {
    fn new(name:OsString,mode:u32,size:u64,time:i64)->Self {
        let kind=mode & libc::S_IFMT;
        Self{key:name.to_string_lossy().to_lowercase().into(),name,folder:kind==libc::S_IFDIR,link:kind==libc::S_IFLNK,
            target:String::new(),leads:false,size,time,mode,owner:String::new()}
    }
    pub fn from(item:sftp::Item)->Self {
        let a=item.attrs;
        let mut e=Self::new(item.name,a.mode.unwrap_or(0),a.size.unwrap_or(0),a.times.map_or(0,|t|t.1.into()));
        e.owner=match (item.owner,a.owner) {
            (Some((user,group)),_)=>pair(&user,&group),
            (None,Some((user,group)))=>pair(&user.to_string(),&group.to_string()),
            _=>String::new(),
        };
        if let Some((to,folder))=item.link {e.target=to;e.leads=folder;}
        e
    }
    // Folders and links to folders come first.
    fn group(&self)->bool {!(self.folder || self.leads)}
    fn compare(&self,other:&Self,order:Order)->Ordering {
        let turn=|o:Ordering|if order.down {o.reverse()} else {o};
        let name=||self.key.cmp(&other.key).then_with(||self.name.cmp(&other.name));
        let first=match order.column {
            Name=>return self.group().cmp(&other.group()).then_with(||turn(name())),
            // A folder has no size of its own.
            Size=>if self.folder || other.folder {Ordering::Equal} else {self.size.cmp(&other.size)},
            Time=>self.time.cmp(&other.time),
            Mode=>(self.mode&0o7777).cmp(&(other.mode&0o7777)),
            Owner=>self.owner.cmp(&other.owner),
        };
        self.group().cmp(&other.group()).then_with(||turn(first)).then_with(name)
    }
    fn text(&self,column:Column)->String {
        match column {
            Name if self.target.is_empty()=>self.name.to_string_lossy().into_owned(),
            Name=>format!("{} → {}",self.name.to_string_lossy(),self.target),
            _ if self.mode==0=>String::new(),
            Size if self.folder || self.link=>String::new(),
            Size=>glib::format_size(self.size).into(),
            Time=>glib::DateTime::from_unix_local(self.time).and_then(|t|t.format("%Y-%m-%d %H:%M")).map_or(String::new(),Into::into),
            Mode=>rights(self.mode),
            Owner=>self.owner.clone(),
        }
    }
}

fn pair(user:&str,group:&str)->String {if user==group {user.to_owned()} else {format!("{user}:{group}")}}

// rwxr-xr-x, with s and t for the special bits
fn rights(mode:u32)->String {
    (0..9).map(|i| {
        let on=mode & (0o400>>i)!=0;
        let special=i%3==2 && mode & (0o4000>>(i/3))!=0;
        match (special,on,i) {
            (true,true,8)=>'t',(true,false,8)=>'T',(true,true,_)=>'s',(true,false,_)=>'S',
            (false,true,_)=>['r','w','x'][i%3],_=>'-',
        }
    }).collect()
}

// Read a folder without following any link. Through a mounted server, a link would
// lead to a file on this computer.
pub(super) fn read(dir:&Path,cancel:&gio::Cancellable)->Outcome<Vec<Entry>> {
    collect(dir,cancel,|user,group|pair(&user.to_string(),&group.to_string()))
}
// The same for this computer, with names of users and with the ends of links.
pub(super) fn local(dir:&Path,cancel:&gio::Cancellable)->Outcome<Vec<Entry>> {
    let mut known=HashMap::new();
    let mut name=|id:u32,group:bool|known.entry((id,group)).or_insert_with(||account(id,group)).clone();
    let mut entries=collect(dir,cancel,|user,group|pair(&name(user,false),&name(group,true)))?;
    for e in entries.iter_mut().filter(|e|e.link) {
        let path=dir.join(&e.name);
        if let Ok(to)=fs::read_link(&path) {e.target=to.to_string_lossy().into_owned();}
        e.leads=fs::metadata(&path).is_ok_and(|m|m.is_dir());
    }
    Ok(entries)
}
fn collect(dir:&Path,cancel:&gio::Cancellable,mut owner:impl FnMut(u32,u32)->String)->Outcome<Vec<Entry>> {
    use std::io::ErrorKind::{NotFound,PermissionDenied};
    let mut entries=Vec::new();
    for item in fs::read_dir(dir).map_err(|e|e.to_string())? {
        if cancel.is_cancelled() {return Err("Cancelled".into());}
        let item=item.map_err(|e|e.to_string())?;
        let name=item.file_name();
        if !safe_name(Path::new(&name)) {return Err("Invalid directory entry".into());}
        entries.push(match item.metadata() {
            Ok(m)=>{
                let mut e=Entry::new(name,m.mode(),m.len(),m.mtime());
                e.owner=owner(m.uid(),m.gid());
                e
            }
            // Somebody removed it, or did not give access.
            Err(e) if e.kind()==NotFound=>continue,
            Err(e) if e.kind()==PermissionDenied=>{
                let mut unknown=Entry::new(name,0,0,0);
                if let Ok(kind)=item.file_type() {unknown.folder=kind.is_dir();unknown.link=kind.is_symlink();}
                unknown
            }
            Err(e)=>return Err(e.to_string()),
        });
    }
    sort(&mut entries,Order{column:Name,down:false});
    Ok(entries)
}
fn account(id:u32,group:bool)->String {
    let mut buf=vec![0 as libc::c_char;16384];
    // SAFETY: both calls write only into the record and the buffer given here.
    let name=unsafe {
        if group {
            let (mut record,mut found)=(std::mem::zeroed::<libc::group>(),std::ptr::null_mut());
            libc::getgrgid_r(id,&mut record,buf.as_mut_ptr(),buf.len(),&mut found);
            if found.is_null() {None} else {Some(CStr::from_ptr(record.gr_name))}
        } else {
            let (mut record,mut found)=(std::mem::zeroed::<libc::passwd>(),std::ptr::null_mut());
            libc::getpwuid_r(id,&mut record,buf.as_mut_ptr(),buf.len(),&mut found);
            if found.is_null() {None} else {Some(CStr::from_ptr(record.pw_name))}
        }
    };
    name.map_or_else(||id.to_string(),|n|n.to_string_lossy().into_owned())
}

pub(super) fn sort(entries:&mut [Entry],order:Order) {entries.sort_by(|a,b|a.compare(b,order));}

fn entry(object:&glib::Object)->std::cell::Ref<'_,Entry> {object.downcast_ref::<glib::BoxedAnyObject>().expect("file entry").borrow()}

pub(super) struct List {
    pub view:gtk::ColumnView,
    // The part below the titles.
    pub rows:gtk::Widget,
    pub scroll:gtk::ScrolledWindow,
    store:gio::ListStore,
    picked:gtk::MultiSelection,
    columns:Vec<gtk::ColumnViewColumn>,
    cells:Rc<RefCell<Vec<(glib::WeakRef<gtk::Widget>,glib::WeakRef<gtk::ListItem>)>>>,
    order:Cell<Order>,
    wanted:Cell<i32>,
    queued:Cell<bool>,
}
impl List {
    // The user can sort and choose columns. `keep` saves both numbers.
    pub fn new(order:Order,wanted:i32,keep:impl Fn(i32,i32)+'static)->Rc<Self> {
        let store=gio::ListStore::new::<glib::BoxedAnyObject>();
        let picked=gtk::MultiSelection::new(Some(store.clone()));
        let view=gtk::ColumnView::new(Some(picked.clone()));
        view.set_reorderable(false);
        view.add_css_class("tf-files");
        let cells=Rc::new(RefCell::new(Vec::new()));
        let columns:Vec<_>=COLUMNS.iter().map(|&(column,title,_)|{
            let c=gtk::ColumnViewColumn::new(Some(title),Some(factory(column,&cells)));
            c.set_resizable(true);
            c.set_expand(column==Name);
            // GTK only shows the arrow. The list sorts itself, folders first.
            c.set_sorter(Some(&gtk::CustomSorter::new(|_,_|gtk::Ordering::Equal)));
            c.set_visible(matches!(column,Name|Size));
            view.append_column(&c);
            c
        }).collect();
        let rows=view.last_child().expect("rows of the list");
        // A scroll bar on top of the last column would hide its text.
        let scroll=gtk::ScrolledWindow::builder().child(&view).vexpand(true).has_frame(true).overlay_scrolling(false).build();
        let me=Rc::new(Self{view,rows,scroll,store,picked,columns,cells,order:Cell::new(order),wanted:Cell::new(wanted),queued:Cell::new(false)});
        let index=order.column as usize;
        me.view.sort_by_column(Some(&me.columns[index]),if order.down {gtk::SortType::Descending} else {gtk::SortType::Ascending});
        let keep=Rc::new(keep);
        let (weak,save)=(Rc::downgrade(&me),keep.clone());
        me.view.sorter().expect("sorter of the list").connect_changed(move |sorter,_|{
            let (Some(me),Some(sorter))=(weak.upgrade(),sorter.downcast_ref::<gtk::ColumnViewSorter>()) else {return};
            let Some(index)=sorter.primary_sort_column().and_then(|c|me.columns.iter().position(|x|*x==c)) else {return};
            let order=Order{column:COLUMNS[index].0,down:sorter.primary_sort_order()==gtk::SortType::Descending};
            if me.order.replace(order)==order {return;}
            me.store.sort(|a,b|entry(a).compare(&entry(b),order));
            save(order.number(),me.wanted.get());
        });
        me.menu(keep);
        // Leave out the columns for which there is no room.
        let weak=Rc::downgrade(&me);
        me.scroll.hadjustment().connect_page_size_notify(move |_|if let Some(me)=weak.upgrade() {me.fit_soon();});
        me
    }
    // A right click on the titles chooses the columns.
    fn menu(self:&Rc<Self>,keep:Rc<impl Fn(i32,i32)+'static>) {
        let menu=gio::Menu::new();
        let actions=gio::SimpleActionGroup::new();
        for (i,(_,title,_)) in COLUMNS.iter().enumerate().skip(1) {
            let id=format!("show-{i}");
            menu.append(Some(title),Some(&format!("columns.{id}")));
            let bit=1<<(i-1);
            let action=gio::SimpleAction::new_stateful(&id,None,&(self.wanted.get() & bit!=0).to_variant());
            let (weak,keep)=(Rc::downgrade(self),keep.clone());
            action.connect_activate(move |action,_|{
                let Some(me)=weak.upgrade() else {return};
                me.wanted.set(me.wanted.get() ^ bit);
                action.set_state(&(me.wanted.get() & bit!=0).to_variant());
                me.fit();
                keep(me.order.get().number(),me.wanted.get());
            });
            actions.add_action(&action);
        }
        self.view.insert_action_group("columns",Some(&actions));
        for c in &self.columns {c.set_header_menu(Some(&menu));}
    }
    fn fit_soon(self:&Rc<Self>) {
        if self.queued.replace(true) {return;}
        let weak=Rc::downgrade(self);
        // Not while GTK gives all widgets their places.
        glib::idle_add_local_once(move ||if let Some(me)=weak.upgrade() {me.queued.set(false);me.fit();});
    }
    fn fit(&self) {
        let width=|text:&str|self.view.create_pango_layout(Some(text)).pixel_size().0;
        let mut left=self.scroll.hadjustment().page_size() as i32-width(COLUMNS[0].2)-44;
        if left+44<=0 {return;}
        for (i,c) in self.columns.iter().enumerate().skip(1) {
            // The title needs room for the arrow.
            if c.fixed_width()<0 {c.set_fixed_width(width(COLUMNS[i].2).max(width(COLUMNS[i].1)+18)+18);}
            let mut show=self.wanted.get() & 1<<(i-1)!=0;
            if show {
                left-=c.fixed_width();
                show=left>=0;
            }
            if c.is_visible()!=show {c.set_visible(show);}
        }
    }

    // A new folder starts at the top, or at the entry `at`. The same folder again
    // keeps the selection and the place.
    pub fn show(&self,mut entries:Vec<Entry>,fresh:bool,at:Option<&OsStr>) {
        sort(&mut entries,self.order.get());
        let focus=self.view.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN);
        let count=self.store.n_items() as usize;
        let same=|i:usize,e:&Entry|self.store.item(i as u32).is_some_and(|o|*entry(&o)==*e);
        let (mut start,mut end)=(0,0);
        if !fresh {
            while start<count.min(entries.len()) && same(start,&entries[start]) {start+=1;}
            while end<count.min(entries.len())-start && same(count-1-end,&entries[entries.len()-1-end]) {end+=1;}
        }
        let (old,new)=(count-start-end,entries.len()-start-end);
        if old+new>0 {
            let mut names=HashSet::new();
            if !fresh {
                for i in start..start+old {
                    if self.picked.is_selected(i as u32) {if let Some(o)=self.store.item(i as u32) {names.insert(entry(&o).name.clone());}}
                }
            }
            let change:Vec<_>=entries.drain(start..start+new).collect();
            let again=gtk::Bitset::new_empty();
            for (i,e) in change.iter().enumerate() {if names.contains(&e.name) {again.add((start+i) as u32);}}
            let change:Vec<_>=change.into_iter().map(glib::BoxedAnyObject::new).collect();
            self.store.splice(start as u32,old as u32,&change);
            if !again.is_empty() {self.picked.set_selection(&again,&again);}
        }
        let total=self.store.n_items();
        if fresh && total>0 {
            let place=at.and_then(|name|(0..total).find(|i|self.store.item(*i).is_some_and(|o|entry(&o).name==name)));
            let flags=if place.is_some() {gtk::ListScrollFlags::FOCUS|gtk::ListScrollFlags::SELECT} else {gtk::ListScrollFlags::FOCUS};
            self.view.scroll_to(place.unwrap_or(0),None,flags,None);
        }
        // The row with the focus may be gone.
        if focus && !self.view.state_flags().contains(gtk::StateFlags::FOCUS_WITHIN) {self.view.grab_focus();}
    }
    pub fn clear(&self) {self.store.remove_all();}
    pub fn get(&self,position:u32)->Option<Entry> {self.store.item(position).map(|o|entry(&o).clone())}
    pub fn selection(&self)->Vec<OsString> {
        let set=self.picked.selection();
        let mut names=Vec::new();
        if let Some((iter,first))=gtk::BitsetIter::init_first(&set) {
            for i in std::iter::once(first).chain(iter) {names.extend(self.get(i).map(|e|e.name));}
        }
        names
    }
    // The row under the pointer becomes the selection, unless it is a part of it.
    pub fn point(&self,x:f64,y:f64)->bool {
        let mut part=self.rows.pick(x,y,gtk::PickFlags::DEFAULT);
        while let Some(w)=part.take_if(|w|w.css_name()!="row") {part=w.parent().filter(|p|*p!=self.rows);}
        let found=part.and_then(|row|self.cells.borrow().iter().find_map(|(cell,item)|{
            cell.upgrade().filter(|c|c.is_ancestor(&row)).and_then(|_|item.upgrade()).map(|i|i.position())
        }));
        match found {
            Some(i)=>{if !self.picked.is_selected(i) {self.picked.select_item(i,true);}}
            None=>{self.picked.unselect_all();}
        }
        found.is_some()
    }
}

type Cells=Rc<RefCell<Vec<(glib::WeakRef<gtk::Widget>,glib::WeakRef<gtk::ListItem>)>>>;
fn factory(column:Column,cells:&Cells)->gtk::SignalListItemFactory {
    let factory=gtk::SignalListItemFactory::new();
    let known=cells.clone();
    factory.connect_setup(move |_,item|{
        let Some(item)=item.downcast_ref::<gtk::ListItem>() else {return};
        let label=gtk::Label::new(None);
        label.set_single_line_mode(true);
        label.set_xalign(if column==Size {1.} else {0.});
        label.set_hexpand(true);
        label.set_ellipsize(if matches!(column,Name) {gtk::pango::EllipsizeMode::Middle} else {gtk::pango::EllipsizeMode::End});
        let cell=gtk::Box::new(Horizontal,6);
        if column==Name {cell.append(&icons::blank());} else {label.add_css_class("dim-label");}
        cell.append(&label);
        item.set_child(Some(&cell));
        known.borrow_mut().push((cell.upcast_ref::<gtk::Widget>().downgrade(),item.downgrade()));
    });
    factory.connect_bind(move |_,item|{
        let Some(item)=item.downcast_ref::<gtk::ListItem>() else {return};
        let (Some(cell),Some(object))=(item.child(),item.item()) else {return};
        let Some(label)=cell.last_child().and_downcast::<gtk::Label>() else {return};
        let entry=entry(&object);
        let text=entry.text(column);
        match column {
            Name=>{
                if let Some(icon)=cell.first_child().and_downcast::<gtk::Image>() {icons::file(&icon,&entry.name.to_string_lossy(),entry.folder || entry.leads,entry.link);}
                label.set_ellipsize(if entry.target.is_empty() {gtk::pango::EllipsizeMode::Middle} else {gtk::pango::EllipsizeMode::End});
                label.set_tooltip_text(Some(&text));
            }
            Mode if !text.is_empty()=>label.set_tooltip_text(Some(&format!("{:03o}",entry.mode&0o7777))),
            Owner if !text.is_empty()=>label.set_tooltip_text(Some(&text)),
            _=>(),
        }
        label.set_text(&text);
    });
    let known=cells.clone();
    factory.connect_teardown(move |_,item|{
        let Some(item)=item.downcast_ref::<gtk::ListItem>() else {return};
        known.borrow_mut().retain(|(_,i)|i.upgrade().is_some_and(|i|i!=*item));
    });
    factory
}

#[cfg(test)]
mod tests {
    use super::*;
    fn file(name:&str,size:u64,time:i64)->Entry {Entry::new(name.into(),0o100644,size,time)}
    fn dir(name:&str,time:i64)->Entry {Entry::new(name.into(),0o040755,4096,time)}
    #[test]
    fn orders() {
        let mut link=Entry::new("current".into(),0o120777,9,5);
        (link.target,link.leads)=("releases/7".into(),true);
        let mut all=vec![file("b10.txt",5,30),file("B2.txt",900,10),dir("zoo",20),link,dir("apps",40),file("a.txt",5,20)];
        let mut order=|column,down|{sort(&mut all,Order{column,down});all.iter().map(|e|e.name.to_string_lossy().into_owned()).collect::<Vec<_>>().join(" ")};
        // Folders stay first in each order, and equal ones follow their names.
        assert_eq!(order(Name,false),"apps current zoo a.txt B2.txt b10.txt");
        assert_eq!(order(Name,true),"zoo current apps b10.txt B2.txt a.txt");
        assert_eq!(order(Size,false),"apps current zoo a.txt b10.txt B2.txt");
        assert_eq!(order(Size,true),"apps current zoo B2.txt a.txt b10.txt");
        assert_eq!(order(Time,false),"current zoo apps B2.txt a.txt b10.txt");
        assert_eq!(order(Time,true),"apps zoo current b10.txt a.txt B2.txt");
        for n in 0..10 {assert_eq!(Order::from(n).number(),n);}
        for n in [-7,-1,10,99] {assert_eq!(Order::from(n).column,Name);}
    }
    #[test]
    fn texts() {
        assert_eq!([0o100755,0o104755,0o102644,0o041777,0o041776,0o100000].map(rights),
            ["rwxr-xr-x","rwsr-xr-x","rw-r-Sr--","rwxrwxrwt","rwxrwxrwT","---------"]);
        let e=file("x",1_500_000,0);
        assert_eq!((e.text(Size),e.text(Mode)),(glib::format_size(1_500_000).to_string(),"rw-r--r--".into()));
        assert_eq!(e.text(Time).len(),16);
        assert_eq!((dir("d",0).text(Size),pair("root","root"),pair("root","adm")),(String::new(),"root".into(),"root:adm".into()));
        let unknown=Entry::new("secret".into(),0,0,0);
        for c in [Size,Time,Mode,Owner] {assert_eq!(unknown.text(c),"");}
        assert_eq!((account(0,false),account(u32::MAX-7,true)),("root".into(),(u32::MAX-7).to_string()));
    }
    #[test]
    fn links_are_not_followed_when_reading() {
        let root=tempfile::tempdir().unwrap();
        let p=root.path();
        fs::create_dir(p.join("sub")).unwrap();
        fs::write(p.join("plain"),"12345").unwrap();
        for (to,name) in [("sub","to-folder"),("plain","to-file"),("missing","broken")] {std::os::unix::fs::symlink(to,p.join(name)).unwrap();}
        let stop=gio::Cancellable::new();
        let plain=read(p,&stop).unwrap();
        assert_eq!(plain.len(),5);
        assert!(plain.iter().filter(|e|e.link).all(|e|!e.folder && !e.leads && e.target.is_empty()));
        let named=local(p,&stop).unwrap();
        let get=|n:&str|named.iter().find(|e|e.name==n).unwrap();
        assert_eq!((get("to-folder").leads,get("to-file").leads,get("broken").leads),(true,false,false));
        assert_eq!((get("broken").text(Name),get("plain").size),("broken → missing".into(),5));
        assert!(!get("plain").owner.is_empty());
        stop.cancel();
        assert!(read(p,&stop).is_err() && read(&p.join("missing"),&gio::Cancellable::new()).is_err());
    }
}
