// Connection summary for tooltips. Passwords, keys and command lines stay out.
use crate::session::Remote;
use gtk::glib::markup_escape_text as escape;

fn clip(s:&str)->String {
    if s.chars().count()<=200 {return s.to_owned();}
    let mut out:String=s.chars().take(199).collect();
    out.push('…');
    out
}

fn port(value:Option<u16>,default:&str)->String {
    value.map_or_else(||default.to_owned(),|p|p.to_string())
}

fn fields(r:&Remote)->Vec<(&'static str,String)> {
    let mut out=Vec::new();
    let mut add=|label,value:&str|out.push((label,clip(value)));
    if let Some(url)=r.web_url() {
        add("Type","Website");
        add("Address",url);
    } else if r.target.starts_with("smb://") {
        add("Type","SMB share");
        add("Address",&r.target);
    } else if let Some(host)=r.target.strip_prefix("vnc:") {
        add("Type","VNC");
        add("Host",host);
        add("Port",&port(r.port,"5900"));
    } else if r.target=="local-shell:" {
        add("Type","Local shell");
    } else if r.target.starts_with("cmd:") {
        add("Type","Generic command");
    } else if r.custom() {
        add("Type","Disabled shortcut (F2 to replace)");
    } else {
        let (user,host,kind,default)=match &r.rdp {
            Some(login)=>(login.as_str(),r.target.as_str(),"RDP","3389"),
            None=>match r.target.rsplit_once('@') {
                Some((user,host))=>(user,host,"SSH","From SSH settings"),
                None=>("",r.target.as_str(),"SSH","From SSH settings"),
            }
        };
        add("Type",kind);
        add("Host",host);
        add("User",if !user.is_empty() {user} else if r.rdp.is_some() {"Asked when connecting"} else {"From SSH settings"});
        add("Port",&port(r.port,default));
        let hops:Vec<_>=r.jump.split(',').filter(|h|!h.is_empty()).collect();
        match hops.as_slice() {
            []=>(),
            [hop]=>add("SSH jump host",hop),
            _=>add("SSH jump hosts",&hops.join(" → ")),
        }
        if r.rdp.is_none() {
            let tunnels:Vec<_>=r.profile.tunnels.iter().map(|t|t.text()).collect();
            if !tunnels.is_empty() {add(if tunnels.len()==1 {"Tunnel"} else {"Tunnels"},&tunnels.join(", "));}
        }
    }
    out
}

fn render(name:&str,fields:&[(&str,String)])->String {
    let mut out=format!("<big><b>{}</b></big>\n",escape(&clip(name)));
    for (label,value) in fields {
        out.push_str(&format!("\n<u>{label}</u>:  {}",escape(value)));
    }
    out
}

pub fn connection(name:&str,r:&Remote)->String {render(name,&fields(r))}

pub fn folder(name:&str,path:&str)->String {
    let mut fields=vec![("Type","Folder".to_owned())];
    if path!=name {fields.push(("Path",clip(path)));}
    render(name,&fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ssh_details_match_the_profile() {
        let mut r=Remote::parse("oss@192.0.2.8","22").unwrap();
        r.set_jump("demo@gateway.invalid").unwrap();
        r.key="secret-reference".into();
        let tip=connection("deploy",&r);
        assert_eq!(tip,"<big><b>deploy</b></big>\n\n<u>Type</u>:  SSH\n<u>Host</u>:  192.0.2.8\n<u>User</u>:  oss\n\
            <u>Port</u>:  22\n<u>SSH jump host</u>:  demo@gateway.invalid");
        r.set_jump("one,ops@two:2222").unwrap();
        assert!(connection("deploy",&r).ends_with("<u>SSH jump hosts</u>:  one → ops@two:2222"));
        r.profile.tunnels.push(crate::ssh_options::Tunnel{kind:"L".into(),listen:"8080".into(),to:"db:80".into()});
        assert!(connection("deploy",&r).ends_with("<u>Tunnel</u>:  8080 → db:80"));
        let alias=Remote::parse("lab","").unwrap();
        assert_eq!(fields(&alias)[2..],[("User","From SSH settings".to_owned()),("Port","From SSH settings".to_owned())]);
    }
    #[test]
    fn other_types_and_private_values() {
        let mut r=Remote::parse("desk","").unwrap();
        r.rdp=Some("CORP\\demo".into());
        assert_eq!(fields(&r)[..4],[("Type","RDP".to_owned()),("Host","desk".to_owned()),
            ("User","CORP\\demo".to_owned()),("Port","3389".to_owned())]);
        let mut cmd=Remote::local_profile();
        cmd.target="cmd:tool --token hidden".into();
        assert!(!connection("job",&cmd).contains("hidden"));
        let tip=connection("<b>&",&Remote::local_profile());
        assert!(tip.starts_with("<big><b>&lt;b&gt;&amp;</b></big>"));
        assert!(gtk::pango::parse_markup(&tip,'\0').is_ok());
        assert!(gtk::pango::parse_markup(&folder("A & B","Top / A & B"),'\0').is_ok());
        assert!(connection(&"é".repeat(5000),&cmd).chars().count()<400);
    }
}
