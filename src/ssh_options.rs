// Tunnels and free OpenSSH options of a connection.
use gtk::glib;
use std::process::{Command,Stdio};

#[derive(Clone,Debug,Default,PartialEq,serde::Serialize,serde::Deserialize)]
#[serde(default)]
pub struct Tunnel {
    // L: a port on this computer. R: a port on the server. D: a SOCKS proxy here.
    pub kind:String,
    // [address:]port and host:port. A proxy has no destination.
    pub listen:String,
    pub to:String,
}

// host:port, with an IPv6 address in brackets. The host can be missing.
fn endpoint(text:&str)->Option<(&str,u16)> {
    let (host,port)=text.rsplit_once(':').unwrap_or(("",text));
    let port=port.parse::<u16>().ok().filter(|p|*p>0 && port.bytes().all(|b|b.is_ascii_digit()))?;
    let name=|s:&str|!s.starts_with('-') && s.bytes().all(|c|c.is_ascii_alphanumeric() || b"._-*".contains(&c));
    let ok=match host.strip_prefix('[') {
        Some(rest)=>rest.strip_suffix(']').is_some_and(|ip|ip.parse::<std::net::Ipv6Addr>().is_ok()),
        None=>name(host),
    };
    ok.then_some((host,port))
}

impl Tunnel {
    pub fn argument(&self)->Result<[String;2],String> {
        if endpoint(&self.listen).is_none() || self.listen.starts_with(':') {
            return Err(format!("Tunnel “{}”: enter a port such as 8080, or address:port, to listen on.",self.listen));
        }
        match self.kind.as_str() {
            "D"=>Ok(["-D".into(),self.listen.clone()]),
            "L"|"R"=>{
                if endpoint(&self.to).is_none_or(|(host,_)|host.is_empty() || host=="*") {
                    return Err(format!("Tunnel {}: enter the destination as host:port, for example localhost:5432.",self.listen));
                }
                Ok([format!("-{}",self.kind),format!("{}:{}",self.listen,self.to)])
            }
            _=>Err("Choose the type of the tunnel.".into()),
        }
    }
    pub fn text(&self)->String {
        match self.kind.as_str() {
            "D"=>format!("SOCKS proxy on {}",self.listen),
            "R"=>format!("Server {} → {}",self.listen,self.to),
            _=>format!("{} → {}",self.listen,self.to),
        }
    }
}

// Options by where they apply.
#[derive(Debug,Default,PartialEq)]
pub struct Extra {
    // Key=Value for each login, also for SFTP and monitoring.
    pub common:Vec<String>,
    // Arguments for the terminal only.
    pub terminal:Vec<String>,
    // Arguments for one terminal only. A port can be used once.
    pub tunnels:Vec<String>,
}

fn setting(text:&str)->Result<(String,String),String> {
    let end=text.find(|c:char|!c.is_ascii_alphanumeric()).unwrap_or(text.len());
    let (key,rest)=text.split_at(end);
    let value=rest.trim_start();
    let value=value.strip_prefix('=').unwrap_or(value).trim();
    if key.is_empty() || value.is_empty() {return Err(format!("Write the option as -o Name=value, not “{text}”."));}
    Ok((key.into(),value.into()))
}

pub fn parse(text:&str)->Result<Extra,String> {
    let mut out=Extra::default();
    if text.trim().is_empty() {return Ok(out);}
    if text.len()>4096 || text.chars().any(char::is_control) {return Err("The SSH options are too long or contain control characters.".into());}
    let words=glib::shell_parse_argv(text).map_err(|_|"Check the quotes in the SSH options.".to_owned())?;
    let mut words=words.into_iter().map(|w|w.to_string_lossy().into_owned());
    while let Some(word)=words.next() {
        let flags=word.strip_prefix('-').filter(|s|!s.is_empty() && !s.starts_with('-'))
            .ok_or_else(||format!("“{word}” is not an SSH option. Options start with a dash, such as -o or -v."))?;
        for (i,c) in flags.char_indices() {
            match c {
                '4'=>out.common.push("AddressFamily=inet".into()),
                '6'=>out.common.push("AddressFamily=inet6".into()),
                'C'=>out.common.push("Compression=yes".into()),
                'A'|'a'|'X'|'x'|'Y'|'K'|'k'|'T'|'t'|'v'|'q'=>out.terminal.push(format!("-{c}")),
                'g'|'N'=>out.tunnels.push(format!("-{c}")),
                'o'|'c'|'m'|'b'|'B'|'e'|'L'|'R'|'D'=>{
                    let rest=&flags[i+1..];
                    let value=if rest.is_empty() {words.next().unwrap_or_default()} else {rest.to_owned()};
                    if value.is_empty() || value.starts_with('-') {return Err(format!("-{c} needs a value."));}
                    match c {
                        'o'=>place(&mut out,&value)?,
                        'c'=>out.common.push(format!("Ciphers={value}")),
                        'm'=>out.common.push(format!("MACs={value}")),
                        'b'=>out.common.push(format!("BindAddress={value}")),
                        'B'=>out.common.push(format!("BindInterface={value}")),
                        'e'=>out.terminal.extend(["-e".into(),value]),
                        _=>out.tunnels.extend([format!("-{c}"),value]),
                    }
                    break;
                }
                'p'=>return Err("Enter the port next to the host, not as -p.".into()),
                'l'=>return Err("Enter the user under Connection Details, not as -l.".into()),
                'i'=>return Err("Choose the private key under Connection Details, not as -i.".into()),
                'J'=>return Err("Enter jump hosts under Network Settings, not as -J.".into()),
                _=>return Err(format!("TermForge does not support -{c} here.")),
            }
        }
    }
    Ok(out)
}

