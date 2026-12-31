// A second SFTP channel on the SSH connection that SSHFS already has, so without
// another login. SSHFS waits for the server many times for each small file. Here
// the requests for one file travel together. Nothing depends on this channel:
// without it, everything works through the mounted folder.
//
// This is SFTP version 3 as OpenSSH speaks it. All answers come from another
// computer, so check each length before use.
use gtk::{gio,glib,prelude::*};
use std::{collections::HashMap,ffi::{OsStr,OsString},fmt,io::{self,Read,Write},
    os::{fd::AsRawFd,unix::{ffi::{OsStrExt,OsStringExt},fs::{MetadataExt,OpenOptionsExt}}},path::{Path,PathBuf},
    process::{Child,ChildStdin,ChildStdout,Command,Stdio},
    sync::{atomic::{AtomicU32,Ordering},mpsc,Arc,Mutex},thread,time::{Duration,Instant}};

// The longest packet of OpenSSH is 256 KiB. Every server takes writes of 32 KiB.
const LONGEST:usize=256*1024+1024;
const CHUNK:usize=32*1024;
// Then the channel closes, and the next request opens a new one.
const IDLE:Duration=Duration::from_secs(60);
// Servers with all three behave like OpenSSH.
const NEEDED:[&str;3]=["posix-rename@openssh.com","hardlink@openssh.com","fsync@openssh.com"];
// Links whose destination is looked up in one folder.
const LINKS:usize=2000;

const INIT:u8=1;
const VERSION:u8=2;
const OPEN:u8=3;
const CLOSE:u8=4;
const WRITE:u8=6;
const LSTAT:u8=7;
const FSTAT:u8=8;
const FSETSTAT:u8=10;
const OPENDIR:u8=11;
const READDIR:u8=12;
const REMOVE:u8=13;
const MKDIR:u8=14;
const REALPATH:u8=16;
const STAT:u8=17;
const READLINK:u8=19;
const EXTENDED:u8=200;
const STATUS:u8=101;
const HANDLE:u8=102;
const NAME:u8=104;
const ATTRS:u8=105;
// Status codes
const DONE:u32=0;
const END:u32=1;
const MISSING:u32=2;

#[derive(Debug,PartialEq)]
pub enum Fault {
    Stopped,
    // The channel ended.
    Gone,
    // The answer of the server, or one that does not fit.
    Refused(u32),
    Odd,
    // Another attempt through the mounted folder must not follow.
    Final(String),
}
use Fault::*;
impl fmt::Display for Fault {
    fn fmt(&self,f:&mut fmt::Formatter<'_>)->fmt::Result {
        match self {
            Stopped=>f.write_str("Cancelled"),
            Gone=>f.write_str("SFTP channel closed"),
            Refused(2)=>f.write_str("No such file or folder"),
            Refused(3)=>f.write_str("Permission denied"),
            Refused(code)=>write!(f,"The server refused this (SFTP status {code})"),
            Odd=>f.write_str("Unexpected answer from the server"),
            Final(text)=>f.write_str(text),
        }
    }
}
type Answer<T>=Result<T,Fault>;

#[derive(Clone,Copy,Default,PartialEq,Debug)]
pub struct Attrs {pub size:Option<u64>,pub owner:Option<(u32,u32)>,pub mode:Option<u32>,pub times:Option<(u32,u32)>}
impl Attrs {
    fn kind(&self)->u32 {self.mode.unwrap_or(0) & libc::S_IFMT}
    pub fn is_dir(&self)->bool {self.kind()==libc::S_IFDIR}
    pub fn is_file(&self)->bool {self.kind()==libc::S_IFREG}
    pub fn is_link(&self)->bool {self.kind()==libc::S_IFLNK}
    // The same file as before, as far as the server says. Reading it changes nothing.
    fn same(&self,other:&Self)->bool {
        let key=|a:&Self|(a.size,a.owner,a.mode,a.times.map(|t|t.1));
        key(self)==key(other)
    }
    fn bytes(&self)->Vec<u8> {
        let flags=u32::from(self.size.is_some())|u32::from(self.owner.is_some())<<1|u32::from(self.mode.is_some())<<2|u32::from(self.times.is_some())<<3;
        let mut out=flags.to_be_bytes().to_vec();
        if let Some(n)=self.size {out.extend(n.to_be_bytes());}
        for n in self.owner.iter().flat_map(|o|[o.0,o.1]).chain(self.mode).chain(self.times.iter().flat_map(|t|[t.0,t.1])) {out.extend(n.to_be_bytes());}
        out
    }
}

