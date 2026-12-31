// One private SSHFS process per Files tab. Never treat a bare mountpoint as remote.
use crate::{session::Remote,sftp::Channel};
use std::{env, fs, io::{BufRead, BufReader}, os::unix::fs::DirBuilderExt,
    path::{Path,PathBuf}, process::{Command,Child,ChildStdin,Stdio}, sync::{Arc,Mutex},
    time::{Instant,Duration}, thread};
use gtk::{gio,prelude::*};

pub struct Mount {
    pub path: PathBuf,
    child: Option<Child>,
    // SSHFS ends when this pipe closes.
    hold: Mutex<Option<ChildStdin>>,
    // What SSH and SSHFS said, for example why a login failed.
    said: Arc<Mutex<String>>,
    // The folder shows / of the server, or the home folder of the account.
    root: bool,
    host: String,
    control: Option<Control>,
    direct: Mutex<Direct>,
}
// The socket of the SSH connection below SSHFS. One more SFTP channel can use it
// without a login. It is ours, or the one from the SSH configuration of the user.
struct Control {path:PathBuf,own:bool}
enum Direct {Unused,Open(Arc<Channel>),Never}

// Escape a single value only. The mount_options list has real separators.
fn fuse_option(value:&str)->String {value.replace(',',r"\,")}

// OpenSSH splits an option at spaces, unless the value is in quotes.
fn ssh_value(value:&str)->String {
    if value.chars().any(|c|c.is_whitespace() || matches!(c,'"'|'\''|'\\'|'#')) {
        format!("\"{}\"",value.replace('\\',r"\\").replace('"',"\\\""))
    } else {value.to_owned()}
}

// SSHFS splits its ssh_command at spaces. OpenSSH also accepts a tab in a value.
fn ssh_word(value:&str)->String {value.replace(' ',"\t")}

fn spec(r:&Remote, root:bool) -> String {
    let mut args = r.command(true);
    format!("{}:{}",args.pop().expect("SFTP destination"),if root {"/"} else {""})
}

fn control(r:&Remote,config:Option<&str>,common:&[String],own:&Path)->Option<Control> {
    let mut cmd=Command::new("/usr/bin/ssh");
    cmd.arg("-G");
    if let Some(file)=config {cmd.args(["-F",file]);}
    for option in common.iter().map(String::as_str).chain(r.options()) {cmd.args(["-o",option]);}
    if let Some(port)=r.port {cmd.arg("-p").arg(port.to_string());}
    let out=cmd.args(["--",&r.target]).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    let text=String::from_utf8(out.stdout).ok().filter(|_|out.status.success())?;
    if let Some(path)=text.lines().find_map(|l|l.strip_prefix("controlpath ")).filter(|p|*p!="none") {return Some(Control{path:path.into(),own:false});}
    // OpenSSH adds some letters, and the name of a socket is short.
    let plain=own.to_str().is_some_and(|p|p.len()<=85 && p.bytes().all(|c|c.is_ascii_alphanumeric() || b"/._-".contains(&c)));
    plain.then(||Control{path:own.to_owned(),own:true})
}

fn listed(table:&str, path:&Path) -> bool {
    table.lines().any(|line| {
        let Some((fields,info)) = line.split_once(" - ") else {return false};
        let Some(target) = fields.split_whitespace().nth(4) else {return false};
        (info.starts_with("fuse.sshfs ") || info.starts_with("fuse.termforge ")) &&
            Path::new(&target.replace("\\040"," ").replace("\\134","\\")) == path
    })
}

impl Mount {
    pub fn live(&self) -> bool {
        fs::read_to_string("/proc/self/mountinfo").map(|s|listed(&s,&self.path)).unwrap_or(false)
    }

