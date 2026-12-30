// Keep the original account in the profile and keyring. Pass domain users to
// OpenSSH via literal User directives, including the ssh children created by -J.
use crate::session::Remote;
use std::{io::Write,sync::Mutex,collections::BTreeMap};
use tempfile::NamedTempFile;

static CONFIGS:Mutex<Vec<(String,NamedTempFile)>>=Mutex::new(Vec::new());

pub fn cleanup() {
    if let Ok(mut files)=CONFIGS.lock() { files.clear(); }
}

fn config(body:String)->Result<String,String> {
    let mut files=CONFIGS.lock().map_err(|_|"SSH config cache unavailable")?;
    if let Some((_,f))=files.iter().find(|(text,_)|text==&body) {
        return Ok(f.path().display().to_string());
    }
    // A fixed, space-free parent is required because ProxyJump forwards -F.
    let mut file=tempfile::Builder::new().prefix("termforge-ssh-").tempfile_in("/tmp")
        .map_err(|e|format!("Cannot create private SSH config: {e}"))?;
    file.write_all(body.as_bytes()).map_err(|e|format!("Writing SSH config: {e}"))?;
    let path=file.path().display().to_string();
    files.push((body,file));
    Ok(path)
}

pub fn prepare(source:&Remote)->Result<(Remote,Option<String>),String> {
    let mut r=source.clone();
    // ProxyJump children inherit -F. Leave trust policy to each host's
    // OpenSSH configuration, including Match and final-pass rules.
    let saved_route = !r.jump.is_empty() && ((!r.key.is_empty() && r.rdp.is_none())
        || r.profile.hop_keys.values().any(|key|!key.is_empty()));
    let policy = if saved_route {
        "Host *\n    FingerprintHash sha256\n    NumberOfPasswordPrompts 1\n"
    } else { "" };
    let includes = "Host *\n    Include ~/.ssh/config\nHost *\n    Include /etc/ssh/ssh_config\n";
    if !r.jump.contains('\\') && !r.target.contains('\\') {
        let path = if saved_route { Some(config(format!("{policy}{includes}"))?) } else { None };
        return Ok((r,path));
    }
    let mut accounts=BTreeMap::new();
    // OpenSSH compares host names letter by letter. Write each one as typed.
    let mut typed=std::collections::BTreeSet::new();
    let mut strip=|target:&str|->Result<String,String>{
        Remote::parse(target,"")?;
        if target.trim()!=target {return Err("Invalid SSH address".into());}
        let (user,host)=target.rsplit_once('@').unwrap_or(("",target));
        let key=host.to_ascii_lowercase();
        let name=if user.contains('\\') {user} else {""};
        if let Some(prev)=accounts.insert(key,name.to_owned()) {
            if prev!=name {return Err("Use distinct SSH host aliases for different accounts on the same host.".into());}
        }
        if !name.is_empty() {typed.insert((host.to_owned(),name.to_owned()));}
        Ok((if name.is_empty(){target}else{host}).to_owned())
    };
    r.target=strip(&r.target)?;
    let mut hops=Vec::new();
    for hop in r.jump.split(',').filter(|_|!r.jump.is_empty()) {
        let parsed=Remote::hop(hop)?;
        let mut dest=strip(&parsed.target)?;
        if let Some(port)=parsed.port {dest.push_str(&format!(":{port}"));}
        hops.push(dest);
    }
    r.jump=hops.join(",");
    let mut body=String::new();
    for (host,user) in typed {body.push_str(&format!("Host {host}\n    User {user}\n"));}
    body.push_str(policy);
    body.push_str(includes);
    Ok((r,Some(config(body)?)))
}

#[test]
fn saved_jump_preserves_host_policy_without_embedding_credentials() {
    let mut r = Remote::parse("demo@lab", "").unwrap();
    r.set_jump("ops@one:2022,two").unwrap();
    assert!(prepare(&r).unwrap().1.is_none());
    r.profile.hop_keys.insert("ops@one:2022".into(), "ref-test".into());
    let (prepared,path) = prepare(&r).unwrap();
    assert_eq!(prepared.jump, r.jump);
    let cfg = std::fs::read_to_string(path.unwrap()).unwrap();
    assert!(cfg.starts_with("Host *\n    FingerprintHash sha256\n    NumberOfPasswordPrompts 1\n"));
    assert!(!cfg.contains("StrictHostKeyChecking"));
    assert!(cfg.contains("Include ~/.ssh/config"));
    assert!(!cfg.contains("ref-test"));
}

// OpenSSH compares Host lines letter by letter with the name on its command line.
#[test]
fn hosts_keep_their_spelling() {
    let mut r=Remote::parse(r"LAB\alice@Server01","").unwrap();
    r.set_jump(r"LAB\bob@GW:2022").unwrap();
    let (route,path)=prepare(&r).unwrap();
    assert_eq!((route.target.as_str(),route.jump.as_str()),("Server01","GW:2022"));
    let text=std::fs::read_to_string(path.unwrap()).unwrap();
    assert!(text.contains("Host Server01\n    User LAB\\alice\n") && text.contains("Host GW\n    User LAB\\bob\n"),"{text}");
    // One host in two spellings is still one host.
    r.set_jump(r"LAB\bob@SERVER01").unwrap();
    assert!(prepare(&r).is_err());
}
