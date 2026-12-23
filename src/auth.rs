// Login helpers use pipes. Only the authenticated Show dialog requests a value for display.
use std::{env,io::{Write,IsTerminal},os::unix::process::CommandExt,
    process::{Command,Stdio},path::Path};
use crate::session::Remote;
pub(crate) const TOOL:&str="/usr/bin/secret-tool";
const TOKEN:&str="TERMFORGE_KEY_ID";

fn endpoint(config:&str)->Result<(String,String),String> {
    let field=|k:&str| config.lines().find_map(|s|s.strip_prefix(k)).map(str::to_owned)
        .ok_or_else(||"OpenSSH did not resolve this destination".to_string());
    let login=format!("{}@{}",field("user ")?,field("hostname ")?);
    let port=field("port ")?;
    if login.chars().any(char::is_whitespace) || port.parse::<u16>().is_err() {
        return Err("Invalid SSH destination".into());
    }
    Ok((login,port))
}

fn resolve(remote:&Remote)->Result<(String,String),String> {
    endpoint(&effective_config(remote)?)
}
fn effective_config(remote:&Remote)->Result<String,String> {
    let (remote,config)=crate::domain::prepare(remote)?;
    let mut cmd=Command::new("/usr/bin/ssh");
    if let Some(path)=config {cmd.args(["-F",&path]);}
    cmd.arg("-G");
    if let Some(p)=remote.port {cmd.arg("-p").arg(p.to_string());}
    let out=cmd.arg("--").arg(&remote.target).stdin(Stdio::null()).output()
        .map_err(|e|e.to_string())?;
    if !out.status.success() {return Err("Cannot resolve SSH profile. Check the SSH configuration.".into());}
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub(crate) fn attrs<'a>(id:&'a str,login:&'a str,port:&'a str)->[&'a str;8] {
    ["application","termforge","profile",id,"login",login,"port",port]
}

pub fn store(remote:&Remote, secret:&[u8])->Result<(),String> {
    let (login,port)=if let Some(user)=&remote.rdp {
        (format!("rdp:{user}@{}",remote.target),remote.port.unwrap_or(3389).to_string())
    } else {resolve(remote)?};
    let mut child=Command::new(TOOL).arg("store").arg(format!("--label=TermForge · {login}:{port}"))
        .args(attrs(&remote.key,&login,&port)).stdin(Stdio::piped()).stdout(Stdio::null())
        .spawn().map_err(|_|"Install libsecret and enable the desktop Secret Service.")?;
    let wrote=child.stdin.take().ok_or("Keyring input unavailable")?.write_all(secret);
    let status=child.wait().map_err(|e|e.to_string())?;
    if !status.success() || wrote.is_err() {return Err("Password not saved. Check that the desktop keyring is unlocked.".into());}
    Ok(())
}

pub fn clear(id:&str)->Result<(),String> {
    if id.is_empty() {return Ok(());}
    let result=Command::new(TOOL).args(["clear","application","termforge","profile",id])
        .stdin(Stdio::null()).stdout(Stdio::null()).status();
    if matches!(result,Ok(s) if s.success()) {Ok(())}
    else {Err("Could not confirm removal of the old TermForge entry. Check your desktop keyring.".into())}
}

type Route=Vec<(String,Option<u16>,String)>;
pub fn environment(remote:&Remote)->Vec<String> {
    let mut route=Route::new();
    for host in remote.jump.split(',').filter(|s|!s.is_empty()) {
        let Ok(hop)=Remote::hop(host) else {return Vec::new()};
        route.push((hop.target,hop.port,remote.profile.hop_keys.get(host).cloned().unwrap_or_default()));
    }
    if remote.rdp.is_none() {
        route.push((remote.target.clone(),remote.port,remote.key.clone()));
    }
    if route.iter().all(|(_,_,key)|key.is_empty()) {return Vec::new();}
    let exe=env::current_exe().unwrap_or_else(|_|"/usr/bin/false".into());
    vec![format!("SSH_ASKPASS={}",exe.display()),"SSH_ASKPASS_REQUIRE=force".into(),
         format!("{TOKEN}={}",serde_json::to_string(&route).unwrap())]
}

// A standard password prompt omits the port. Never guess if two aliases
// resolve to the same user and host, even if only one password was saved.
fn lookup(prompt:&str,route:Route)->Option<(String,String,String)> {
    let mut found=None;
    let direct=route.len()==1;
    for (target,port,key) in route {
        let mut r=Remote::parse(&target,"").ok()?;
        r.port=port;
        let config=effective_config(&r).ok()?;
        let (login,port)=endpoint(&config).ok()?;
        let plain=direct && !config.lines().any(|line|line.starts_with("proxyjump ") || line.starts_with("proxycommand "));
        if matches_password(prompt,&config,&login,plain) {
            if found.is_some() || key.is_empty() {return None;}
            found=Some((key,login,port));
        }
    }
    found
}