    pub fn connect(remote:&Remote, root:bool, cancel:&gio::Cancellable) -> Result<Self,String> {
        use std::sync::atomic::{AtomicU64,Ordering};
        static NEXT:AtomicU64 = AtomicU64::new(0);
        let base = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
            .ok_or("Missing XDG_RUNTIME_DIR. Start from a desktop session.")?;
        let path = base.join(format!("termforge-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        let installed = env::var_os("PATH").is_some_and(|dirs|env::split_paths(&dirs).any(|d|d.join("sshfs").is_file()));
        if !installed {return Err("SFTP needs sshfs. Install the package fuse-sshfs.".into());}
        fs::DirBuilder::new().mode(0o700).create(&path).map_err(|e|format!("Private folder: {e}"))?;
        let mut m = Self {path,child:None,hold:Mutex::default(),said:Arc::default(),root,host:String::new(),control:None,direct:Mutex::new(Direct::Unused)};
        // The supervisor owns SSHFS. It watches a dedicated pipe from the
        // GUI so even an abrupt process exit releases the filesystem.
        let mut cmd = Command::new("/usr/bin/python3");
        cmd.args(["-I","-c",include_str!("mount_guard.py"),"sshfs"]);
        let login_route=remote;
        let (prepared,config)=crate::domain::prepare(remote)?;
        let remote=&prepared;
        let common=crate::ssh_options::parse(&remote.profile.ssh_extra)?.common;
        m.host=remote.target.clone();
        m.control=control(remote,config.as_deref(),&common,&m.path.with_extension("ssh"));
        if let Some(path)=config {cmd.args(["-F",&path]);}
        if env::var_os("TERMFORGE_SHOW_MOUNTS").is_none() {
            cmd.args(["-o","subtype=termforge"]);
        }
        let mut ssh=String::from("/usr/bin/ssh");
        if !remote.jump.is_empty() {
            let mut checked=remote.clone();
            checked.set_jump(&remote.jump).map_err(str::to_owned)?;
            ssh.push_str(&format!(" -J {}",checked.jump));
        }
        // SSHFS itself accepts only some of the options of OpenSSH.
        for option in common {ssh.push_str(&format!(" -o{}",ssh_word(&option)));}
        if ssh.contains(' ') {cmd.arg("-o").arg(format!("ssh_command={}",fuse_option(&ssh.replace('\\',r"\\"))));}
        cmd.args(["-f","-o"]).arg(crate::session::mount_options(&remote.profile));
        if let Some(port)=remote.port {cmd.arg("-p").arg(port.to_string());}
        if remote.profile.auth==2 {cmd.arg("-o").arg(format!("IdentityFile={}",fuse_option(&ssh_value(&remote.profile.identity).replace('\\',r"\\"))));}
        let own=m.control.as_ref().filter(|c|c.own);
        for option in remote.options() {
            if own.is_some() && option.starts_with("Control") {continue;}
            cmd.arg("-o").arg(fuse_option(option));
        }
        if let Some(c)=own {cmd.arg("-o").arg(format!("ControlMaster=yes,ControlPath={},ControlPersist=no",c.path.display()));}
        cmd.arg(spec(remote,root)).arg(&m.path).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
        if !remote.key.is_empty() || !remote.profile.hop_keys.is_empty() {
            for setting in crate::auth::environment(login_route) {
                if let Some((k,v))=setting.split_once('=') {cmd.env(k,v);}
            }
        } else if Path::new("/usr/bin/ksshaskpass").is_file() {
            cmd.env("SSH_ASKPASS","/usr/bin/ksshaskpass").env("SSH_ASKPASS_REQUIRE","force");
        } else if env::var_os("SSH_ASKPASS").is_some() {
            cmd.env("SSH_ASKPASS_REQUIRE","force");
        }
        let mut child = cmd.spawn().map_err(|e|format!("Cannot start sshfs: {e}. Install fuse-sshfs."))?;
        let err = child.stderr.take().unwrap();
        m.hold = Mutex::new(child.stdin.take());
        m.child = Some(child);
        let log = m.said.clone();
        thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                if let Ok(mut s) = log.lock() {
                    if s.len()<2048 {s.push_str(line.trim()); s.push('\n');}
                }
            }
        });
        let start = Instant::now();
        loop {
            if cancel.is_cancelled() {return Err("Connection cancelled".into());}
            if m.child.as_mut().unwrap().try_wait().map_err(|e|e.to_string())?.is_some() {
                thread::sleep(Duration::from_millis(80));
                return Err(format!("Login failed · {}",m.reason()));
            }
            if m.live() {return Ok(m);}
            if start.elapsed()>Duration::from_secs(120) {return Err("SSHFS timed out waiting for login".into());}
            thread::sleep(Duration::from_millis(100));
        }
    }
}

// The line that explains the end, then everything that SSH said if there was more.
fn reason(said:&str)->String {
    let lines:Vec<_>=said.lines().filter(|l|!l.is_empty()).collect();
    // These only say that nothing more comes, from SSHFS and behind a jump host.
    let empty=|l:&&&str|["read: ","Connection closed by UNKNOWN","Disconnected from "].iter().any(|p|l.starts_with(p));
    let Some(line)=lines.iter().rev().find(|l|!empty(l)).or(lines.last()) else {return "The connection to the server ended".into()};
    if lines.iter().filter(|l|!empty(l)).count()>1 {format!("{line}\n\n{}",lines.join("\n"))} else {(*line).to_owned()}
}