// Reads one answer. Each step fails at the end of the packet.
struct Body<'a>(&'a [u8]);
impl<'a> Body<'a> {
    fn take(&mut self,n:usize)->Option<&'a [u8]> {
        let (part,rest)=self.0.split_at_checked(n)?;
        self.0=rest;
        Some(part)
    }
    fn u32(&mut self)->Option<u32> {Some(u32::from_be_bytes(self.take(4)?.try_into().ok()?))}
    fn u64(&mut self)->Option<u64> {Some(u64::from_be_bytes(self.take(8)?.try_into().ok()?))}
    fn text(&mut self)->Option<&'a [u8]> {
        let n=self.u32()? as usize;
        self.take(n)
    }
    fn attrs(&mut self)->Option<Attrs> {
        let flags=self.u32()?;
        let mut a=Attrs::default();
        if flags&1!=0 {a.size=Some(self.u64()?);}
        if flags&2!=0 {a.owner=Some((self.u32()?,self.u32()?));}
        if flags&4!=0 {a.mode=Some(self.u32()?);}
        if flags&8!=0 {a.times=Some((self.u32()?,self.u32()?));}
        if flags&(1<<31)!=0 {for _ in 0..self.u32()? {self.text()?;self.text()?;}}
        Some(a)
    }
}

// A new name for an incomplete file, the same kind as in the mounted folder.
pub fn partial()->String {format!(".termforge-{}.part",&glib::uuid_string_random().replace('-',"")[..12])}

fn text(bytes:&[u8])->Vec<u8> {[&(bytes.len() as u32).to_be_bytes(),bytes].concat()}
fn path(p:&Path)->Vec<u8> {text(p.as_os_str().as_bytes())}

struct Reply {kind:u8,body:Vec<u8>}
impl Reply {
    fn status(&self)->Answer<()> {
        if self.kind!=STATUS {return Err(Odd);}
        match Body(&self.body).u32() {Some(DONE)=>Ok(()),Some(code)=>Err(Refused(code)),None=>Err(Odd)}
    }
    fn expect(&self,kind:u8)->Answer<Body<'_>> {
        if self.kind==kind {return Ok(Body(&self.body));}
        self.status()?;
        Err(Odd)
    }
    fn attrs(&self)->Answer<Attrs> {self.expect(ATTRS)?.attrs().ok_or(Odd)}
    fn handle(&self)->Answer<Vec<u8>> {Ok(self.expect(HANDLE)?.text().ok_or(Odd)?.to_vec())}
    // Name, the line of a long listing, and attributes.
    fn names(&self)->Answer<Vec<(OsString,String,Attrs)>> {
        let mut body=self.expect(NAME)?;
        let read=|body:&mut Body|->Option<_> {
            let mut out=Vec::new();
            for _ in 0..body.u32()? {
                let name=OsString::from_vec(body.text()?.to_vec());
                let line=String::from_utf8_lossy(body.text()?).into_owned();
                out.push((name,line,body.attrs()?));
            }
            Some(out)
        };
        read(&mut body).ok_or(Odd)
    }
    fn name(&self)->Answer<OsString> {self.names()?.pop().map(|n|n.0).ok_or(Odd)}
}

// An answer that is still on its way.
struct Ticket(mpsc::Receiver<Reply>);

struct State {open:bool,asked:HashMap<u32,mpsc::Sender<Reply>>,used:Instant}
struct Shared {state:Mutex<State>,input:Mutex<Option<ChildStdin>>,child:Mutex<Child>}
impl Shared {
    fn close(&self) {
        // Without a sender, everybody who waits learns that nothing will come.
        if let Ok(mut s)=self.state.lock() {s.open=false;s.asked.clear();}
        if let Ok(mut c)=self.child.lock() {let _=c.kill();}
    }
    fn idle(&self)->bool {self.state.lock().map_or(true,|s|s.asked.is_empty() && s.used.elapsed()>=IDLE)}
}

pub struct Channel {shared:Arc<Shared>,next:AtomicU32}