fn place(out:&mut Extra,text:&str)->Result<(),String> {
    let (key,value)=setting(text)?;
    match key.to_ascii_lowercase().as_str() {
        "port"=>return Err("Enter the port next to the host, not as an option.".into()),
        "user"|"hostname"=>return Err(format!("Enter {key} under Connection Details, not as an option.")),
        "proxyjump"=>return Err("Enter jump hosts under Network Settings, not as ProxyJump.".into()),
        "remotecommand"=>return Err("Use “On login” for a remote command.".into()),
        "controlmaster"|"controlpath"|"controlpersist"|"fingerprinthash"|"numberofpasswordprompts"|
        "forkafterauthentication"|"stdinnull"|"batchmode"=>return Err(format!("TermForge sets {key} itself.")),
        // A shared or restored profile must not start programs on this computer.
        "proxycommand"|"proxyusefdpass"|"localcommand"|"permitlocalcommand"|"knownhostscommand"|"xauthlocation"|
        "pkcs11provider"|"smartcarddevice"|"securitykeyprovider"=>
            return Err(format!("{key} starts a program on this computer. Set it in ~/.ssh/config instead.")),
        "host"|"match"|"include"=>return Err(format!("{key} works only in ~/.ssh/config.")),
        "localforward"|"remoteforward"|"dynamicforward"|"gatewayports"|"exitonforwardfailure"|"clearallforwardings"|
        "tunnel"|"tunneldevice"|"permitremoteopen"|"streamlocalbindmask"|"streamlocalbindunlink"|"sessiontype"=>
            out.tunnels.extend(["-o".into(),format!("{key}={value}")]),
        "forwardagent"|"forwardx11"|"forwardx11timeout"|"forwardx11trusted"|"requesttty"|"sendenv"|"setenv"|
        "escapechar"|"enableescapecommandline"|"visualhostkey"=>out.terminal.extend(["-o".into(),format!("{key}={value}")]),
        _=>out.common.push(format!("{key}={value}")),
    }
    Ok(())
}

// The same options without tunnels, for a second terminal to the same host.
// With `terminal` off, also without options that only make sense in a terminal.
pub fn without_tunnels(text:&str,terminal:bool)->String {
    let Ok(extra)=parse(text) else {return text.to_owned()};
    let mut words:Vec<String>=extra.common.into_iter().flat_map(|o|["-o".to_owned(),o]).collect();
    if terminal {words.extend(extra.terminal);}
    words.iter().map(|w|glib::shell_quote(w).to_string_lossy().into_owned()).collect::<Vec<_>>().join(" ")
}

// A shared connection could keep the ports open after its tab is closed.
pub fn has_tunnels(p:&crate::session::Profile)->bool {
    !p.tunnels.is_empty() || p.tunnel_only || parse(&p.ssh_extra).is_ok_and(|e|!e.tunnels.is_empty())
}

// OpenSSH itself knows which names and values exist.
pub fn check(profile:&crate::session::Profile)->Result<(),String> {
    let args=arguments(profile)?;
    if args.is_empty() {return Ok(());}
    let Ok(out)=Command::new("/usr/bin/ssh").args(["-F","/dev/null","-G"]).args(args).args(["--","host"])
        .stdin(Stdio::null()).output() else {return Ok(())};
    if out.status.success() {return Ok(());}
    let text=String::from_utf8_lossy(&out.stderr);
    let line=text.lines().find(|l|!l.trim().is_empty()).unwrap_or("invalid option").trim();
    let line=line.strip_prefix("command-line: line 0: ").or_else(||line.strip_prefix("command-line line 0: ")).unwrap_or(line);
    Err(format!("OpenSSH refuses these options: {}",line.chars().take(200).collect::<String>()))
}

