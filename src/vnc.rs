use crate::{session::Remote,Ui};
const VIEWER:&str="/usr/bin/remote-viewer";

pub fn profile(host:&str,port:&str)->Result<Remote,&'static str>{
    if host.contains('@') {return Err("Use a hostname without a login for VNC.");}
    let raw=host.trim();
    let (host,suffix)=if let Some(rest)=raw.strip_prefix('[') {
        let (ip,tail)=rest.split_once(']').ok_or("Check the bracketed VNC address.")?;
        ip.parse::<std::net::Ipv6Addr>().map_err(|_|"Check the IPv6 address.")?;
        (ip,if tail.is_empty(){None}else{Some(tail.strip_prefix(':').ok_or("Check VNC display.")?)})
    } else if raw.matches(':').count()==1 {
        let (name,display)=raw.split_once(':').ok_or("Check VNC display.")?;
        (name,Some(display))
    } else {(raw,None)};
    let mut r=Remote::parse(host,port)?;
    if let Some(value)=suffix {
        if value.len()>5 || !value.bytes().all(|c|c.is_ascii_digit()) {return Err("Check VNC display or port.");}
        let n=value.parse::<u16>().map_err(|_|"Check VNC display or port.")?;
        let resolved=if n<100 {5900+n} else {n};
        if r.port.is_some_and(|p|p!=5900 && p!=resolved) {
            return Err("Conflicting VNC ports. Enter the host and port separately.");
        }
        r.port=Some(resolved);
    }
    r.port=Some(r.port.unwrap_or(5900));
    r.target=format!("vnc:{}",r.target);
    Ok(r)
}

fn uri(r:&Remote)->Result<String,&'static str>{
    let host=r.target.strip_prefix("vnc:").ok_or("Invalid VNC profile")?;
    if !r.jump.is_empty() || r.rdp.is_some() {return Err("Only direct VNC connections are supported.");}
    let checked=profile(host,&r.port.unwrap_or(5900).to_string())?;
    let host=if host.contains(':') {format!("[{host}]")} else {host.to_owned()};
    Ok(format!("vnc://{host}:{}",checked.port.unwrap_or(5900)))
}

pub fn open(ui:&Ui,name:&str,r:&Remote,id:i64){
    let url=match uri(r){Ok(v)=>v,Err(e)=>{ui.note.set_text(e);return;}};
    if !std::path::Path::new(VIEWER).is_file() {
        ui.note.set_text("VNC needs Remote Viewer. Install virt-viewer and reconnect.");
        return;
    }
    crate::terminal::open_retry(&ui.tabs,&format!("VNC · {name}"),vec![VIEWER.into(),url],false,
        crate::zoom::Key::new(id,Some(r)),"computer-symbolic",None);
}

#[test]
fn direct_viewer(){
    assert_eq!(uri(&profile("lab","").unwrap()).unwrap(),"vnc://lab:5900");
    assert_eq!(uri(&profile("::1","5902").unwrap()).unwrap(),"vnc://[::1]:5902");
    assert_eq!(uri(&profile("lab:1","5900").unwrap()).unwrap(),"vnc://lab:5901");
    assert_eq!(uri(&profile("[::1]:1","").unwrap()).unwrap(),"vnc://[::1]:5901");
    assert!(profile("lab:1","5902").is_err());
    for h in ["user@host","-flag","bad host","x/path"] {assert!(profile(h,"").is_err());}
}
