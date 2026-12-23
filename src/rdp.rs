use crate::session::Remote;
use std::path::Path;

pub fn parse(host:&str,port:&str,user:&str)->Result<Remote,&'static str>{
    if host.contains('@') {return Err("Use the separate Windows login field.");}
    let mut r=Remote::parse(host,port).map_err(|e|if e.starts_with("Enter a host") {"Enter a host name or IP address. Use the port field for the port."} else {e})?;
    let login=user.trim();
    if login.len()>255 || login.chars().any(|c|c.is_control() || "/,;:".contains(c)) {
        return Err("Check the Windows username or domain.");
    }
    r.rdp=Some(login.into());
    Ok(r)
}

fn args(r:&Remote,client:&str)->Result<Vec<String>,&'static str> {
    if r.profile.rdp_options.review {return Err("Review the imported RDP options in F2 and save before connecting.");}
    let host=if r.target.contains(':') {format!("[{}]",r.target)} else {r.target.clone()};
    let mut cmd=vec![client.to_owned(),format!("/v:{host}:{}",r.port.unwrap_or(3389))];
    if let Some(user)=r.rdp.as_deref().filter(|s|!s.is_empty()) {
        if let Some((domain,login))=user.split_once('\\') {
            cmd.push(format!("/d:{domain}"));
            cmd.push(format!("/u:{login}"));
        } else {cmd.push(format!("/u:{user}"));}
    }
    let p=&r.profile;
    if !p.title.is_empty() {cmd.push(format!("/t:{}",p.title));}
    match p.display {
        1=>cmd.push("+dynamic-resolution".into()),
        2=>cmd.push("/f".into()),
        3=>cmd.push("/size:1280x720".into()),
        4=>cmd.push("/size:1920x1080".into()),
        5=>cmd.push("/multimon".into()),
        _=>()
    }
    cmd.extend(p.rdp_options.flags(p.display)?);
    if p.clipboard {cmd.push("+clipboard".into());}
    else if p.display==8 || p.rdp_options.explicit_clipboard {cmd.push("-clipboard".into());}
    if p.sound {cmd.push("/sound".into());}
    if p.admin {cmd.push("/admin".into());}
    if !r.key.is_empty() && !p.rdp_options.no_auth {
        let mut protected=vec!["/usr/bin/python3".to_owned(),"-I".into(),"-c".into(),
            include_str!("tunnel.py").into(),"--keyring".into(),r.key.clone(),
            r.rdp.clone().unwrap_or_default(),r.jump.clone(),r.target.clone(),
            r.port.unwrap_or(3389).to_string(),client.to_owned()];
        protected.extend(cmd.into_iter().skip(2));
        return Ok(protected);
    }
    if r.jump.is_empty() {return Ok(cmd);}
    let mut tunnel=vec!["/usr/bin/python3".to_owned(),"-I".into(),"-c".into(),
        include_str!("tunnel.py").into(),r.jump.clone(),r.target.clone(),
        r.port.unwrap_or(3389).to_string(),client.to_owned()];
    tunnel.extend(cmd.into_iter().skip(2));
    Ok(tunnel)
}

pub const CLIENTS:[&str;4]=["Automatic","SDL","Wayland","X11"];
// The installed program for a choice in the editor.
pub fn client(kind:u32)->Option<&'static str> {
    let requested=std::env::var("TERMFORGE_RDP_CLIENT").unwrap_or_default();
    ["/usr/bin/sdl-freerdp","/usr/bin/wlfreerdp","/usr/bin/xfreerdp","/usr/bin/xfreerdp3","/usr/bin/wlfreerdp3","/usr/bin/sdl-freerdp3"].into_iter()
        .find(|c|wanted(c,kind,&requested) && Path::new(c).is_file())
}
fn wanted(path:&str,kind:u32,requested:&str)->bool {
    match kind {
        1=>path.contains("/sdl-freerdp"),2=>path.contains("/wlfreerdp"),3=>path.contains("/xfreerdp"),
        _=>requested.is_empty() || path.ends_with(&format!("/{requested}")),
    }
}
fn missing(kind:u32,requested:&str,installed:&[&str])->String {
    if installed.is_empty() {return "No FreeRDP client is installed. Install FreeRDP (package freerdp or freerdp3-x11), or choose Embed in tab as Window size.".into();}
    let have=installed.join(", ");
    match CLIENTS.get(kind as usize).filter(|_|kind>0) {
        Some(name)=>format!("The {name} client of FreeRDP is not installed. Installed: {have}. Change it under Protocol Options."),
        None=>format!("TERMFORGE_RDP_CLIENT asks for {requested}, which is not installed. Installed: {have}."),
    }
}