impl Mount {
    // SSHFS mounts first and logs in then. This answers when the login is done.
    pub fn ready(&self)->Result<(),String> {
        if fs::metadata(&self.path).is_ok() && self.live() {return Ok(());}
        // The explanation can come a moment later.
        for _ in 0..10 {
            if self.said.lock().is_ok_and(|s|!s.is_empty()) {break;}
            thread::sleep(Duration::from_millis(50));
        }
        Err(self.reason())
    }
    pub fn reason(&self)->String {reason(&self.said.lock().map_or(String::new(),|s|s.clone()))}
    // End the connection now, also if a thread still waits for it.
    pub fn close(&self) {if let Ok(mut h)=self.hold.lock() {h.take();}}
    // The same place on the server, split into the start and the path from there.
    pub fn remote(&self,path:&Path)->Option<(&'static Path,PathBuf)> {
        let rest=path.strip_prefix(&self.path).ok()?;
        Some((Path::new(if self.root {"/"} else {"."}),rest.to_owned()))
    }
    pub fn home(&self)->bool {!self.root}
    // The direct channel, opened when it is first needed. It is optional.
    pub fn channel(&self)->Option<Arc<Channel>> {
        let mut direct=self.direct.lock().ok()?;
        match &*direct {
            Direct::Open(c) if c.live()=>return Some(c.clone()),
            Direct::Never=>return None,
            _=>(),
        }
        if fs::metadata(&self.path).is_err() || !self.live() {return None;}
        let opened=self.control.as_ref().and_then(|control| {
            let mut cmd=Command::new("/usr/bin/ssh");
            // Without the shared connection, a login of its own must not start.
            cmd.args(["-T","-F","/dev/null","-S"]).arg(&control.path).args(["-o","ControlMaster=no","-o","BatchMode=yes",
                "-o","ProxyCommand=/usr/bin/false","-s","--",&self.host,"sftp"]);
            Channel::start(cmd).ok()
        });
        *direct=opened.clone().map_or(Direct::Never,Direct::Open);
        opened
    }
}

impl Drop for Mount {
    fn drop(&mut self) {
        self.close();
        if let Some(mut child)=self.child.take() {
            // SSH removes its socket itself, unless something ended it by force.
            let socket=self.control.take().filter(|c|c.own);
            // Never block GTK on a FUSE unmount or a network timeout.
            thread::spawn(move || {
                let _=child.wait();
                if let Some(c)=socket {let _=fs::remove_file(c.path);}
            });
            return;
        }
        let _ = fs::remove_dir(&self.path);
    }
}

#[test]
fn key_path_with_spaces() {
    assert_eq!(ssh_value("/home/me/.ssh/id"),"/home/me/.ssh/id");
    assert_eq!(ssh_value("/home/me/my key"),"\"/home/me/my key\"");
    assert_eq!(ssh_value(r#"/a "b" \c"#),r#""/a \"b\" \\c""#);
    // OpenSSH reads back what we mean.
    for path in ["/tmp/my key","/tmp/it's",r#"/tmp/a "b" \c #1"#] {
        let out=std::process::Command::new("/usr/bin/ssh").args(["-F","/dev/null","-G","-o"])
            .arg(format!("IdentityFile={}",ssh_value(path))).arg("host").output().unwrap();
        let text=String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(text.lines().any(|l|l==format!("identityfile {path}")),"{path}: {}",String::from_utf8_lossy(&out.stderr));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exclusive_password_is_one_fuse_option(){
        let mut r=Remote::parse("test","").unwrap();
        r.profile.auth=0;
        r.profile.exclusive=true;
        let opts:Vec<_>=r.options().into_iter().map(fuse_option).collect();
        assert!(opts.iter().any(|o|o==r"PreferredAuthentications=password\,keyboard-interactive"));
        assert!(r.options().contains(&"PreferredAuthentications=password,keyboard-interactive"));
    }
    #[test]
    fn reasons_of_a_failed_login() {
        assert_eq!(reason("me@box: Permission denied (publickey).\nread: Connection reset by peer\n"),"me@box: Permission denied (publickey).");
        assert_eq!(reason("me@hop: Permission denied (password).\nConnection closed by UNKNOWN port 65535\nread: Connection reset by peer\n"),"me@hop: Permission denied (password).");
        assert_eq!(reason("no such identity: /k\nme@box: Permission denied.\nread: x\n"),"me@box: Permission denied.\n\nno such identity: /k\nme@box: Permission denied.\nread: x");
        assert_eq!(reason("Received disconnect: Too many authentication failures\nDisconnected from box port 22\nread: x\n"),"Received disconnect: Too many authentication failures");
        assert_eq!(reason("read: Connection reset by peer\n"),"read: Connection reset by peer");
        assert_eq!(reason("\n"),"The connection to the server ended");
    }
    #[test]
    fn mount_identity() {
        let data = "52 21 0:44 / /run/user/1000/termforge-9-0 rw - fuse.sshfs host:/ rw";
        assert!(listed(data,Path::new("/run/user/1000/termforge-9-0")));
        assert!(!listed(data,Path::new("/run/user/1000/termforge-9-1")));
        assert!(listed(&data.replace("fuse.sshfs","fuse.termforge"),Path::new("/run/user/1000/termforge-9-0")));
        assert!(!listed(&data.replace("fuse.sshfs","tmpfs"),Path::new("/run/user/1000/termforge-9-0")));
        let host = Remote::parse("user@server","").unwrap();
        assert_eq!(spec(&host,false),"user@server:");
        assert_eq!(spec(&host,true),"user@server:/");
        assert_eq!(spec(&Remote::parse("me@::1","2200").unwrap(),true),"me@[::1]:/");
    }
}