fn packet(out:&mut impl Read)->io::Result<Vec<u8>> {
    let mut size=[0;4];
    out.read_exact(&mut size)?;
    let size=u32::from_be_bytes(size) as usize;
    if size==0 || size>LONGEST {return Err(io::ErrorKind::InvalidData.into());}
    let mut data=vec![0;size];
    out.read_exact(&mut data)?;
    Ok(data)
}

fn listen(mut out:ChildStdout,shared:&Shared,hello:mpsc::Sender<Vec<u8>>) {
    let Ok(first)=packet(&mut out) else {return};
    if hello.send(first).is_err() {return;}
    drop(hello);
    loop {
        let mut poll=libc::pollfd{fd:out.as_raw_fd(),events:libc::POLLIN,revents:0};
        match unsafe {libc::poll(&mut poll,1,IDLE.as_millis() as i32)} {
            0 if shared.idle()=>return,
            0=>continue,
            n if n<0 && io::Error::last_os_error().kind()==io::ErrorKind::Interrupted=>continue,
            n if n<0=>return,
            _=>()
        }
        let Ok(data)=packet(&mut out) else {return};
        let Some((&kind,rest))=data.split_first() else {return};
        let Some((id,body))=rest.split_at_checked(4) else {return};
        let id=u32::from_be_bytes(id.try_into().unwrap());
        let Ok(mut state)=shared.state.lock() else {return};
        state.used=Instant::now();
        // Nobody waits for some answers, such as those after a cancelled file.
        if let Some(to)=state.asked.remove(&id) {let _=to.send(Reply{kind,body:body.to_vec()});}
    }
}

// The user and the group in a line such as “-rw-r--r-- 1 root adm 12 Dec 30 22:15 name”.
// The name of a group can contain spaces. It ends before the size.
fn owner(line:&str,a:&Attrs)->Option<(String,String)> {
    let words:Vec<_>=line.split_whitespace().take(24).collect();
    let user=words.get(2)?;
    let size=a.size?.to_string();
    let end=(4..words.len().checked_sub(1)?).find(|&i|words[i]==size && !words[i+1].starts_with(|c:char|c.is_ascii_digit())).unwrap_or(4);
    Some(((*user).to_owned(),words.get(3..end)?.join(" ")))
}

pub struct Item {
    pub name:OsString,
    pub attrs:Attrs,
    pub owner:Option<(String,String)>,
    // Where a link leads, and if that is a folder.
    pub link:Option<(String,bool)>,
}

