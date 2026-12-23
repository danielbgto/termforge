// Linux local panes only. Follow the VTE child through the logging and
// highlighting PTYs. Never inspect terminal text, input or shell history.
use crate::session::Remote;
use std::{fs, path::Path};

#[derive(PartialEq,Eq,Debug)]
struct Job {
    parent:i32, group:i32, session:i32, tty:i32, foreground:i32, start:u64,
}

fn stat(line:&str)->Option<Job> {
    // The parenthesized comm field can contain spaces and closing parentheses.
    let fields:Vec<_>=line.rsplit_once(") ")?.1.split_whitespace().collect();
    Some(Job{parent:fields.get(1)?.parse().ok()?,group:fields.get(2)?.parse().ok()?,
        session:fields.get(3)?.parse().ok()?,tty:fields.get(4)?.parse().ok()?,
        foreground:fields.get(5)?.parse().ok()?,start:fields.get(19)?.parse().ok()?})
}

fn job(pid:i32)->Option<Job> {
    stat(&fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

fn ssh(pid:i32)->bool {
    fs::read_link(format!("/proc/{pid}/exe")).is_ok_and(|p|p==Path::new("/usr/bin/ssh") || p==Path::new("/bin/ssh"))
}

fn parse(line:&[u8])->Option<Remote> {
    if !line.ends_with(&[0]) || line.len()>16384 {return None;}
    let mut args=std::str::from_utf8(&line[..line.len()-1]).ok()?.split('\0');
    args.next()?;
    let (mut user,mut port,mut jump,mut key)=("","","","");
    let target=loop {
        let arg=args.next()?;
        if arg=="--" {break args.next()?;}
        if !arg.starts_with('-') {break arg;}
        if matches!(arg,"-A"|"-a"|"-C"|"-q"|"-v"|"-vv"|"-vvv"|"-t"|"-tt"|"-X"|"-x"|"-Y") {continue;}
        let slot=match arg.get(..2)? {
            "-p"=>&mut port,"-l"=>&mut user,"-J"=>&mut jump,"-i"=>&mut key,
            _=>return None,
        };
        if !slot.is_empty(){return None;}
        *slot=if arg.len()==2 {args.next()?} else {arg.get(2..)?};
        if slot.is_empty() || slot.trim()!=*slot {return None;}
    };
    if args.next().is_some() || target.is_empty() || target.trim()!=target {return None;}
    let dest=if user.is_empty(){target.to_owned()}else{format!("{user}@{target}")};
    let mut remote=Remote::parse(&dest,port).ok()?;
    remote.set_jump(jump).ok()?;
    if !key.is_empty() {
        if !Path::new(key).is_absolute() || key.contains(',') || key.chars().any(char::is_control) {return None;}
        remote.profile.auth=2;
        remote.profile.identity=key.into();
    }
    Some(remote)
}

fn wrapper(pid:i32)->bool {
    let Ok(exe)=fs::read_link(format!("/proc/{pid}/exe")) else {return false};
    std::env::current_exe().is_ok_and(|bin|bin==exe) ||
        exe.file_name().and_then(|n|n.to_str()).is_some_and(|n|n.starts_with("python") || n=="ct")
}

// Some kernels lack task/<pid>/children. Cache only the wrapper-to-PTY
// relationship. Revalidate it before use, never cache the foreground job.
fn inner(pid:i32,outer:&Job)->Option<i32> {
    use std::cell::RefCell;
    thread_local! {
        static CACHE:RefCell<std::collections::HashMap<(i32,u64),i32>>=RefCell::new(std::collections::HashMap::new());
    }
    let valid=|id:i32| job(id).is_some_and(|j|j.parent==pid && j.session==id && j.tty!=0 && j.tty!=outer.tty);
    let key=(pid,outer.start);
    if let Some(id)=CACHE.with(|cache|cache.borrow().get(&key).copied()).filter(|id|valid(*id)) {
        return Some(id);
    }
    let ids:Vec<i32>=match fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")) {
        Ok(s)=>s.split_whitespace().filter_map(|s|s.parse().ok()).collect(),
        Err(e) if e.kind()==std::io::ErrorKind::NotFound=>{
            use std::os::unix::fs::MetadataExt;
            let uid=fs::metadata(format!("/proc/{pid}")).ok()?.uid();
            fs::read_dir("/proc").ok()?.flatten().filter_map(|entry|{
                let id=entry.file_name().to_str()?.parse::<i32>().ok()?;
                (entry.metadata().ok()?.uid()==uid).then_some(id)
            }).collect()
        }
        Err(_)=>return None,
    };
    let mut matched=ids.into_iter().filter(|id|valid(*id));
    let id=matched.next()?;
    if matched.next().is_some(){return None;}
    CACHE.with(|cache|{
        let mut map=cache.borrow_mut();
        if map.len()>=256 {map.clear();}
        map.insert(key,id);
    });
    Some(id)
}

fn detect(mut pid:i32)->Option<(i32,Job)> {
    for _ in 0..5 {
        let shell=job(pid)?;
        if shell.tty==0 || shell.foreground<=0 {return None;}
        let fg=shell.foreground;
        if fg!=pid {
            let client=job(fg)?;
            if client.parent!=pid || client.tty!=shell.tty || client.session!=shell.session ||
                client.group!=fg || client.foreground!=fg || !ssh(fg) {return None;}
            return Some((fg,client));
        }
        if ssh(pid) {return Some((pid,shell));}
        if !wrapper(pid) {return None;}
        pid=inner(pid,&shell)?;
    }
    None
}

pub fn current(root:i32)->Option<Remote> {
    let (pid,before)=detect(root)?;
    let bytes=fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    let remote=parse(&bytes)?;
    if detect(root)?!=(pid,before) {return None;}
    Some(remote)
}

pub fn caption(r:&Remote)->String {
    let host=r.target.rsplit('@').next().unwrap_or(&r.target);
    format!("SSH - {host}")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typed_ssh() {
        let host=parse(b"ssh\x00192.0.2.109\0").unwrap();
        assert_eq!(caption(&host),"SSH - 192.0.2.109");
        assert_eq!(host.port,None);
        let r=parse(b"ssh\0-p2222\0-J\0gw,ops@jump\0-l\0demo\0-i\0/home/demo/key\0alias\0").unwrap();
        assert_eq!(r.target,"demo@alias");
        assert_eq!(r.port,Some(2222));
        assert_eq!(r.jump,"gw,ops@jump");
        assert_eq!(r.profile.identity,"/home/demo/key");
        assert!(r.key.is_empty());
        assert_eq!(caption(&r),"SSH - alias");
        for bad in ["ssh\0-host\0","ssh\0-p\0bad\0box\0","ssh\0box\0command\0",
                    "ssh\0-F\0config\0box\0","ssh\0-oProxyJump=gw\0box\0","ssh\0-i\0relative\0host\0"] {
            assert!(parse(bad.as_bytes()).is_none());
        }
    }
    #[test]
    fn linux_stat_fields() {
        let j=stat("40 (a ) shell) S 31 40 40 34816 48 0 0 0 0 0 0 0 0 0 0 0 1 0 1234 0").unwrap();
        assert_eq!((j.parent,j.foreground,j.start),(31,48,1234));
    }
}
