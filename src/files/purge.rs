// Delete files and whole folders. All steps start from an open folder and never
// follow a link. On a mounted server a link could lead to a local file, and the
// server could swap a folder for a link while the deletion runs.
use super::Outcome;
use gtk::{gio,prelude::*};
use std::{ffi::{CString,OsStr,OsString},io,os::{fd::{AsRawFd,FromRawFd,OwnedFd},unix::ffi::OsStrExt},path::{Component,Path}};

const DEPTH:usize=256;
const DETAILS:usize=200;

#[derive(Default,Clone,Copy,PartialEq,Debug)]
pub struct Found {pub files:u64,pub folders:u64,pub bytes:u64,pub unread:u64}

// What each selected item was when the person agreed. Only a folder that had
// contents may lose contents, so nothing added later to an empty folder goes.
#[derive(Clone,Copy,PartialEq,Debug)]
pub enum Kind {Other,Empty,Full}

struct Dir {fd:OwnedFd,device:u64}

fn name(text:&OsStr)->io::Result<CString> {CString::new(text.as_bytes()).map_err(|_|io::ErrorKind::InvalidInput.into())}
fn done(code:libc::c_int)->io::Result<()> {if code<0 {Err(io::Error::last_os_error())} else {Ok(())}}

impl Dir {
    fn open(parent:libc::c_int,text:&OsStr,links:libc::c_int)->io::Result<Self> {
        let text=name(text)?;
        let fd=unsafe {
            let fd=libc::openat(parent,text.as_ptr(),libc::O_RDONLY|libc::O_DIRECTORY|libc::O_CLOEXEC|links);
            done(fd)?;
            OwnedFd::from_raw_fd(fd)
        };
        let mut stat:libc::stat=unsafe {std::mem::zeroed()};
        done(unsafe {libc::fstat(fd.as_raw_fd(),&mut stat)})?;
        Ok(Self{fd,device:stat.st_dev as u64})
    }
    fn enter(&self,text:&OsStr)->io::Result<Self> {
        let next=Self::open(self.fd.as_raw_fd(),text,libc::O_NOFOLLOW)?;
        if next.device!=self.device {return Err(io::Error::other("Another disk or share is mounted here"));}
        Ok(next)
    }
    fn names(&self)->io::Result<Vec<OsString>> {
        std::fs::read_dir(format!("/proc/self/fd/{}",self.fd.as_raw_fd()))?.map(|e|Ok(e?.file_name())).collect()
    }
    fn stat(&self,text:&OsStr)->io::Result<libc::stat> {
        let text=name(text)?;
        let mut stat:libc::stat=unsafe {std::mem::zeroed()};
        done(unsafe {libc::fstatat(self.fd.as_raw_fd(),text.as_ptr(),&mut stat,libc::AT_SYMLINK_NOFOLLOW)})?;
        Ok(stat)
    }
    fn unlink(&self,text:&OsStr,folder:bool)->io::Result<()> {
        let text=name(text)?;
        done(unsafe {libc::unlinkat(self.fd.as_raw_fd(),text.as_ptr(),if folder {libc::AT_REMOVEDIR} else {0})})
    }
}
fn is_dir(stat:&libc::stat)->bool {stat.st_mode & libc::S_IFMT==libc::S_IFDIR}

// The folder that holds the selection. Below a mount, no part may be a link.
fn holder(mount:Option<&Path>,path:&Path)->Outcome<Dir> {
    let start=mount.unwrap_or(path);
    let mut dir=Dir::open(libc::AT_FDCWD,start.as_os_str(),0).map_err(|e|e.to_string())?;
    if mount.is_some() {
        for part in path.strip_prefix(start).map_err(|_|"Outside the current mount")?.components() {
            let Component::Normal(text)=part else {return Err("Invalid path".into())};
            dir=dir.enter(text).map_err(|e|e.to_string())?;
        }
    }
    Ok(dir)
}

pub struct Task<'a> {
    pub cancel:&'a gio::Cancellable,
    // Reports progress, at most a few times per second.
    pub tell:&'a dyn Fn(u64),
    pub live:&'a dyn Fn()->bool,
    last:std::time::Instant,
    pub removed:u64,
    pub errors:Vec<String>,
    pub failed:u64,
    stopped:bool,
}
impl<'a> Task<'a> {
    pub fn new(cancel:&'a gio::Cancellable,tell:&'a dyn Fn(u64),live:&'a dyn Fn()->bool)->Self {
        Self{cancel,tell,live,last:std::time::Instant::now(),removed:0,errors:Vec::new(),failed:0,stopped:false}
    }
    fn go(&mut self)->bool {
        if self.cancel.is_cancelled() {self.stopped=true;}
        !self.stopped
    }
    fn progress(&mut self,count:u64) {
        if self.last.elapsed().as_millis()<200 {return;}
        self.last=std::time::Instant::now();
        (self.tell)(count);
    }
    fn fail(&mut self,path:&Path,error:impl std::fmt::Display) {
        self.failed+=1;
        if self.errors.len()<DETAILS {self.errors.push(format!("{path:?} · {error}"));}
        if !(self.live)() {
            self.stopped=true;
            self.errors.push("SSHFS disconnected. The remaining items were not attempted.".into());
        }
    }