impl Channel {
    pub fn start(mut cmd:Command)->Answer<Arc<Self>> {
        let mut child=cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|_|Gone)?;
        let (Some(input),Some(out))=(child.stdin.take(),child.stdout.take()) else {return Err(Gone)};
        let state=State{open:true,asked:HashMap::new(),used:Instant::now()};
        let shared=Arc::new(Shared{state:Mutex::new(state),input:Mutex::new(Some(input)),child:Mutex::new(child)});
        let me=Arc::new(Self{shared:shared.clone(),next:AtomicU32::new(1)});
        let (hello,first)=mpsc::channel();
        thread::Builder::new().name("sftp-answers".into()).spawn(move ||{
            listen(out,&shared,hello);
            shared.close();
            if let Ok(mut i)=shared.input.lock() {i.take();}
            if let Ok(mut c)=shared.child.lock() {let _=c.wait();}
        }).map_err(|_|Gone)?;
        me.write(&[&5u32.to_be_bytes()[..],&[INIT],&3u32.to_be_bytes()].concat())?;
        // The login is done. This is only one more channel.
        let first=first.recv_timeout(Duration::from_secs(10)).map_err(|_|Gone)?;
        let mut body=Body(&first[1..]);
        if first[0]!=VERSION || body.u32()!=Some(3) {return Err(Odd);}
        let mut found=Vec::new();
        while let (Some(name),Some(_))=(body.text(),body.text()) {found.push(name);}
        if !NEEDED.iter().all(|n|found.contains(&n.as_bytes())) {return Err(Odd);}
        Ok(me)
    }
    pub fn live(&self)->bool {
        self.shared.state.lock().is_ok_and(|mut s|{s.used=Instant::now();s.open})
    }
    fn write(&self,data:&[u8])->Answer<()> {
        let mut input=self.shared.input.lock().map_err(|_|Gone)?;
        let good=input.as_mut().is_some_and(|i|i.write_all(data).is_ok());
        if good {Ok(())} else {self.shared.close();Err(Gone)}
    }
    fn send(&self,kind:u8,parts:&[&[u8]])->Answer<Ticket> {
        let id=self.next.fetch_add(1,Ordering::Relaxed);
        let (tx,rx)=mpsc::channel();
        {
            let mut state=self.shared.state.lock().map_err(|_|Gone)?;
            if !state.open {return Err(Gone);}
            state.asked.insert(id,tx);
            state.used=Instant::now();
        }
        let size=5+parts.iter().map(|p|p.len()).sum::<usize>();
        let mut data=Vec::with_capacity(4+size);
        data.extend((size as u32).to_be_bytes());
        data.push(kind);
        data.extend(id.to_be_bytes());
        for part in parts {data.extend_from_slice(part);}
        self.write(&data)?;
        Ok(Ticket(rx))
    }
    fn wait(&self,t:Ticket,cancel:&gio::Cancellable)->Answer<Reply> {self.until(t,cancel,None)}
    fn until(&self,t:Ticket,cancel:&gio::Cancellable,end:Option<Instant>)->Answer<Reply> {
        loop {
            match t.0.recv_timeout(Duration::from_millis(100)) {
                Ok(reply)=>return Ok(reply),
                Err(mpsc::RecvTimeoutError::Disconnected)=>return Err(Gone),
                Err(_) if cancel.is_cancelled()=>return Err(Stopped),
                Err(_) if end.is_some_and(|t|Instant::now()>=t)=>return Err(Gone),
                Err(_)=>(),
            }
        }
    }

    // The real path on the server. Links are followed there.
    pub fn real(&self,p:&Path,cancel:&gio::Cancellable)->Answer<PathBuf> {
        let t=self.send(REALPATH,&[&path(p)])?;
        Ok(self.wait(t,cancel)?.name()?.into())
    }

    // A folder, sorted as the server has it. None if a part of the path is a link.
    pub fn list(&self,base:&Path,rest:&Path,cancel:&gio::Cancellable)->Answer<Option<Vec<Item>>> {
        let mut at=base.to_owned();
        let mut parts=Vec::new();
        for part in rest.components() {
            at.push(part);
            parts.push(self.send(LSTAT,&[&path(&at)])?);
        }
        let opened=self.send(OPENDIR,&[&path(&at)])?;
        let mut real=true;
        let mut fault=None;
        for t in parts {
            match self.wait(t,cancel)?.attrs() {
                Ok(a)=>real&=a.is_dir(),
                Err(e)=>{fault.get_or_insert(e);}
            }
        }
        let handle=match self.wait(opened,cancel)?.handle() {
            Ok(h)=>text(&h),
            Err(_) if !real && fault.is_none()=>return Ok(None),
            Err(e)=>return Err(fault.unwrap_or(e)),
        };
        let read=if let Some(e)=fault {Err(e)} else if real {self.read(&handle,cancel)} else {Ok(Vec::new())};
        // Nobody needs this answer.
        self.send(CLOSE,&[&handle])?;
        if !real {return Ok(None);}
        let mut items=Vec::new();
        for (name,line,attrs) in read? {
            if name=="." || name==".." {continue;}
            if name.is_empty() || name.as_bytes().contains(&b'/') {return Err(Odd);}
            items.push(Item{owner:owner(&line,&attrs),name,attrs,link:None});
        }
        self.follow(&at,&mut items,cancel)?;
        Ok(Some(items))
    }
    // Ask for the next parts of a long folder before the first ones are here, twice
    // as many each time.
    fn read(&self,handle:&[u8],cancel:&gio::Cancellable)->Answer<Vec<(OsString,String,Attrs)>> {
        let mut out=Vec::new();
        let mut asked=std::collections::VecDeque::new();
        let mut window=2;
        loop {
            while asked.len()<window {asked.push_back(self.send(READDIR,&[handle])?);}
            let Some(t)=asked.pop_front() else {break};
            match self.wait(t,cancel)?.names() {
                Ok(names)=>{out.extend(names);if window>0 {window=(window+1).min(32);}}
                Err(Refused(END))=>window=0,
                Err(e)=>return Err(e),
            }
        }
        Ok(out)
    }
    fn follow(&self,dir:&Path,items:&mut [Item],cancel:&gio::Cancellable)->Answer<()> {
        let mut asked=Vec::new();
        for item in items.iter_mut().filter(|i|i.attrs.is_link()).take(LINKS) {
            let p=path(&dir.join(&item.name));
            asked.push((self.send(READLINK,&[&p])?,self.send(STAT,&[&p])?,item));
        }
        // A link can lead to a share that does not answer. The folder is known already.
        let end=Some(Instant::now()+Duration::from_secs(3));
        for (to,kind,item) in asked {
            let to=match self.until(to,cancel,end) {Ok(r)=>r.name(),Err(Stopped)=>return Err(Stopped),Err(_)=>{self.shared.close();return Ok(());}};
            let kind=match self.until(kind,cancel,end) {Ok(r)=>r.attrs(),Err(Stopped)=>return Err(Stopped),Err(_)=>{self.shared.close();return Ok(());}};
            if let Ok(to)=to {item.link=Some((to.to_string_lossy().into_owned(),kind.is_ok_and(|a|a.is_dir())));}
        }
        Ok(())
    }

    // The folder and what already has this name in it. One question to the server.
    pub fn look(&self,dir:&Path,name:&OsStr,cancel:&gio::Cancellable)->Answer<(Attrs,Option<Attrs>)> {
        let (a,b)=(self.send(LSTAT,&[&path(dir)])?,self.send(LSTAT,&[&path(&dir.join(name))])?);
        let folder=self.wait(a,cancel)?.attrs()?;
        match self.wait(b,cancel)?.attrs() {
            Ok(old)=>Ok((folder,Some(old))),
            Err(Refused(MISSING))=>Ok((folder,None)),
            Err(e)=>Err(e),
        }
    }
    pub fn mkdir(&self,p:&Path,mode:u32,cancel:&gio::Cancellable)->Answer<()> {
        let t=self.send(MKDIR,&[&path(p),&Attrs{mode:Some(mode),..Attrs::default()}.bytes()])?;
        self.wait(t,cancel)?.status()
    }

    // Upload one file. Under its own name it appears only when it is complete, and
    // it never replaces anything but the file in `old`. If the channel ends, `temp`
    // can be left.
    pub fn put(&self,src:&Path,dir:&Path,(temp,name):(&str,&OsStr),old:Option<&Attrs>,cancel:&gio::Cancellable,
               progress:&mut dyn FnMut(i64,i64))->Answer<()> {
        let local=|e:io::Error|Final(e.to_string());
        let input=std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW|libc::O_NONBLOCK).open(src).map_err(local)?;
        let meta=input.metadata().map_err(local)?;
        if !meta.is_file() {return Err(Final("Expected a regular file".into()));}
        let mode=old.and_then(|a|a.mode).unwrap_or(meta.mode()) & 0o777;
        let temp=dir.join(temp);
        // Write only, a new name only. Never let other users write the partial file.
        let first=mode & 0o755;
        let opened=self.send(OPEN,&[&path(&temp),&(2u32|8|32).to_be_bytes(),&Attrs{mode:Some(first),..Attrs::default()}.bytes()])?;
        let made=self.send(LSTAT,&[&path(&temp)])?;
        let opened=self.wait(opened,cancel).and_then(|r|r.handle());
        // Then there is no file to remove.
        if let Err(Refused(code))=opened {return Err(Refused(code));}
        let result=(||{
            let handle=text(&opened?);
            let filled=self.wait(made,cancel).and_then(|r|r.attrs()).and_then(|a|{
                allowed(&a,first)?;
                self.fill(&handle,input,&meta,mode,cancel,progress)
            });
            if filled.is_err() {let _=self.send(CLOSE,&[&handle]);}
            filled?;
            self.publish(&temp,&dir.join(name),old,cancel)
        })();
        if matches!(result,Err(ref e) if *e!=Gone) {self.discard(&temp);}
        result
    }
    fn fill(&self,handle:&[u8],input:std::fs::File,meta:&std::fs::Metadata,mode:u32,cancel:&gio::Cancellable,progress:&mut dyn FnMut(i64,i64))->Answer<()> {
        // A growing file is copied up to the length that it had at the start.
        let mut input=input.take(meta.len());
        let mut buf=vec![0;CHUNK];
        let mut at=0u64;
        let mut written=Vec::new();
        loop {
            if cancel.is_cancelled() {return Err(Stopped);}
            let n=input.read(&mut buf).map_err(|e|Final(e.to_string()))?;
            if n==0 {break;}
            written.push(self.send(WRITE,&[handle,&at.to_be_bytes(),&(n as u32).to_be_bytes(),&buf[..n]])?);
            at+=n as u64;
            progress(at as i64,meta.len() as i64);
        }
        if at!=meta.len() {return Err(Final("Source ended before its initial size was copied".into()));}
        let rights=self.send(FSETSTAT,&[handle,&Attrs{mode:Some(mode),..Attrs::default()}.bytes()])?;
        let seconds=|t:i64|u32::try_from(t).ok();
        let times=match (seconds(meta.atime()),seconds(meta.mtime())) {
            (Some(a),Some(m))=>Some(self.send(FSETSTAT,&[handle,&Attrs{times:Some((a,m)),..Attrs::default()}.bytes()])?),
            _=>None,
        };
        let check=self.send(FSTAT,&[handle])?;
        let sync=self.send(EXTENDED,&[&text(NEEDED[2].as_bytes()),handle])?;
        let close=self.send(CLOSE,&[handle])?;
        for t in written {self.wait(t,cancel)?.status()?;}
        // Some servers do not allow changes of rights or times. The check decides.
        for t in std::iter::once(rights).chain(times) {
            match self.wait(t,cancel)?.status() {Ok(())|Err(Refused(_))=>(),Err(e)=>return Err(e)}
        }
        let now=self.wait(check,cancel)?.attrs()?;
        allowed(&now,mode)?;
        if now.size.is_some_and(|n|n!=meta.len()) {return Err(Odd);}
        self.wait(sync,cancel)?.status()?;
        self.wait(close,cancel)?.status()
    }
    fn publish(&self,temp:&Path,dest:&Path,old:Option<&Attrs>,cancel:&gio::Cancellable)->Answer<()> {
        let Some(old)=old else {
            // A hard link never replaces another file.
            let link=self.send(EXTENDED,&[&text(NEEDED[1].as_bytes()),&path(temp),&path(dest)])?;
            let gone=self.send(REMOVE,&[&path(temp)])?;
            // From here on the file can be complete, so wait even after a cancel.
            let calm=gio::Cancellable::new();
            let result=self.wait(link,&calm)?.status();
            self.wait(gone,&calm)?;
            return result;
        };
        let t=self.send(LSTAT,&[&path(dest)])?;
        if !self.wait(t,cancel)?.attrs().is_ok_and(|now|now.same(old)) {return Err(Final("Destination changed. Check it and try again.".into()));}
        if cancel.is_cancelled() {return Err(Stopped);}
        let t=self.send(EXTENDED,&[&text(NEEDED[0].as_bytes()),&path(temp),&path(dest)])?;
        self.wait(t,&gio::Cancellable::new())?.status()
    }
    // Remove an incomplete file, also after a cancel.
    fn discard(&self,temp:&Path) {
        if let Ok(t)=self.send(REMOVE,&[&path(temp)]) {
            let _=self.until(t,&gio::Cancellable::new(),Some(Instant::now()+Duration::from_secs(5)));
        }
    }
}

