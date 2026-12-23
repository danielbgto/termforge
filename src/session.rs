use std::env;

#[derive(Clone,Debug,Default,PartialEq,serde::Serialize,serde::Deserialize)]
#[serde(default)]
pub struct Profile {
    pub rdp_options:crate::rdp_options::Options,
    pub web_private:bool,
    pub ssh_start:String,
    pub ssh_extra:String,
    pub tunnels:Vec<crate::ssh_options::Tunnel>, pub tunnel_only:bool,
    pub log_mode:u32, pub history_mode:u32,
    pub hop_keys:std::collections::BTreeMap<String,String>,
    // 0.18.0 stored monitor=false even for profiles never configured.
    // Start existing profiles enabled and persist subsequent opt-outs.
    pub monitor_disabled:bool, pub interval:u32, pub metrics:u32,
    pub network_mode:u32, pub network_interface:String,
    pub monitor_user:String,
    pub title:String, pub auth:u32, pub identity:String, pub exclusive:bool,
    pub compression:bool, pub x11:bool, pub agent:bool,
    pub startup:bool, pub retry:bool, pub display:u32, pub clipboard:bool,
    pub sound:bool, pub admin:bool, pub client:u32, pub highlight:u32,
    pub timeout:u32, pub alive:u32,
}

impl Profile {
    pub fn interface_ok(name:&str)->bool {
        !name.is_empty() && name.len()<=15 && !matches!(name,"."|"..") &&
            name.bytes().all(|c|c.is_ascii_alphanumeric() || b"_.-".contains(&c))
    }
    pub fn monitor_interval(&self)->u32 {
        self.interval.clamp(2,120)
    }
    pub fn monitor_metrics(&self)->u32 {
        match self.metrics & 63 {0=>63, mask=>mask}
    }
    pub fn monitor_active(&self,rdp:bool)->bool {
        !self.monitor_disabled && (!rdp || !self.monitor_user.trim().is_empty())
    }
    pub fn encode(&self)->String {serde_json::to_string(self).expect("profile serialization")}
    pub fn decode(s:&str)->Result<Self,serde_json::Error> {serde_json::from_str(s)}
    pub fn caption<'a>(&'a self,default:&'a str)->&'a str {
        if self.title.is_empty() {default} else {&self.title}
    }
}


#[derive(Clone, Debug, PartialEq)]
pub struct Remote {
    pub profile:Profile,
    pub target: String,
    pub port: Option<u16>,
    pub key: String,
    pub independent: bool,
    pub rdp: Option<String>,
    pub jump: String,
}

