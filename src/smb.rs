use crate::{session::Remote,Ui};

// Normalize UNC paths without interpreting them as local file names.
pub fn address(input:&str)->Result<String,String> {
    let bad="Enter a server and share without embedded credentials or traversal.";
    if input.chars().any(char::is_control) {return Err(bad.into());}
    let input=input.trim();
    let mut url=if let Some(path)=input.strip_prefix(r"\\") {
        let mut parts=path.trim_end_matches('\\').split('\\');
        let host=parts.next().ok_or(bad)?;
        if !valid_host(host) {return Err(bad.into());}
        let mut base=url::Url::parse(&format!("smb://{host}/")).map_err(|_|bad)?;
        {
            let mut segments=base.path_segments_mut().map_err(|_|bad)?;
            for part in parts {
                if matches!(part,""|"."|"..") || part.contains('/') {return Err(bad.into());}
                segments.push(part);
            }
        }
        base
    } else {
        if !input.starts_with("smb://") || input.contains('\\') || input.split('/').any(|p|matches!(p,"."|"..")) {return Err(bad.into());}
        url::Url::parse(input).map_err(|_|bad)?
    };
    if url.scheme()!="smb" || !valid_host(url.host_str().unwrap_or("")) ||
        !url.username().is_empty() || url.password().is_some() || url.port().is_some() ||
        url.query().is_some() || url.fragment().is_some() || url.path().trim_matches('/').is_empty()
        || ["%2f","%5c","%00","%0a","%0d"].iter().any(|s|url.path().to_ascii_lowercase().contains(*s)) {
        return Err(bad.into());
    }
    url.path_segments_mut().map_err(|_|bad)?.pop_if_empty();
    Ok(url.to_string())
}
fn valid_host(s:&str)->bool {
    !s.is_empty() && !s.starts_with('-') && s.bytes().all(|b|b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
pub fn profile(input:&str)->Result<Remote,String>{
    let mut r=Remote::local_profile();
    r.target=address(input)?;
    Ok(r)
}
pub fn open(ui:&Ui,r:&Remote) {
    let path=match address(&r.target){Ok(s)=>s,Err(e)=>{ui.note.set_text(&e);return;}};
    match std::process::Command::new("/usr/bin/dolphin").arg(path).spawn(){
        Ok(mut child)=>{std::thread::spawn(move ||{let _=child.wait();});ui.note.set_text("Opened SMB share in Dolphin");}
        Err(_)=>ui.note.set_text("Install Dolphin and kio-extras to open SMB shares."),
    }
}
#[test]
fn shares(){
    assert_eq!(address(r"\\files\Docs\Team A\").unwrap(),"smb://files/Docs/Team%20A");
    for s in [r"\\files",r"\\files\share\..\a","file:///tmp","smb://user:pass@files/docs","smb://files/a?b"] {
        assert!(address(s).is_err());
    }
}