    fn count(&mut self,dir:&Dir,found:&mut Found,depth:usize) {
        let Ok(names)=dir.names() else {found.unread+=1;return;};
        for text in names {
            if !self.go() {return;}
            let Ok(stat)=dir.stat(&text) else {found.unread+=1;continue;};
            if is_dir(&stat) {
                found.folders+=1;
                match dir.enter(&text) {
                    Ok(next) if depth<DEPTH=>self.count(&next,found,depth+1),
                    _=>found.unread+=1,
                }
            } else {found.files+=1;found.bytes+=stat.st_size.max(0) as u64;}
            self.progress(found.files+found.folders);
        }
    }

    // A selected item, as far as the person agreed to it.
    fn selected(&mut self,dir:&Dir,text:&OsStr,kind:Kind)->bool {
        if !self.go() {return false;}
        let path=Path::new(text);
        let stat=match dir.stat(text) {Ok(s)=>s,Err(e)=>{self.fail(path,e);return false;}};
        if is_dir(&stat)!=(kind!=Kind::Other) {self.fail(path,"Changed after you confirmed. Not deleted.");return false;}
        if kind!=Kind::Empty {return self.erase(dir,text,path,0);}
        match dir.unlink(text,true) {
            Ok(())=>{self.removed+=1;true}
            Err(e) if matches!(e.raw_os_error(),Some(libc::ENOTEMPTY|libc::EEXIST))=>{
                self.fail(path,"Something was added after you confirmed. Not deleted.");false
            }
            Err(e)=>{self.fail(path,e);false}
        }
    }

    // True if the item is gone.
    fn erase(&mut self,dir:&Dir,text:&OsStr,path:&Path,depth:usize)->bool {
        if !self.go() {return false;}
        let stat=match dir.stat(text) {Ok(s)=>s,Err(e)=>{self.fail(path,e);return false;}};
        let folder=is_dir(&stat);
        if folder {
            if depth>=DEPTH {self.fail(path,"Too many nested folders");return false;}
            let inside=dir.enter(text).and_then(|next|Ok((next.names()?,next)));
            let (names,next)=match inside {Ok(v)=>v,Err(e)=>{self.fail(path,e);return false;}};
            let mut all=true;
            for text in names {all&=self.erase(&next,&text,&path.join(&text),depth+1);}
            if !all {return false;}
        }
        match dir.unlink(text,folder) {
            Ok(())=>{self.removed+=1;self.progress(self.removed);true}
            Err(e)=>{self.fail(path,e);false}
        }
    }
}

// What the selected folders contain. The folders themselves do not count.
pub fn measure(mount:Option<&Path>,dir:&Path,names:&[OsString],task:&mut Task)->Outcome<(Found,Vec<Kind>)> {
    let top=holder(mount,dir)?;
    let mut found=Found::default();
    let mut kinds=Vec::with_capacity(names.len());
    for text in names {
        let stat=top.stat(text).map_err(|e|format!("{text:?} · {e}"))?;
        if is_dir(&stat) {
            let mut inside=Found::default();
            task.count(&top.enter(text).map_err(|e|format!("{text:?} · {e}"))?,&mut inside,1);
            kinds.push(if inside==Found::default() {Kind::Empty} else {Kind::Full});
            found.files+=inside.files;found.folders+=inside.folders;found.bytes+=inside.bytes;found.unread+=inside.unread;
        } else {kinds.push(Kind::Other);}
        if task.cancel.is_cancelled() {return Err("Cancelled".into());}
    }
    Ok((found,kinds))
}

// The number of selected items that are gone completely.
pub fn remove(mount:Option<&Path>,dir:&Path,names:&[OsString],kinds:&[Kind],task:&mut Task)->Outcome<usize> {
    if kinds.len()!=names.len() {return Err("Selection changed".into());}
    let top=holder(mount,dir)?;
    Ok(names.iter().zip(kinds).filter(|(text,kind)|task.selected(&top,text,**kind)).count())
}