pub fn launch(tabs:&gtk::Notebook,note:&gtk::Label,name:&str,r:&Remote,id:i64) {
    let mut checked=match parse(&r.target,&r.port.map(|p|p.to_string()).unwrap_or_default(),
                                  r.rdp.as_deref().unwrap_or_default()) {
        Ok(v)=>v,Err(e)=>{note.set_text(e);return;}
    };
    if let Err(e)=checked.set_jump(&r.jump) {note.set_text(e);return;}
    checked.profile=r.profile.clone();
    if checked.profile.auth==0 {checked.key=r.key.clone();}
    let native=std::env::current_exe().ok();
    let client=if r.profile.display==8 {
        native.as_deref().and_then(Path::to_str)
    } else {self::client(r.profile.client)};
    let Some(client)=client else {
        let installed:Vec<_>=(1..4).filter(|&k|self::client(k).is_some()).map(|k|CLIENTS[k as usize]).collect();
        note.set_text(&missing(r.profile.client,&std::env::var("TERMFORGE_RDP_CLIENT").unwrap_or_default(),&installed));
        return;
    };
    let (route,config)=match crate::domain::prepare(&checked) {
        Ok(v)=>v,Err(e)=>{note.set_text(&e);return;}
    };
    let mut argv=match args(&route,client) {Ok(v)=>v,Err(e)=>{note.set_text(e);return;}};
    if let Some(path)=config {argv.splice(4..4,["--config".to_owned(),path]);}
    // An earlier error does not apply any more.
    note.set_text(&format!("Opened RDP · {name}"));
    crate::terminal::open_retry(tabs,r.profile.caption(&format!("RDP · {name}")),argv,r.profile.retry,crate::zoom::Key::new(id,Some(r)),"computer-symbolic",Some(checked));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn embedded_desktop() {
        let mut r=parse("desk","3389","alice").unwrap();
        r.profile.display=8;
        r.profile.clipboard=true;
        r.profile.rdp_options.dynamic=true;
        let cmd=args(&r,"termforge").unwrap();
        assert!(cmd.iter().any(|a|a=="/size:1280x720"));
        assert!(cmd.iter().any(|a|a=="+clipboard"));
        assert!(cmd.iter().any(|a|a=="+dynamic-resolution"));
        r.profile.clipboard=false;
        assert!(args(&r,"termforge").unwrap().iter().any(|a|a=="-clipboard"));
        r.profile.rdp_options.width=9999;
        assert!(args(&r,"termforge").is_err());
    }
    #[test]
    fn desktop_settings() {
        let mut r=parse("lab","","demo").unwrap();
        r.profile.display=2;
        r.profile.clipboard=true;
        assert_eq!(args(&r,"client").unwrap(),["client","/v:lab:3389","/u:demo","/f","+clipboard"]);
        r.key="reference".into();
        let launch=args(&r,"client").unwrap();
        assert!(launch.iter().any(|s|s=="--keyring"));
        assert!(!launch.iter().any(|s|s.starts_with("/p:")));
    }
    #[test]
    fn options_through_saved_and_tunneled_routes() {
        let mut r=parse("lab","3389","CORP\\demo").unwrap();
        r.set_jump("me@gateway").unwrap();
        r.profile.display=7;
        r.profile.rdp_options.percent=99;
        r.profile.rdp_options.extra="/sec:tls".into();
        r.profile.rdp_options.drives.push(("Work".into(),"/home/demo/My Files".into()));
        let saved=crate::session::Profile::decode(&r.profile.encode()).unwrap();
        assert_eq!(saved,r.profile);
        for key in ["", "key-ref"] {
            r.key=key.into();
            let argv=args(&r,"client").unwrap();
            for flag in ["/u:demo","/d:CORP","/size:99%","/sec:tls","/drive:Work,/home/demo/My Files"] {
                assert!(argv.iter().any(|arg|arg==flag));
            }
        }
        r.profile.rdp_options.review=true;
        assert!(args(&r,"client").is_err());
    }
    #[test]
    fn desktop_arguments() {
        let r=parse("lab","","ORG\\user").unwrap();
        assert_eq!(args(&r,"client").unwrap(),["client","/v:lab:3389","/d:ORG","/u:user"]);
        let r=parse("::1","3391","user@lab.invalid").unwrap();
        assert_eq!(args(&r,"client").unwrap(),["client","/v:[::1]:3391","/u:user@lab.invalid"]);
        let mut via=parse("desk","3390","user").unwrap();
        via.set_jump("me@gw:2200").unwrap();
        assert_eq!(&args(&via,"client").unwrap()[4..], &["me@gw:2200","desk","3390","client","/u:user"]);
        assert!(parse("user@host","","").is_err());
    }
}

#[test]
fn clients() {
    assert!(wanted("/usr/bin/sdl-freerdp3",1,"") && !wanted("/usr/bin/xfreerdp",1,""));
    assert!(wanted("/usr/bin/xfreerdp",0,"") && wanted("/usr/bin/xfreerdp",0,"xfreerdp") && !wanted("/usr/bin/sdl-freerdp",0,"xfreerdp"));
    assert!(missing(1,"",&["X11"]).starts_with("The SDL client of FreeRDP is not installed. Installed: X11."));
    assert!(missing(0,"wlfreerdp",&["SDL","X11"]).ends_with("Installed: SDL, X11."));
    assert!(missing(3,"",&[]).starts_with("No FreeRDP client"));
}