// Private files must stay private, as with the mounted folder.
fn allowed(a:&Attrs,mode:u32)->Answer<()> {
    crate::conflict::check_mode(a.mode.ok_or(Odd)?,mode).map_err(Final)
}

impl Drop for Channel {
    fn drop(&mut self) {self.shared.close();}
}

#[cfg(test)]
pub fn local()->Option<Arc<Channel>> {
    // The real server of OpenSSH, without a network. Not every build computer has it.
    let program=["/usr/lib/openssh/sftp-server","/usr/libexec/openssh/sftp-server","/usr/lib/ssh/sftp-server","/usr/libexec/sftp-server"]
        .into_iter().find(|p|Path::new(p).is_file())?;
    Some(Channel::start(Command::new(program)).unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs,os::unix::fs::PermissionsExt};

    #[test]
    fn owners_in_a_long_listing() {
        let a=Attrs{size:Some(1234),..Attrs::default()};
        let pair=|u:&str,g:&str|Some((u.to_owned(),g.to_owned()));
        assert_eq!(owner("-rw-r--r--    1 root     adm          1234 Dec 30 22:15 name",&a),pair("root","adm"));
        assert_eq!(owner("-rw-r--r--    1 CORP\\alice domain users     1234 Dec 30  2026 1234",&a),pair("CORP\\alice","domain users"));
        assert_eq!(owner("drwx------    2 1005     1006         1234 Jan  1 10:00 a b",&a),pair("1005","1006"));
        for bad in ["","one two","-rw 1 root"] {assert_eq!(owner(bad,&a),None);}
    }

    #[test]
    fn answers_with_wrong_lengths() {
        let read=|kind,body:&[u8]|Reply{kind,body:body.to_vec()};
        assert_eq!(read(STATUS,&[0,0,0,0]).status(),Ok(()));
        assert_eq!(read(STATUS,&[0,0,0,3,0,0]).status(),Err(Refused(3)));
        assert_eq!(read(STATUS,&[0,0]).status(),Err(Odd));
        assert_eq!(read(HANDLE,&[255,255,255,255,1]).handle(),Err(Odd));
        assert_eq!(read(HANDLE,&[0,0,0,1,7]).handle(),Ok(vec![7]));
        assert_eq!(read(STATUS,&[0,0,0,0]).handle(),Err(Odd));
        assert_eq!(read(NAME,&[127,255,255,255]).names().map(|n|n.len()),Err(Odd));
        assert_eq!(read(ATTRS,&[128,0,0,0,255,255,255,255]).attrs(),Err(Odd));
        assert_eq!(read(ATTRS,&[0,0,0,4,0,0,129,164]).attrs().unwrap().mode,Some(0o100644));
        let all=Attrs{size:Some(5),owner:Some((1,2)),mode:Some(3),times:Some((4,5))};
        assert_eq!(Body(&all.bytes()).attrs(),Some(all));
        assert!(packet(&mut &[0,0,0,0][..]).is_err() && packet(&mut &[127,0,0,0,1][..]).is_err() && packet(&mut &[0,0,0,3,1][..]).is_err());
    }

    #[test]
    fn helper_that_is_no_server() {
        for args in [&["/usr/bin/true"][..],&["/bin/sh","-c","printf 'Welcome to this server, please wait'"],
            &["/bin/sh","-c","printf '\\0\\0\\0\\5\\2\\0\\0\\0\\3'; cat >/dev/null"]] {
            let mut cmd=Command::new(args[0]);
            cmd.args(&args[1..]);
            assert!(Channel::start(cmd).is_err(),"{args:?}");
        }
    }

    #[test]
    fn list_and_follow() {
        let Some(c)=local() else {return};
        let dir=tempfile::tempdir().unwrap();
        let (root,stop)=(dir.path(),gio::Cancellable::new());
        fs::create_dir_all(root.join("a/b")).unwrap();
        for n in 0..450 {fs::write(root.join(format!("a/file {n}")),vec![b'x';n]).unwrap();}
        for (to,name) in [("b","folder"),("file 3","file"),("nowhere","broken"),("/etc","far")] {std::os::unix::fs::symlink(to,root.join("a").join(name)).unwrap();}
        let items=c.list(root,Path::new("a"),&stop).unwrap().unwrap();
        assert_eq!(items.len(),450+5);
        let find=|name:&str|items.iter().find(|i|i.name==name).unwrap();
        assert!(find("b").attrs.is_dir() && find("b").link.is_none());
        assert_eq!(find("file 449").attrs.size,Some(449));
        assert!(find("file 1").owner.is_some());
        for (name,to,folder) in [("folder","b",true),("file","file 3",false),("broken","nowhere",false),("far","/etc",true)] {
            assert_eq!(find(name).link,Some((to.to_owned(),folder)));
        }
        // A path through a link is not a real folder. The server knows where it leads.
        assert!(c.list(root,Path::new("a/folder"),&stop).unwrap().is_none());
        assert_eq!(c.real(&root.join("a/folder"),&stop).unwrap(),fs::canonicalize(root.join("a/b")).unwrap());
        assert!(c.list(root,Path::new("a/file 1"),&stop).unwrap().is_none());
        assert_eq!(c.list(root,Path::new("missing/x"),&stop).err(),Some(Refused(MISSING)));
        assert_eq!(c.list(root,Path::new("a/b"),&stop).unwrap().unwrap().len(),0);
    }

    #[test]
    fn upload_small_files() {
        let Some(c)=local() else {return};
        let dir=tempfile::tempdir().unwrap();
        let (src,dest,stop)=(dir.path().join("src"),dir.path().join("dest"),gio::Cancellable::new());
        fs::create_dir(&dest).unwrap();
        let data:Vec<u8>=(0..200_000u32).map(|n|(n*7) as u8).collect();
        fs::write(&src,&data).unwrap();
        fs::set_permissions(&src,fs::Permissions::from_mode(0o640)).unwrap();
        let stamp=std::time::UNIX_EPOCH+Duration::from_secs(1_600_000_000);
        fs::File::options().write(true).open(&src).unwrap().set_modified(stamp).unwrap();
        let name=OsStr::new("new file");
        let out=dest.join(name);
        let part=partial();
        let both=(part.as_str(),name);
        let put=|old:Option<&Attrs>,cancel:&gio::Cancellable|c.put(&src,&dest,both,old,cancel,&mut |_,_|{});
        let count=||fs::read_dir(&dest).unwrap().count();
        put(None,&stop).unwrap();
        assert_eq!(fs::read(&out).unwrap(),data);
        let meta=fs::metadata(&out).unwrap();
        assert_eq!((meta.permissions().mode()&0o777,meta.modified().unwrap(),meta.nlink()),(0o640,stamp,1));
        // Without a question nothing is replaced, not even an empty file or a link.
        fs::write(&out,"mine").unwrap();
        assert!(matches!(put(None,&stop),Err(Refused(_))));
        assert_eq!((fs::read(&out).unwrap(),count()),(b"mine".to_vec(),1));
        // Replace the file that was there when the user agreed, and keep its rights.
        fs::set_permissions(&out,fs::Permissions::from_mode(0o600)).unwrap();
        let (folder,old)=c.look(&dest,name,&stop).unwrap();
        assert!(folder.is_dir());
        put(old.as_ref(),&stop).unwrap();
        assert_eq!((fs::read(&out).unwrap()==data,fs::metadata(&out).unwrap().permissions().mode()&0o777,count()),(true,0o600,1));
        fs::write(&out,"changed meanwhile").unwrap();
        assert!(matches!(put(old.as_ref(),&stop),Err(Final(_))));
        assert_eq!((fs::read(&out).unwrap(),count()),(b"changed meanwhile".to_vec(),1));
        // A cancelled or refused file leaves nothing behind.
        fs::remove_file(&out).unwrap();
        let cancel=gio::Cancellable::new();
        let stopped=c.put(&src,&dest,both,None,&cancel,&mut |_,_|cancel.cancel());
        assert_eq!((stopped,count()),(Err(Stopped),0));
        assert!(c.put(&src,&dir.path().join("missing"),both,None,&stop,&mut |_,_|{}).is_err());
        assert_eq!(c.look(&dest,name,&stop).unwrap().1,None);
        c.mkdir(&dest.join("sub"),0o750,&stop).unwrap();
        assert!(c.mkdir(&dest.join("sub"),0o750,&stop).is_err());
        assert_eq!(fs::metadata(dest.join("sub")).unwrap().permissions().mode()&0o777,0o750);
    }

    #[test]
    fn many_at_once_and_the_end() {
        let Some(c)=local() else {return};
        let dir=tempfile::tempdir().unwrap();
        let (src,dest)=(dir.path().join("src"),dir.path().join("dest"));
        fs::create_dir(&dest).unwrap();
        fs::write(&src,"content").unwrap();
        thread::scope(|s|for t in 0..8 {
            let (c,src,dest)=(&c,&src,&dest);
            s.spawn(move ||for n in 0..25 {
                c.put(src,dest,(&partial(),OsStr::new(&format!("{t}-{n}"))),None,&gio::Cancellable::new(),&mut |_,_|{}).unwrap();
            });
        });
        assert_eq!(fs::read_dir(&dest).unwrap().count(),200);
        // Requests fail at once when the helper ends, and nobody waits for ever.
        c.shared.child.lock().unwrap().kill().unwrap();
        let since=Instant::now();
        while c.live() && since.elapsed()<Duration::from_secs(5) {thread::sleep(Duration::from_millis(10));}
        assert_eq!(c.real(Path::new("/"),&gio::Cancellable::new()).err(),Some(Gone));
    }
}