// A slip here would cost more than the click that it saves.
pub fn refuse(root:bool,dir:&Path,names:&[OsString],home:&Path)->Option<&'static str> {
    if root {return Some("Folders directly under / with files in them cannot be deleted here. Use a terminal.");}
    names.iter().any(|text|home.starts_with(dir.join(text))).then_some("Your home folder cannot be deleted here.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs,os::unix::fs::symlink};
    fn names(list:&[&str])->Vec<OsString> {list.iter().map(|s|s.into()).collect()}
    #[test]
    fn folders_go_and_links_do_not_lead_out() {
        let temp=tempfile::tempdir().unwrap();
        let (dir,out)=(temp.path().join("dir"),temp.path().join("outside"));
        fs::create_dir_all(dir.join("a/b/c")).unwrap();
        fs::create_dir(&out).unwrap();
        fs::write(out.join("keep"),"keep").unwrap();
        fs::write(dir.join("a/one"),"1234").unwrap();
        fs::write(dir.join("a/b/\u{fa}j n\"ame"),"12").unwrap();
        symlink(&out,dir.join("a/b/link")).unwrap();
        symlink("gone",dir.join("a/broken")).unwrap();
        symlink(&out,dir.join("toplink")).unwrap();
        fs::write(dir.join("other"),"x").unwrap();
        let cancel=gio::Cancellable::new();
        let (tell,live)=(|_|(),||true);
        let mut task=Task::new(&cancel,&tell,&live);
        let (found,kinds)=measure(Some(temp.path()),&dir,&names(&["a","other"]),&mut task).unwrap();
        assert_eq!((found.files,found.folders,found.unread),(4,2,0));
        assert_eq!(kinds,[Kind::Full,Kind::Other]);
        assert_eq!(remove(Some(temp.path()),&dir,&names(&["a","toplink","missing"]),&[Kind::Full,Kind::Other,Kind::Other],&mut task).unwrap(),2);
        assert_eq!((task.removed,task.failed),(8,1));
        assert!(task.errors[0].contains("missing"));
        assert!(!dir.join("a").exists() && fs::symlink_metadata(dir.join("toplink")).is_err());
        assert!(out.join("keep").exists() && dir.join("other").exists());
        // A link in the path to the folder is refused below a mount.
        symlink(&dir,temp.path().join("way")).unwrap();
        assert!(remove(Some(temp.path()),&temp.path().join("way"),&names(&["other"]),&[Kind::Other],&mut task).is_err());
        assert!(remove(Some(&dir),&out,&names(&["keep"]),&[Kind::Other],&mut task).is_err());
        assert!(dir.join("other").exists() && out.join("keep").exists());
    }
    #[test]
    fn cancelling_and_losing_the_server_stop() {
        let temp=tempfile::tempdir().unwrap();
        fs::create_dir(temp.path().join("a")).unwrap();
        for i in 0..20 {fs::write(temp.path().join(format!("a/{i}")),"").unwrap();}
        let cancel=gio::Cancellable::new();
        let (tell,dead)=(|_|(),||false);
        let mut task=Task::new(&cancel,&tell,&dead);
        assert_eq!(remove(None,temp.path(),&names(&["missing","a"]),&[Kind::Other,Kind::Full],&mut task).unwrap(),0);
        assert_eq!((task.removed,task.errors.len()),(0,2));
        cancel.cancel();
        let live=||true;
        let mut task=Task::new(&cancel,&tell,&live);
        assert_eq!(remove(None,temp.path(),&names(&["a"]),&[Kind::Full],&mut task).unwrap(),0);
        assert_eq!(fs::read_dir(temp.path().join("a")).unwrap().count(),20);
        assert!(measure(None,temp.path(),&names(&["a"]),&mut task).is_err());
    }
    #[test]
    fn only_what_was_agreed() {
        let temp=tempfile::tempdir().unwrap();
        let p=|n:&str|temp.path().join(n);
        for d in ["empty","late","full","swap"] {fs::create_dir(p(d)).unwrap();}
        fs::write(p("full/old"),"").unwrap();
        fs::write(p("file"),"x").unwrap();
        fs::write(p("swap/x"),"").unwrap();
        let cancel=gio::Cancellable::new();
        let (tell,live)=(|_|(),||true);
        let mut task=Task::new(&cancel,&tell,&live);
        let all=names(&["empty","late","full","file","swap"]);
        let (_,kinds)=measure(None,temp.path(),&all,&mut task).unwrap();
        assert_eq!(kinds,[Kind::Empty,Kind::Empty,Kind::Full,Kind::Other,Kind::Full]);
        // While the question is open: one folder gets a file, a file becomes a
        // folder, and a folder becomes a file.
        fs::write(p("late/new"),"keep").unwrap();
        fs::write(p("full/added"),"").unwrap();
        fs::remove_file(p("file")).unwrap();fs::create_dir(p("file")).unwrap();fs::write(p("file/in"),"keep").unwrap();
        fs::remove_dir_all(p("swap")).unwrap();fs::write(p("swap"),"keep").unwrap();
        assert_eq!(remove(None,temp.path(),&all,&kinds,&mut task).unwrap(),2);
        assert!(!p("empty").exists() && !p("full").exists());
        assert_eq!(fs::read_to_string(p("late/new")).unwrap(),"keep");
        assert_eq!(fs::read_to_string(p("file/in")).unwrap(),"keep");
        assert_eq!(fs::read_to_string(p("swap")).unwrap(),"keep");
        assert_eq!(task.failed,3);
        assert!(task.errors.iter().any(|e|e.contains("added after you confirmed")));
        assert!(remove(None,temp.path(),&names(&["late"]),&[],&mut task).is_err());
    }
    #[test]
    fn important_folders() {
        let home=Path::new("/home/me");
        assert!(refuse(true,Path::new("/"),&names(&["srv"]),home).is_some());
        assert!(refuse(false,Path::new("/home"),&names(&["other","me"]),home).is_some());
        assert!(refuse(false,Path::new("/home/me"),&names(&["old"]),home).is_none());
        assert!(refuse(false,Path::new("/home"),&names(&["m"]),home).is_none());
    }
}