impl Remote {
    pub fn parse(target: &str, port: &str) -> Result<Self, &'static str> {
        let target = target.trim();
        let valid = |s: &str| !s.is_empty() && !s.starts_with('-') &&
            s.bytes().all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c));
        // OpenSSH also takes the last @, so the login can be user@domain.
        let host = match target.rsplit_once('@') {
            Some((name, host)) if match name.split_once('\\').or_else(||name.split_once('@')) {
                Some((first,second)) => valid(first) && valid(second),
                None => valid(name),
            } => host,
            Some(_) => return Err("Check the SSH username."),
            None => target,
        };
        if !valid(host) && host.parse::<std::net::Ipv6Addr>().is_err() {
            return Err("Enter a host name, IP address or SSH alias. Use the port field for the port.");
        }
        let port = match port.trim() {
            "" => None,
            p => Some(p.parse::<u16>().ok().filter(|n| *n > 0)
                .ok_or("Port must be 1–65535 or blank.")?),
        };
        Ok(Self { profile:Profile::default(),target: target.into(), port, key:String::new(), independent:false, rdp:None, jump:String::new() })
    }

    // Accept host:port and [IPv6]:port as people copy them. The port field wins
    // only if both agree.
    pub fn address(host:&str,port:&str)->Result<(String,String),&'static str> {
        let (text,port)=(host.trim(),port.trim());
        let (login,place)=text.rsplit_once('@').map_or(("",text),|(_,h)|(&text[..text.len()-h.len()],h));
        let (name,extra)=if let Some((ip,tail))=place.strip_prefix('[').and_then(|s|s.split_once(']')) {
            (ip,if tail.is_empty() {None} else {Some(tail.strip_prefix(':').ok_or("Check the port after the address.")?)})
        } else if place.matches(':').count()==1 {
            let (name,tail)=place.split_once(':').unwrap_or((place,""));
            (name,Some(tail))
        } else {(place,None)};
        let Some(extra)=extra else {return Ok((format!("{login}{name}"),port.to_owned()));};
        if extra.parse::<u16>().ok().filter(|n|*n>0).is_none() {return Err("Port must be 1–65535 or blank.");}
        if !port.is_empty() && port.parse::<u16>()!=extra.parse::<u16>() {return Err("The address and the port field have different ports. Enter the port once.");}
        Ok((format!("{login}{name}"),extra.to_owned()))
    }

    pub fn set_jump(&mut self, value:&str)->Result<(),&'static str> {
        let value=value.trim();
        if value.is_empty() {self.jump.clear();return Ok(());}
        let mut seen=std::collections::HashSet::new();
        for hop in value.split(',') {
            let r=Self::hop(hop)?;
            if !seen.insert((r.target,r.port)) {return Err("Remove the repeated jump host.");}
        }
        self.jump=value.to_owned();
        Ok(())
    }

    pub fn hop(value:&str)->Result<Self,&'static str> {
        let (host,port)=match value.split_once(':') {
            Some((h,p)) if !p.is_empty() && p.bytes().all(|c|c.is_ascii_digit())=>(h,p),
            Some(_)=>return Err("Use user@host:port or an SSH alias."),
            None=>(value,""),
        };
        if host.trim()!=host || host.eq_ignore_ascii_case("none") || host.ends_with("@none") {
            return Err("Invalid jump host.");
        }
        Self::parse(host,port)
    }

    pub fn keys(&self)->std::collections::BTreeSet<String> {
        self.profile.hop_keys.values().chain(std::iter::once(&self.key))
            .filter(|s|!s.is_empty()).cloned().collect()
    }

    pub fn local_profile()->Self {
        Self{profile:Profile::default(),target:"local-shell:".into(),port:None,key:String::new(),independent:false,rdp:None,jump:String::new()}
    }

    pub fn web_url(&self)->Option<&str> {self.target.strip_prefix("web:")}

    pub fn custom(&self)->bool {
        if self.target.starts_with("smb://") || self.web_url().is_some() || self.target.starts_with("vnc:") {return true;}
        if self.target=="local-shell:" {return true;}
        self.target.starts_with("cmd:") || self.target.starts_with("asbru:")
    }

    pub fn title(&self) -> String {
        if self.target.starts_with("smb://"){return format!("SMB · {}",self.target);}
        if let Some(host)=self.target.strip_prefix("vnc:"){return format!("VNC · {} · {}",host,self.port.unwrap_or(5900));}
        if let Some(url)=self.web_url(){return format!("Web · {url}");}
        if self.target=="local-shell:" {return "Local shell".into();}
        if self.target.starts_with("cmd:") {return "Generic Command".into();}
        if self.target.starts_with("asbru:") {return "Disabled shortcut · F2 to replace".into();}
        if let Some(login)=&self.rdp {
            return format!("RDP · {}:{} · {login}",self.target,self.port.unwrap_or(3389));
        }
        match self.port {
            Some(p) => format!("{} · {p}", self.target),
            None => self.target.clone(),
        }
    }

    pub fn options(&self)->Vec<&'static str> {
        let mut opts=Vec::new();
        if INDEPENDENT.load(Ordering::Relaxed) || self.independent || !self.jump.is_empty() || crate::ssh_options::has_tunnels(&self.profile) {opts.extend(["ControlMaster=no","ControlPath=none"]);}
        if !self.key.is_empty() {
            opts.push("FingerprintHash=sha256");
            opts.push("NumberOfPasswordPrompts=1");
        }
        let p=&self.profile;
        if p.compression {opts.push("Compression=yes");}
        if p.auth==2 {
            opts.push("IdentitiesOnly=yes");
            if p.exclusive {opts.push("PreferredAuthentications=publickey");}
        } else if p.auth==0 && p.exclusive {opts.push("PreferredAuthentications=password,keyboard-interactive");}
        opts
    }

    pub fn command(&self, transfer: bool) -> Vec<String> {
        match self.checked_command(transfer) {
            Ok(args)=>args,
            Err(e)=>vec!["/usr/bin/printf".into(),"%s\\n".into(),e],
        }
    }

    pub fn checked_command(&self, transfer:bool)->Result<Vec<String>,String> {
        let (remote,config)=crate::domain::prepare(self)?;
        let extra=if transfer {Vec::new()} else {crate::ssh_options::arguments(&self.profile)?};
        Ok(remote.arguments(transfer,config,extra))
    }

    // For a second login to the same host. The tunnels stay with the first one,
    // because its ports are in use.
    pub fn without_tunnels(&self,terminal:bool)->Self {
        let mut r=self.clone();
        r.profile.tunnels.clear();
        r.profile.tunnel_only=false;
        r.profile.ssh_extra=crate::ssh_options::without_tunnels(&r.profile.ssh_extra,terminal);
        r
    }

    fn arguments(&self,transfer:bool,config:Option<String>,extra:Vec<String>)->Vec<String> {
        let mut args = vec![if transfer { "/usr/bin/sftp" } else { "/usr/bin/ssh" }.to_owned()];
        if let Some(path)=config {args.extend(["-F".to_owned(),path]);}
        if let Some(port) = self.port {
            args.push(if transfer { "-P" } else { "-p" }.to_owned());
            args.push(port.to_string());
        }
        // OpenSSH keeps the first value, so the options of the user come first.
        args.extend(extra);
        let p=&self.profile;
        if !transfer && p.agent {args.push("-A".into());}
        if !transfer && p.x11 {args.push("-X".into());}
        if p.auth==2 {args.extend(["-i".to_owned(),p.identity.clone()]);}
        for (name,value) in [("ConnectTimeout",TIMEOUT.load(Ordering::Relaxed)),("ServerAliveInterval",ALIVE.load(Ordering::Relaxed))] {
            let custom=if name=="ConnectTimeout" {p.timeout} else {p.alive};
            let value=if custom>0 {custom as i32} else {value as i32};
            if value>0 {args.extend(["-o".to_owned(),format!("{name}={value}")]);}
        }
        for opt in self.options() {args.push("-o".into());args.push(opt.into());}
        if !self.jump.is_empty() {args.push("-J".into());args.push(self.jump.clone());}
        args.push("--".into());
        let target = if transfer && self.target.contains(':') {
            match self.target.rsplit_once('@') {
                Some((u, h)) => format!("{u}@[{h}]"),
                None => format!("[{}]", self.target),
            }
        } else { self.target.clone() };
        args.push(target);
        args
    }
}