pub fn arguments(p:&crate::session::Profile)->Result<Vec<String>,String> {
    let extra=parse(&p.ssh_extra)?;
    let mut args:Vec<String>=extra.common.into_iter().flat_map(|o|["-o".to_owned(),o]).collect();
    args.extend(extra.terminal);
    args.extend(extra.tunnels);
    for t in &p.tunnels {args.extend(t.argument()?);}
    if p.tunnel_only {args.push("-N".into());}
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Profile;
    fn t(kind:&str,listen:&str,to:&str)->Tunnel {Tunnel{kind:kind.into(),listen:listen.into(),to:to.into()}}
    #[test]
    fn tunnels() {
        assert_eq!(t("L","8080","db.lan:5432").argument().unwrap(),["-L","8080:db.lan:5432"]);
        assert_eq!(t("R","0.0.0.0:2222","localhost:22").argument().unwrap(),["-R","0.0.0.0:2222:localhost:22"]);
        assert_eq!(t("D","1080","").argument().unwrap(),["-D","1080"]);
        assert_eq!(t("L","[::1]:81","[fe80::1]:80").argument().unwrap(),["-L","[::1]:81:[fe80::1]:80"]);
        for bad in [t("L","","a:1"),t("L","0","a:1"),t("L","70000","a:1"),t("L","80","a"),t("L","80",":1"),t("L","80","a b:1"),
                    t("L",":80","a:1"),t("L","-x:1","a:1"),t("X","80","a:1"),t("L","+80","a:1"),t("L","80","::1:80")] {
            assert!(bad.argument().is_err(),"{bad:?}");
        }
    }
    #[test]
    fn free_options() {
        let e=parse("-4vC -o KexAlgorithms=+diffie-hellman-group14-sha1 -oHostKeyAlgorithms=+ssh-rsa -c aes128-cbc -L 81:x:80 -o 'IPQoS lowdelay throughput' -o \"SetEnv=A=b c\" -N").unwrap();
        assert_eq!(e.common,["AddressFamily=inet","Compression=yes","KexAlgorithms=+diffie-hellman-group14-sha1","HostKeyAlgorithms=+ssh-rsa","Ciphers=aes128-cbc","IPQoS=lowdelay throughput"]);
        assert_eq!(e.terminal,["-v","-o","SetEnv=A=b c"]);
        assert_eq!(e.tunnels,["-L","81:x:80","-N"]);
        for bad in ["host","-o","-o Port=22","-p 22","--","-","-J x","-F x","-f","-S x","-W a:1","-o ProxyCommand=x","-o PROXYCOMMAND=x","-oproxycommand x",
                    "-o LocalCommand=x","-o 'Include x'","-o =x","-o X=","-o 'x","-o \"Tag=a\nProxyCommand=x\"","-o ControlPath=x","-o -v","-vJ x"] {
            assert!(parse(bad).is_err(),"{bad}");
        }
        assert_eq!(parse("  ").unwrap(),Extra::default());
    }
    #[test]
    fn second_terminal_has_no_tunnels() {
        let s="-o 'IPQoS lowdelay throughput' -L 81:x:80 -N -X";
        assert_eq!(parse(&without_tunnels(s,true)).unwrap(),Extra{common:vec!["IPQoS=lowdelay throughput".into()],terminal:vec!["-X".into()],tunnels:vec![]});
        assert!(parse(&without_tunnels(s,false)).unwrap().terminal.is_empty());
    }
    #[test]
    fn openssh_checks_names_and_values() {
        let p=|s:&str|Profile{ssh_extra:s.into(),tunnels:vec![t("L","81","x:80")],tunnel_only:true,..Default::default()};
        check(&p("-o KexAlgorithms=+diffie-hellman-group14-sha1 -4")).unwrap();
        assert!(check(&p("-o NoSuchOption=1")).unwrap_err().contains("nosuchoption"));
        assert!(check(&p("-o ConnectTimeout=soon")).is_err());
        let shared=|p:Profile|{let mut r=crate::session::Remote::parse("lab","").unwrap();r.profile=p;!r.options().contains(&"ControlPath=none")};
        assert!(shared(Profile::default()) && shared(Profile{ssh_extra:"-v".into(),..Default::default()}));
        assert!(!shared(p("")) && !shared(Profile{ssh_extra:"-D 1080".into(),..Default::default()}));
        assert_eq!(arguments(&p("")).unwrap(),["-L","81:x:80","-N"]);
    }
}
