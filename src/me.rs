// TermForge starts its own program again as a helper: for recording, highlighting,
// saved passwords and the RDP view. An update replaces the program file while the
// window is open. The old path then leads to nothing or to another version.
use std::{fs,os::unix::fs::MetadataExt,path::Path,sync::OnceLock};

static STARTED:OnceLock<Option<String>>=OnceLock::new();

fn link()->Option<String> {fs::read_link("/proc/self/exe").ok()?.into_os_string().into_string().ok()}
// The path when the program started. Call it once before an update can happen.
pub fn started()->Option<&'static str> {STARTED.get_or_init(link).as_deref()}

fn same(path:&str)->bool {
    let id=|p:&Path|fs::metadata(p).ok().map(|m|(m.dev(),m.ino()));
    id(Path::new(path)).is_some_and(|a|Some(a)==id(Path::new("/proc/self/exe")))
}
pub fn replaced()->bool {started().is_some_and(|p|!same(p))}

// A path that leads to this very program as long as it runs. Linux keeps the old
// file for that time.
pub fn program()->Option<String> {
    started().filter(|p|same(p)).map(str::to_owned)
        .or_else(||Some(format!("/proc/{}/exe",std::process::id())).filter(|p|Path::new(p).exists()))
}

// Commands of open tabs still have the path from before the update.
pub fn refresh(args:&mut [String],env:&mut [String]) {
    if !replaced() {return;}
    if let (Some(old),Some(new))=(started(),program()) {swap(args,env,old,&new);}
}
fn swap(args:&mut [String],env:&mut [String],old:&str,new:&str) {
    for arg in args.iter_mut().filter(|a|*a==old) {*arg=new.to_owned();}
    for pair in env.iter_mut() {
        if let Some((name,_))=pair.split_once('=').filter(|(_,value)|*value==old) {*pair=format!("{name}={new}");}
    }
}

#[test]
fn helper_path() {
    let now=program().unwrap();
    assert_eq!(Some(now.as_str()),started());
    assert!(!replaced() && !same("/usr/bin/env") && !same("/missing/file"));
    let mut args=vec!["/a/termforge".to_owned(),"--flag".into(),"/a/termforge2".into()];
    let mut env=vec!["SSH_ASKPASS=/a/termforge".to_owned(),"OTHER=x=/a/termforge".into()];
    swap(&mut args,&mut env,"/a/termforge","/proc/7/exe");
    assert_eq!(args,["/proc/7/exe","--flag","/a/termforge2"]);
    assert_eq!(env,["SSH_ASKPASS=/proc/7/exe","OTHER=x=/a/termforge"]);
}