pub fn shell() -> String {
    env::var("SHELL").ok().filter(|s| s.starts_with('/') && std::path::Path::new(s).is_file())
        .unwrap_or_else(|| "/bin/bash".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn saved_password_respects_ssh_methods(){
        let mut r=Remote::parse("test","").unwrap();
        r.key="test-ref".into();
        assert!(r.options().contains(&"NumberOfPasswordPrompts=1"));
        assert!(!r.options().iter().any(|o|o.starts_with("KbdInteractive") || o.starts_with("PreferredAuth")));
    }
    #[test]
    fn inherit_config_port() {
        let r = Remote::parse(" dev-box ", "").unwrap();
        assert_eq!(r.command(false), ["/usr/bin/ssh", "--", "dev-box"]);
    }
    #[test]
    fn explicit_port() {
        let r = Remote::parse("me@host", "2222").unwrap();
        assert_eq!(r.command(false), ["/usr/bin/ssh", "-p", "2222", "--", "me@host"]);
        assert_eq!(r.command(true), ["/usr/bin/sftp", "-P", "2222", "--", "me@host"]);
    }
    #[test]
    fn private_key_options() {
        let mut r=Remote::parse("me@lab","").unwrap();
        r.profile.auth=2;
        r.profile.identity="/tmp/demo key".into();
        r.profile.exclusive=true;
        r.profile.compression=true;
        for transfer in [true,false] {
            let args=r.command(transfer);
            assert!(args.windows(2).any(|w|w==["-i","/tmp/demo key"]));
            assert!(args.iter().any(|a|a=="PreferredAuthentications=publickey"));
            assert!(args.iter().any(|a|a=="Compression=yes"));
        }
    }
    #[test]
    fn addresses() {
        let r = Remote::parse("me@::1", "").unwrap();
        assert_eq!(r.command(true)[2], "me@[::1]");
        assert_eq!(r.command(false)[2], "me@::1");
    }
    #[test]
    fn profile_options() {
        let mut r=Remote::parse("dev","").unwrap();
        r.key="reference".into();
        r.independent=true;
        let argv=r.command(false);
        assert!(argv.iter().any(|a|a=="ControlPath=none"));
        assert!(!argv.iter().any(|a|a.starts_with("StrictHostKeyChecking")));
        assert!(!r.command(true).iter().any(|a|a.starts_with("StrictHostKeyChecking")));
        assert!(!argv.iter().any(|a|a.contains("reference")));
    }
    #[test]
    fn monitoring_upgrade_and_opt_out() {
        for mut p in [Profile::default(),Profile::decode("{}").unwrap(),
                      Profile::decode(r#"{"monitor":false,"interval":0,"metrics":0}"#).unwrap()] {
            assert!(p.monitor_active(false));
            assert_eq!((p.monitor_interval(),p.monitor_metrics()),(2,63));
            assert!(!p.monitor_active(true));
            p.monitor_user="demo".into();
            assert!(p.monitor_active(true));
            p.monitor_disabled=true;
            let saved=Profile::decode(&p.encode()).unwrap();
            assert!(!saved.monitor_active(false) && !saved.monitor_active(true));
        }
        assert_eq!(Profile::decode(r#"{"interval":5}"#).unwrap().monitor_interval(),5);
        let p=Profile::decode(r#"{"monitor":true,"interval":12,"metrics":3}"#).unwrap();
        assert_eq!((p.monitor_interval(),p.monitor_metrics()),(12,3));
    }
    #[test]
    fn domain_accounts() {
        let mut r=Remote::parse(r"LAB\user@host","").unwrap();
        r.set_jump(r"AD\Alice@first:2200,LAB\Bob@last").unwrap();
        for t in [false,true] {
            let args=r.command(t);
            assert!(args.windows(2).any(|w|w==["-J","first:2200,last"]));
            assert_eq!(args.last().unwrap(),"host");
            assert!(!args.iter().any(|a|a.contains('\\')));
            let file=&args[args.iter().position(|a|a=="-F").unwrap()+1];
            let cfg=std::fs::read_to_string(file).unwrap();
            assert!(cfg.contains("Host first\n    User AD\\Alice\n"));
            assert!(cfg.contains("Host last\n    User LAB\\Bob\n"));
            assert!(cfg.contains("Host host\n    User LAB\\user\n"));
        }
        assert_eq!(r.jump,r"AD\Alice@first:2200,LAB\Bob@last");
        for bad in [r"\user@gw",r"AD\@gw",r"A\B\C@gw",r"AD\-x@gw",r"user@bad\host"] {
            assert!(r.set_jump(bad).is_err());
        }
    }
    #[test]
    fn jump_hosts() {
        let mut r=Remote::parse("me@db","").unwrap();
        r.set_jump("ops@gateway:2222").unwrap();
        assert!(r.command(false).windows(2).any(|w|w==["-J","ops@gateway:2222"]));
        r.set_jump("me@one:2022,two,user@three").unwrap();
        assert!(r.command(false).windows(2).any(|w|w==["-J","me@one:2022,two,user@three"]));
        for v in ["-v","host,,foo","one,one","one,-oProxyCommand=x","host,","u@-bad","host:0","a b","a;id","a:","none"] {
            assert!(r.set_jump(v).is_err());
        }
    }
    #[test]
    fn invalid_input() {
        for s in ["", "-v", "host cmd", "a@b@c@d", "a@-x", "host;id", "u:pass@host"] {
            assert!(Remote::parse(s, "").is_err());
        }
        for p in ["0", "65536", "abc", "-1"] {
            assert!(Remote::parse("host", p).is_err());
        }
    }
}

use std::sync::atomic::{AtomicI32,AtomicBool,Ordering};
static TIMEOUT:AtomicI32=AtomicI32::new(0);
static ALIVE:AtomicI32=AtomicI32::new(0);
static INDEPENDENT:AtomicBool=AtomicBool::new(false);
static FILE_TIMEOUT:AtomicI32=AtomicI32::new(15);
static FILE_ALIVE:AtomicI32=AtomicI32::new(15);

pub fn configure(timeout:i32,alive:i32,independent:bool,file_timeout:i32,file_alive:i32) {
    TIMEOUT.store(timeout,Ordering::Relaxed);
    ALIVE.store(alive,Ordering::Relaxed);
    INDEPENDENT.store(independent,Ordering::Relaxed);
    FILE_TIMEOUT.store(file_timeout,Ordering::Relaxed);
    FILE_ALIVE.store(file_alive,Ordering::Relaxed);
}
// The times of the connection win over the global SFTP times. SSHFS keeps folder
// listings for 20 seconds by default, and Refresh would show the old ones.
pub fn mount_options(p:&Profile)->String {
    let or=|own:u32,global:&AtomicI32|if own>0 {own as i32} else {global.load(Ordering::Relaxed)};
    format!("ConnectTimeout={},ServerAliveInterval={},ServerAliveCountMax=3,dcache_timeout=2,noexec,nosuid,nodev",
        or(p.timeout,&FILE_TIMEOUT),or(p.alive,&FILE_ALIVE))
}
#[test]
fn sftp_times() {
    let mut p=Profile::default();
    assert!(mount_options(&p).starts_with("ConnectTimeout=15,ServerAliveInterval=15,"));
    p.timeout=33;
    assert!(mount_options(&p).starts_with("ConnectTimeout=33,ServerAliveInterval=15,"));
    p.alive=44;
    assert!(mount_options(&p).starts_with("ConnectTimeout=33,ServerAliveInterval=44,"));
}

#[test]
fn copied_addresses() {
    let ok=|h,p|Remote::address(h,p).unwrap();
    let pair=|a:&str,b:&str|(a.to_owned(),b.to_owned());
    assert_eq!(ok("192.0.2.5:2222",""),pair("192.0.2.5","2222"));
    assert_eq!(ok(" root@host:22 ","22"),pair("root@host","22"));
    assert_eq!(ok("[fe80::1]:2200",""),pair("fe80::1","2200"));
    assert_eq!(ok("me@[::1]",""),pair("me@::1",""));
    assert_eq!(ok("::1","22"),pair("::1","22"));
    assert_eq!(ok("host","99"),pair("host","99"));
    for (h,p) in [("host:22","23"),("host:",""),("host:0",""),("host:ssh",""),("[::1]x","")] {assert!(Remote::address(h,p).is_err(),"{h}");}
    assert_eq!(Remote::parse("me@corp.example@host","").unwrap().target,"me@corp.example@host");
    assert!(Remote::hop("me@corp.example@gw:2200").is_ok());
    for bad in ["a@b@c@host","@host","me@@host","-x@corp@host"] {assert!(Remote::parse(bad,"").is_err(),"{bad}");}
}