// HostKeyAlias changes the prompt spelling, never the wallet identity.
fn matches_password(prompt:&str,config:&str,login:&str,direct:bool)->bool {
    let p=prompt.trim_end();
    let user=config.lines().find_map(|s|s.strip_prefix("user ")).unwrap_or("");
    let alias=config.lines().find_map(|s|s.strip_prefix("hostkeyalias "))
        .filter(|a|!a.is_empty() && *a!="none" && !a.chars().any(char::is_whitespace));
    let matches=|id:&str|password_prompt(p,id) ||
        p.strip_prefix(&format!("({id}) ")).is_some_and(|s|s.eq_ignore_ascii_case("password:"));
    matches(login) || alias.is_some_and(|a|matches(&format!("{user}@{a}"))) ||
        (direct && p.eq_ignore_ascii_case("password:"))
}

#[test]
fn alias_and_interactive_prompts(){
    let cfg="user demo\nhostname lab.test\nport 2222\nhostkeyalias front\n";
    let (login,_)=endpoint(cfg).unwrap();
    assert_eq!(login,"demo@lab.test");
    for p in ["demo@front's password: ","(demo@front) Password:","(demo@lab.test) Password: "]{
        assert!(matches_password(p,cfg,&login,false));
    }
    assert!(matches_password("Password:",cfg,&login,true));
    assert!(!matches_password("Password:",cfg,&login,false));
    for p in ["(demo@front) OTP:","Verification code:","admin@front's password:","New password:"]{
        assert!(!matches_password(p,cfg,&login,true));
    }
}

fn password_prompt(prompt:&str,login:&str)->bool {
    prompt.trim_end()==format!("{login}'s password:")
}

pub fn askpass_entry() {
    let Ok(id)=env::var(TOKEN) else {return};
    let prompt=env::args().nth(1).unwrap_or_default();
    if id.is_empty() || prompt.is_empty() || std::io::stdout().is_terminal() {std::process::exit(1);}
    // A trust question must never reach the password lookup or fallback.
    if prompt.starts_with("The authenticity of host ") || prompt.contains("REMOTE HOST IDENTIFICATION HAS CHANGED")
        || prompt.contains("Are you sure you want to continue connecting") {
        if env::var_os("TERMFORGE_MONITOR").is_none() {
            if let Some(fp)=crate::trust::answer(&prompt) {
                let sent=writeln!(std::io::stdout(),"{fp}").is_ok();
                std::process::exit(if sent {0} else {1});
            }
        }
        std::process::exit(1);
    }
    if env::var_os("SSH_ASKPASS_PROMPT").is_none() {
        if let Some((key,login,port))=serde_json::from_str::<Route>(&id).ok().and_then(|r|lookup(&prompt,r)) {
            if let Ok(mut out)=Command::new(TOOL).arg("lookup").args(attrs(&key,&login,&port))
                .stdin(Stdio::null()).output() {
                if out.status.success() && !out.stdout.is_empty() {
                    let sent=std::io::stdout().write_all(&out.stdout).is_ok();
                    out.stdout.fill(0);
                    std::process::exit(if sent {0} else {1});
                }
            }
        }
    }
    if env::var_os("TERMFORGE_MONITOR").is_some() {std::process::exit(1);}
    // Never use the saved password for passphrases, host confirmations or other hosts.
    if Path::new("/usr/bin/ksshaskpass").is_file() {
        let _=Command::new("/usr/bin/ksshaskpass").env_remove(TOKEN).arg(prompt).exec();
    }
    std::process::exit(1);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_password_prompt_only() {
        let (login,port)=endpoint("host alias\nuser demo\nhostname lab.test\nport 2222\n").unwrap();
        assert_eq!(port,"2222");
        assert!(password_prompt("demo@lab.test's password: ",&login));
        for other in ["root@lab.test's password:", "demo@other's password:", "Password:",
            "Enter passphrase for key:", "Continue connecting (yes/no)?"] {
            assert!(!password_prompt(other,&login));
        }
    }
}

#[test]
fn separate_jump_and_desktop_secrets() {
    let mut r=Remote::parse("desktop","").unwrap();
    r.set_jump("ops@one:2022,two").unwrap();
    r.profile.hop_keys.insert("ops@one:2022".into(),"first-ref".into());
    r.profile.hop_keys.insert("two".into(),"second-ref".into());
    r.key="destination-ref".into();
    let route=|r:&Remote|->Route {
        let vars=environment(r);
        serde_json::from_str(vars.last().unwrap().split_once('=').unwrap().1).unwrap()
    };
    assert_eq!(route(&r)[2].2,"destination-ref");
    r.rdp=Some("demo".into());
    assert_eq!(route(&r),vec![("ops@one".to_owned(),Some(2022u16),"first-ref".to_owned()),
                              ("two".to_owned(),None,"second-ref".to_owned())]);
}
