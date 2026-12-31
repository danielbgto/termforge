// Copies files and folders between this computer and the server. A file waits for
// the server several times, so many small ones are copied at once. Large files go
// one after the other.
use super::*;
use std::{collections::VecDeque,ffi::OsStr,fs,os::unix::fs::MetadataExt,path::PathBuf,
    sync::{atomic::{AtomicUsize,Ordering::Relaxed},Condvar,Mutex}};
use crate::sftp::{self,Attrs,Channel,Fault};

const LARGE:u64=4<<20;
// Copies at once. SSHFS answers up to ten requests at the same time.
const DOWN:usize=8;
const DIRECT:usize=16;
const MOUNTED:usize=4;
// So many files in a row without the direct channel, and the rest does not try it.
const MISSES:usize=3;
const LOST:&str="Lost SSHFS mount";

#[derive(Default)]
pub(super) struct Report {
    pub copied:usize,pub merged:usize,pub links:usize,pub errors:usize,pub details:Vec<String>,
    // Incomplete files that stayed on the server, because the connection was lost.
    pub left:Vec<PathBuf>,
}
impl Report {
    fn record(&mut self,path:&Path,reason:&str) {
        if self.details.len()<200 {
            self.details.push(format!("{} · {reason}",path.display()));
        } else if self.details.len()==200 {self.details.push("Additional entries omitted".into());}
    }
}

// For the status line. The window reads it a few times per second.
#[derive(Default)]
pub(super) struct Progress {done:AtomicUsize,found:AtomicUsize,small:Mutex<String>,large:Mutex<String>}
impl Progress {
    pub fn text(&self)->Option<String> {
        let (done,found)=(self.done.load(Relaxed),self.found.load(Relaxed));
        let name=[&self.large,&self.small].into_iter().find_map(|t|t.lock().ok().filter(|t|!t.is_empty()).map(|t|t.clone()))?;
        Some(if found>1 {format!("Copying {} of {found} · {name}",(done+1).min(found))} else {format!("Copying {name}")})
    }
    fn set(&self,large:bool,text:String) {if let Ok(mut t)=(if large {&self.large} else {&self.small}).lock() {*t=text;}}
}

struct Task {src:PathBuf,dir:PathBuf,depth:usize}
#[derive(Default)]
struct Queue {small:Vec<Task>,large:VecDeque<Task>,busy:usize,stop:Option<String>}

// What already has the name of a new file.
struct Old {folder:bool,file:bool,size:u64,attrs:Option<Attrs>,meta:Option<fs::Metadata>}

type Choose<'a>=&'a mut (dyn FnMut(PathBuf,i64,u64)->Choice+Send);
struct Copy<'a> {
    mount:Option<&'a Mount>,
    direct:bool,
    cancel:&'a gio::Cancellable,
    progress:&'a Progress,
    // One question at a time.
    choose:Mutex<Choose<'a>>,
    queue:Mutex<Queue>,
    ready:Condvar,
    report:Mutex<Report>,
    misses:AtomicUsize,
}

// Returns what was done, and why it stopped early.
pub(super) fn run(files:Vec<PathBuf>,dest:&Path,mount:Option<&Mount>,cancel:&gio::Cancellable,progress:&Progress,choose:Choose)->(Report,Option<String>) {
    let upload=mount.is_some_and(|m|dest.starts_with(&m.path));
    // One file does not need another channel.
    let folder=|p:&PathBuf|fs::symlink_metadata(p).is_ok_and(|m|m.is_dir());
    let direct=mount.filter(|_|upload && (files.len()>1 || files.iter().any(folder))).and_then(Mount::channel).is_some();
    let threads=if !upload {DOWN} else if direct {DIRECT} else {MOUNTED};
    let copy=Copy{mount,direct,cancel,progress,choose:Mutex::new(choose),queue:Mutex::default(),ready:Condvar::new(),
        report:Mutex::default(),misses:AtomicUsize::new(0)};
    copy.add(files.into_iter().map(|src|{
        let size=fs::symlink_metadata(&src).map_or(0,|m|if m.is_file() {m.len()} else {0});
        (Task{src,dir:dest.to_owned(),depth:0},size)
    }).collect());
    std::thread::scope(|s|for n in 0..threads {
        let copy=&copy;
        s.spawn(move ||copy.work(n==0));
    });
    let stop=copy.queue.into_inner().ok().and_then(|q|q.stop);
    (copy.report.into_inner().unwrap_or_default(),stop)
}

impl Copy<'_> {
    fn live(&self)->bool {self.mount.is_none_or(Mount::live)}
    // Adds work in the order of its names. The last one is taken first.
    fn add(&self,tasks:Vec<(Task,u64)>) {
        let Ok(mut queue)=self.queue.lock() else {return};
        self.progress.found.fetch_add(tasks.len(),Relaxed);
        for (task,size) in tasks.into_iter().rev() {
            if size>LARGE {queue.large.push_front(task);} else {queue.small.push(task);}
        }
        self.ready.notify_all();
    }
    // One of the workers also takes the large files.
    fn work(&self,first:bool) {
        let Ok(mut queue)=self.queue.lock() else {return};
        loop {
            if queue.stop.is_some() {return;}
            let task=if first {queue.large.pop_front().or_else(||queue.small.pop())} else {queue.small.pop()};
            let Some(task)=task else {
                if queue.busy==0 && queue.large.is_empty() {self.ready.notify_all();return;}
                // A folder that is being read can bring more work.
                let Ok(next)=self.ready.wait(queue) else {return};
                queue=next;
                continue;
            };
            queue.busy+=1;
            drop(queue);
            let result=self.step(&task);
            self.progress.done.fetch_add(1,Relaxed);
            if let Some(reason)=result.err().and_then(|e|self.failed(&task.src,e)) {self.stop(reason);}
            let Ok(next)=self.queue.lock() else {return};
            queue=next;
            queue.busy-=1;
            if queue.stop.is_some() || (queue.busy==0 && queue.small.is_empty()) {self.ready.notify_all();}
        }
    }
    // The first reason counts. The other workers give up their files and clean up.
    fn stop(&self,reason:String) {
        if let Ok(mut q)=self.queue.lock() {q.stop.get_or_insert(reason);}
        self.cancel.cancel();
    }
    // One file that fails does not stop the others. Returns a reason to stop them all.
    fn failed(&self,path:&Path,error:String)->Option<String> {
        if error==STOPPED || error==LOST {return Some(error);}
        if self.cancel.is_cancelled() {return Some("Cancelled".into());}
        if !self.live() {return Some(LOST.into());}
        if let Ok(mut r)=self.report.lock() {r.errors+=1;r.record(path,&error);}
        None
    }
    fn count(&self,change:impl FnOnce(&mut Report)) {if let Ok(mut r)=self.report.lock() {change(&mut r);}}

    fn step(&self,t:&Task)->Outcome<()> {
        if self.cancel.is_cancelled() {return Err("Cancelled".into());}
        if t.depth>100 {return Err("Folder nesting limit exceeded".into());}
        let name=t.src.file_name().filter(|n|safe_name(Path::new(n))).ok_or("Invalid source name")?;
        let meta=fs::symlink_metadata(&t.src).map_err(|e|e.to_string())?;
        let kind=meta.file_type();
        if kind.is_symlink() {
            self.count(|r|{r.links+=1;r.record(&t.src,"Skipped symbolic link");});
            return Ok(());
        }
        let label=name.to_string_lossy();
        let large=kind.is_file() && meta.len()>LARGE;
        self.progress.set(large,label.to_string());
        let result=if kind.is_dir() {self.folder(t,name)}
            else if kind.is_file() {self.file(t,name,&meta)}
            else {Err("Unsupported file type".into())};
        if large {self.progress.set(true,String::new());}
        result.map_err(|e|if e==STOPPED || e==LOST {e} else {format!("{label} · {e}")})
    }

    // The direct channel and the same folder on the server.
    fn direct(&self,dir:&Path)->Option<(Arc<Channel>,PathBuf)> {
        if !self.direct || self.misses.load(Relaxed)>=MISSES {return None;}
        let mount=self.mount?;
        let (base,rest)=mount.remote(dir)?;
        Some((mount.channel()?,base.join(rest)))
    }
    fn look(&self,dir:&Path,name:&OsStr)->Outcome<Option<Old>> {
        const REAL:&str="Destination must be a real folder";
        if let Some((channel,at))=self.direct(dir) {
            match channel.look(&at,name,self.cancel) {
                Ok((folder,_)) if !folder.is_dir()=>return Err(REAL.into()),
                Ok((_,old))=>return Ok(old.map(|a|Old{folder:a.is_dir(),file:a.is_file(),size:a.size.unwrap_or(0),attrs:Some(a),meta:None})),
                Err(Fault::Stopped)=>return Err("Cancelled".into()),
                Err(_)=>(),
            }
        }
        if !fs::symlink_metadata(dir).map_err(|e|e.to_string())?.is_dir() {return Err(REAL.into());}
        match fs::symlink_metadata(dir.join(name)) {
            Ok(m)=>Ok(Some(Old{folder:m.is_dir(),file:m.is_file(),size:m.len(),attrs:None,meta:Some(m)})),
            Err(e) if e.kind()==std::io::ErrorKind::NotFound=>Ok(None),
            Err(e)=>Err(e.to_string()),
        }
    }

    fn folder(&self,t:&Task,name:&OsStr)->Outcome<()> {
        let out=t.dir.join(name);
        if t.dir.starts_with(&t.src) || out==t.src {return Err("Destination is inside the source".into());}
        if !self.live() {return Err(LOST.into());}
        match self.look(&t.dir,name)? {
            Some(old) if old.folder=>self.count(|r|r.merged+=1),
            Some(_)=>return Err("Cannot merge into a link, file or special entry".into()),
            None=>{
                let made=self.direct(&out).is_some_and(|(c,at)|c.mkdir(&at,0o777 & !conflict::umask(),self.cancel).is_ok());
                if !made {fs::create_dir(&out).map_err(|e|e.to_string())?;}
            }
        }
        let entries=list::read(&t.src,self.cancel)?;
        self.add(entries.into_iter().map(|e|{
            let size=if e.folder || e.link {0} else {e.size};
            (Task{src:t.src.join(&e.name),dir:out.clone(),depth:t.depth+1},size)
        }).collect());
        Ok(())
    }

    fn ask(&self,path:PathBuf,incoming:u64,existing:u64)->Choice {
        let Ok(mut choose)=self.choose.lock() else {return Choice::Stop};
        // Another answer may have stopped the transfer while this file waited.
        if self.cancel.is_cancelled() {return Choice::Stop;}
        let answer=choose(path,incoming as i64,existing);
        // Before the next question can start.
        if answer==Choice::Stop {self.stop(STOPPED.into());}
        answer
    }
    fn file(&self,t:&Task,name:&OsStr,meta:&fs::Metadata)->Outcome<()> {
        let out=t.dir.join(name);
        let label=name.to_string_lossy();
        let large=meta.len()>LARGE;
        let mut last=0;
        let mut report=|done:i64,total:i64|{
            let part=if total>0 {done.saturating_mul(100)/total} else {0};
            if large && part!=last {self.progress.set(true,format!("{label} · {part}%"));last=part;}
        };
        let upload=self.mount.filter(|m|out.starts_with(&m.path));
        let old=self.look(&t.dir,name)?;
        if let Some(old)=&old {
            if !old.file {return Err("cannot overwrite a folder, link or special file".into());}
            match self.ask(out.clone(),meta.len(),old.size) {
                Choice::Skip|Choice::SkipAll=>return Ok(()),
                Choice::Stop=>return Err(STOPPED.into()),
                Choice::KeepBoth=>{
                    conflict::keep_both(&t.src,&out,upload,self.cancel,&mut report)?;
                    self.count(|r|r.copied+=1);
                    return Ok(());
                }
                Choice::Replace|Choice::ReplaceAll=>(),
            }
        }
        if !self.quick(t,name,old.as_ref(),large,&mut report)? {
            match old {
                None=>conflict::create(&t.src,&out,upload,self.cancel,&mut report)?,
                Some(old)=>{
                    let now=match old.meta {Some(m)=>m,None=>fs::symlink_metadata(&out).map_err(|e|e.to_string())?};
                    // The file from the question, seen through the mounted folder.
                    if old.attrs.is_some_and(|a|a.size!=Some(now.len()) || a.times.is_some_and(|t|i64::from(t.1)!=now.mtime())) {
                        return Err("Destination changed. Check it and try again.".into());
                    }
                    conflict::replace(&t.src,&out,&now,upload.is_some(),self.cancel,&mut report)?;
                }
            }
        }
        self.count(|r|r.copied+=1);
        Ok(())
    }
    // Upload a small file through the direct channel. If the server does not like
    // that, the way through the mounted folder has the last word.
    fn quick(&self,t:&Task,name:&OsStr,old:Option<&Old>,large:bool,report:&mut dyn FnMut(i64,i64))->Outcome<bool> {
        if large || old.is_some_and(|o|o.attrs.is_none()) {return Ok(false);}
        for again in [true,false] {
            let Some((channel,dir))=self.direct(&t.dir) else {return Ok(false)};
            let temp=sftp::partial();
            match channel.put(&t.src,&dir,(&temp,name),old.and_then(|o|o.attrs.as_ref()),self.cancel,report) {
                Ok(())=>{self.misses.store(0,Relaxed);return Ok(true);}
                Err(Fault::Stopped)=>return Err("Cancelled".into()),
                Err(Fault::Final(e))=>return Err(e),
                Err(Fault::Gone)=>{
                    self.clean(&t.dir.join(temp));
                    // Only the channel ended. The next one is as good.
                    if again && self.live() {continue;}
                }
                Err(_)=>(),
            }
            break;
        }
        self.misses.fetch_add(1,Relaxed);
        Ok(false)
    }
    fn clean(&self,temp:&Path) {
        if self.live() {let _=fs::remove_file(temp);return;}
        let Some(rest)=self.mount.and_then(|m|temp.strip_prefix(&m.path).ok()) else {return};
        self.count(|r|r.left.push(rest.to_owned()));
    }
}
pub(super) const STOPPED:&str="Transfer stopped by user";

#[cfg(test)]
mod tests {
    use super::*;
    fn go(files:&[PathBuf],dest:&Path,choose:Choose)->(Report,Option<String>) {
        run(files.to_vec(),dest,None,&gio::Cancellable::new(),&Progress::default(),choose)
    }
    #[test]
    fn merge_skips_links_and_preserves_existing_files() {
        let root=tempfile::tempdir().unwrap();
        let (a,b)=(root.path().join("source"),root.path().join("dest"));
        let out=b.join("source");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join("keep"),"existing").unwrap();
        std::os::unix::fs::symlink("missing",a.join("a-link")).unwrap();
        fs::write(a.join("z-file"),"new").unwrap();
        fs::create_dir(a.join("blocked")).unwrap();
        std::os::unix::fs::symlink(root.path(),out.join("blocked")).unwrap();
        fs::write(a.join("blocked/escape"),"no").unwrap();
        let (r,stop)=go(&[a],&b,&mut |_,_,_|Choice::Stop);
        assert_eq!((r.copied,r.merged,r.links,r.errors,stop),(1,1,1,1,None));
        assert_eq!(fs::read_to_string(out.join("keep")).unwrap(),"existing");
        assert_eq!(fs::read_to_string(out.join("z-file")).unwrap(),"new");
        assert!(!root.path().join("escape").exists());
    }
    #[test]
    fn copy_tree_and_resolve_conflicts() {
        let root=tempfile::tempdir().unwrap();
        let (a,b)=(root.path().join("source"),root.path().join("dest"));
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        let (src,file)=(a.join("test file"),b.join("source/test file"));
        fs::write(&src,b"first").unwrap();
        assert_eq!(go(&[a],&b,&mut |_,_,_|Choice::Stop).1,None);
        fs::write(&src,b"second").unwrap();
        let again=|choose:Choose|go(&[src.clone()],&b.join("source"),choose);
        assert_eq!(again(&mut |_,_,_|Choice::Stop).1.as_deref(),Some(STOPPED));
        assert_eq!(fs::read(&file).unwrap(),b"first");
        assert_eq!(again(&mut |_,_,_|Choice::Skip).0.copied,0);
        assert_eq!(fs::read(&file).unwrap(),b"first");
        assert_eq!(again(&mut |_,_,_|Choice::Replace).0.copied,1);
        assert_eq!(fs::read(&file).unwrap(),b"second");
        let (r,_)=again(&mut |path,_,_|{fs::write(path,b"changed outside").unwrap();Choice::Replace});
        assert_eq!((r.copied,r.errors),(0,1));
        assert_eq!(fs::read(&file).unwrap(),b"changed outside");
        assert_eq!(fs::read_dir(b.join("source")).unwrap().count(),1);
        for _ in 0..2 {assert_eq!(again(&mut |_,_,_|Choice::KeepBoth).0.copied,1);}
        assert_eq!(fs::read(&file).unwrap(),b"changed outside");
        for index in 1..=2 {assert_eq!(fs::read(b.join(format!("source/test file ({index})"))).unwrap(),b"second");}
    }
    // Many files at once, deep folders, large files and one question after the other.
    #[test]
    fn many_files_arrive_complete() {
        let root=tempfile::tempdir().unwrap();
        let (a,b)=(root.path().join("tree"),root.path().join("dest"));
        fs::create_dir(&b).unwrap();
        let body=|n:usize|vec![(n%251) as u8;if n%97==0 {LARGE as usize+n} else {n*13%5000}];
        for n in 0..400 {
            let dir=a.join(format!("d{}/e{}",n%7,n%3));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(format!("f{n}")),body(n)).unwrap();
        }
        let progress=Progress::default();
        let (r,stop)=run(vec![a.clone()],&b,None,&gio::Cancellable::new(),&progress,&mut |_,_,_|Choice::Stop);
        assert_eq!((r.copied,r.errors,stop),(400,0,None));
        assert_eq!(progress.done.load(Relaxed),progress.found.load(Relaxed));
        let same=||(0..400).all(|n|fs::read(b.join(format!("tree/d{}/e{}/f{n}",n%7,n%3))).unwrap()==body(n));
        assert!(same());
        let (mut asked,open)=(0,std::sync::atomic::AtomicUsize::new(0));
        let (r,_)=run(vec![a.clone()],&b,None,&gio::Cancellable::new(),&Progress::default(),&mut |_,_,_|{
            assert_eq!(open.fetch_add(1,Relaxed),0);
            std::thread::sleep(Duration::from_micros(200));
            asked+=1;
            open.fetch_sub(1,Relaxed);
            if asked%2==0 {Choice::Replace} else {Choice::Skip}
        });
        assert_eq!((asked,r.copied,r.errors,r.merged),(400,200,0,1+7+21));
        // One answer stops all, and nothing incomplete stays.
        let mut asked=0;
        let (r,stop)=run(vec![a],&b,None,&gio::Cancellable::new(),&Progress::default(),&mut |_,_,_|{asked+=1;Choice::Stop});
        assert_eq!((asked,r.copied,stop.as_deref()),(1,0,Some(STOPPED)));
        assert!(same());
        assert_eq!(fs::read_dir(b.join("tree/d0/e0")).unwrap().flatten().filter(|e|e.file_name().to_string_lossy().contains("termforge")).count(),0);
    }
}
