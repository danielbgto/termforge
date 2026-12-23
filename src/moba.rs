// Normalize MobaXterm bookmarks only. Never copy other INI sections or the
// raw field list to the importer. Reuse its destination and database checks.
use serde_json::{json,Map,Value};
use std::{collections::HashMap,fs::File,io::Read,path::Path};

pub fn read(path:&Path)->Result<String,String> {
    let mut data=Vec::new();
    File::open(path).map_err(|_|"Cannot open the MobaXterm export.")?
        .take(32*1024*1024+1).read_to_end(&mut data).map_err(|_|"Could not read the export.")?;
    if data.len()>32*1024*1024 {return Err("Export exceeds 32 MiB.".into());}
    let decoded=if let Some((enc,skip))=encoding_rs::Encoding::for_bom(&data) {
        let (text,errors)=enc.decode_without_bom_handling(&data[skip..]);
        if errors {return Err("Invalid text encoding in export.".into());}
        text.into_owned()
    } else {
        match std::str::from_utf8(&data) {
            Ok(text)=>text.to_owned(),
            Err(_)=>encoding_rs::WINDOWS_1252.decode(&data).0.into_owned(),
        }
    };
    parse(&decoded)
}

fn user(s:&str)->&str {
    if s.eq_ignore_ascii_case("<default>") || s.eq_ignore_ascii_case("<none>") {""} else {s}
}

fn parse(text:&str)->Result<String,String> {
    let mut records=Map::new();
    let mut dirs=HashMap::<(String,String),String>::new();
    let mut active=false;
    let mut parent=String::new();
    let mut sessions=0;
    for raw in text.lines() {
        let line=raw.trim();
        if line.starts_with('[') && line.ends_with(']') {
            let section=line[1..line.len()-1].to_ascii_lowercase();
            active=section.strip_prefix("bookmarks").is_some_and(|s|s.trim_start_matches('_').bytes().all(|b|b.is_ascii_digit()));
            parent.clear();
            continue;
        }
        if !active || line.starts_with(';') || line.is_empty() {continue;}
        let Some((name,value))=line.split_once('=') else {continue};
        let (name,value)=(name.trim(),value.trim());
        if name.eq_ignore_ascii_case("subrep") {
            parent.clear();
            for (depth,part) in value.split(['\\','/']).map(str::trim).filter(|s|!s.is_empty()).enumerate() {
                if depth>=64 || part.len()>256 || records.len()>=10000 {return Err("Bookmark folder limits exceeded.".into());}
                let key=(parent.clone(),part.to_lowercase());
                if let Some(id)=dirs.get(&key) {parent=id.clone();continue;}
                let id=format!("g{}",dirs.len());
                records.insert(id.clone(),json!({"_is_group":"1","name":part,"parent":parent}));
                dirs.insert(key,id.clone());
                parent=id;
            }
            continue;
        }
        if name.is_empty() || name.eq_ignore_ascii_case("imgnum") || !value.contains('#') {continue;}
        if records.len()>=10000 {return Err("Too many bookmark entries.".into());}
        let block=value.split('#').nth(2).unwrap_or_default();
        let fields:Vec<_>=block.split('%').take(64).collect();
        let f=|i:usize|fields.get(i).copied().unwrap_or_default().trim();
        let (method,gateway)=match f(0) {"0"=>("SSH",8usize),"4"=>("RDP",13),"5"=>("VNC",5),"9"=>("SMB",0),"11"=>("WEB",0),_=>("Unsupported",0)};
        let mut row=json!({"name":name,"parent":parent,"method":method});
        if method=="SMB" {
            match crate::smb::address(f(1)) {
                Ok(url)=>row["url"]=json!(url),
                Err(_)=>row["moba issue"]=json!("Only SMB network shares are supported for file bookmarks"),
            }
        } else if method=="WEB" {
            // Browser type 11 has the address in field 1. Never interpret
            // browser display flags as ports, logins or credentials.
            let raw=f(1).replace("__EQUAL__","=").replace("__DIEZE__","#").replace("__PERCENT__","%").replace("__PIPE__","|");
            if !matches!(f(18),""|"0") || !f(19).is_empty() || !f(20).is_empty() {
                row["moba issue"]=json!("Browser proxy settings require manual review");
            } else if !matches!(f(2),""|"-1"|"0") {
                row["moba issue"]=json!("Ambiguous address delimiter. Enter the complete URL.");
            } else {
                match crate::web::address(&raw) {
                    Ok(url)=>row["url"]=json!(url),
                    Err(_)=>row["moba issue"]=json!("Enter an HTTP or HTTPS address without credentials"),
                }
            }
        } else if gateway!=0 {
            let expert:Vec<_>=f(31).split(',').take(3).collect();
            let mut gate=gateway;
            let issue=match method {
                "VNC" if !matches!(f(11),""|"0") => Some("SSL tunnel required. Configure a secure route manually."),
                "VNC" if !matches!(f(4),""|"0") => Some("View-only VNC requires manual setup"),
                "VNC" if !matches!(f(13),""|"0") || !f(14).is_empty() || !f(5).is_empty() || !f(7).is_empty() => Some("VNC gateway or proxy requires manual setup"),
                "RDP" if !f(20).is_empty() || expert.get(1).is_some_and(|s|!matches!(*s,""|"0")) ||
                    expert.get(2).is_some_and(|s|!s.is_empty()) => Some("Remote Desktop Gateway requires manual setup"),
                "SSH" if f(19)=="6" && !f(20).is_empty() && f(26).is_empty() && (8..11).all(|i|f(i).is_empty()) => {
                    gate=20;
                    None
                }
                "SSH" if matches!(f(19),"5"|"7") || !f(26).is_empty() => Some("Custom proxy command excluded. Enter the SSH route manually."),
                "SSH" if f(19)=="6" => Some("Check combined SSH forwarding and gateway settings"),
                "SSH" if matches!(f(19),"1"|"2") => Some("SOCKS proxy requires manual setup"),
                "SSH" if f(19)=="3" => Some("HTTP proxy requires manual setup"),
                "SSH" if !matches!(f(19),""|"0") || !f(20).is_empty() => Some("Check proxy type and host"),
                _=>None,
            };
            if let Some(reason)=issue {
                row["moba issue"]=json!(reason);
            } else if fields.len()<3 || f(1).is_empty() || f(1).contains('@') || f(1).chars().any(char::is_whitespace) {
                row["moba issue"]=json!("Incomplete or nonliteral destination");
            } else if f(gate).is_empty() && (!user(f(gate+2)).is_empty() || !matches!(f(gate+1),""|"22")) {
                row["moba issue"]=json!("Gateway host is missing");
            } else {
                row["ip"]=json!(f(1));
                let default_port=match method {"SSH"=>"22","VNC"=>"5900",_=>"3389"};
                row["port"]=json!(if f(2).is_empty() {default_port} else {f(2)});
                if method=="SSH" && !f(7).is_empty() {
                    let command=f(7).replace("__PTVIRG__",";").replace("__DBLQUO__","\"")
                        .replace("__PIPE__","|").replace("__EQUAL__","=").replace("__PERCENT__","%").replace("__DIEZE__","#");
                    row["remote command"]=json!(command);
                }
                if method!="VNC" {
                    row["user"]=json!(if method=="SSH" && f(12)=="-1" {""} else {user(f(3))});
                    if !f(gate).is_empty() {
                        row["use proxy"]=json!("3");
                        row["jump ip"]=json!(f(gate));
                        row["jump port"]=json!(f(gate+1));
                        row["jump user"]=json!(user(f(gate+2)));
                    }
                }
            }
        }
        records.insert(format!("s{sessions}"),row);
        sessions+=1;
    }
    if sessions==0 {return Err("No bookmark entries found. Choose a .mxtsessions or MobaXterm.ini export.".into());}
    Ok(Value::Object(records).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn domain_jump_logins() {
        let input=r"[Bookmarks]
Server=#109#0%server.invalid%22%demo%%-1%-1%%relay.invalid%2222%CORP\Alice#Font
Desktop=#91#4%pc.invalid%3389%LAB\demo%%%%%%%%%%bastion.invalid%22%CORP\Bob#Font";
        let v:Value=serde_json::from_str(&parse(input).unwrap()).unwrap();
        assert_eq!(v["s0"]["jump user"],r"CORP\Alice");
        assert_eq!(v["s1"]["jump user"],r"CORP\Bob");
        assert_eq!(v["s1"]["user"],r"LAB\demo");
    }
    #[test]
    fn vnc_and_proxy_types() {
        let input="[Bookmarks]\nScreen=#128#5%display.invalid:1%5900%-1%0%%%%%-1%0#Font\nOnly=#128#5%host%5900%-1%-1#Font";
        let v:Value=serde_json::from_str(&parse(input).unwrap()).unwrap();
        assert_eq!(v["s0"]["method"],"VNC");
        assert_eq!(v["s0"]["ip"],"display.invalid:1");
        assert_eq!(v["s0"]["port"],"5900");
        assert!(v["s1"]["moba issue"].is_string());
        let mut fields=["";27];
        fields[..4].copy_from_slice(&["0","host","22","user"]);
        fields[19]="6"; fields[20]="gateway"; fields[21]="2222"; fields[22]=r"LAB\Bob";
        let make=|f:&[&str]|parse(&format!("[Bookmarks]\nNode=#109#{}#Font",f.join("%"))).unwrap();
        let data:Value=serde_json::from_str(&make(&fields)).unwrap();
        assert_eq!(data["s0"]["jump user"],r"LAB\Bob");
        fields[26]="discard-me";
        let text=make(&fields);
        assert!(text.contains("proxy command") && !text.contains("discard-me"));
    }
    #[test]
    fn share_and_query() {
        let t=parse(r"[Bookmarks]
Docs=#84#9%\\files\Team A\%-1%#Font
Site=#313#11%https://site.invalid/a?x__EQUAL__y%-1#Font").unwrap();
        let data:Value=serde_json::from_str(&t).unwrap();
        assert_eq!(data["s0"]["url"],"smb://files/Team%20A");
        assert_eq!(data["s1"]["url"],"https://site.invalid/a?x=y");
    }
    #[test]
    fn browser_sessions() {
        let text=parse(include_str!("../tests/web.mxtsessions")).unwrap();
        let data:Value=serde_json::from_str(&text).unwrap();
        assert_eq!(data["s0"]["method"],"WEB");
        assert_eq!(data["s0"]["url"],"https://lab.invalid:8443/path%20here?q=1#view");
        assert_eq!(data["s1"]["url"],"http://intranet.invalid/");
        assert_eq!(data["s2"]["url"],"https://dashboard.invalid/");
        assert_eq!(data["s0"]["parent"],"g1");
        for key in ["s3","s4","s5"] {assert!(data[key]["moba issue"].is_string());}
        assert!(!text.contains("discard-me"));
    }
    #[test]
    fn folders_routes_and_exclusions() {
        let text=parse(include_str!("../tests/bookmarks.mxtsessions")).unwrap();
        let v:Value=serde_json::from_str(&text).unwrap();
        assert_eq!(v["s0"]["remote command"],"discard-me");
        assert_eq!(text.matches("discard-me").count(),1);
        assert_eq!(v["g1"]["parent"],"g0");
        assert_eq!(v["s0"]["parent"],"g1");
        assert_eq!(v["s0"]["jump ip"],"relay.invalid");
        assert_eq!(v["s0"]["jump port"],"2222");
        assert_eq!(v["s1"]["method"],"RDP");
        assert_eq!(v["s1"]["user"],"LAB\\demo");
        assert_eq!(v["s2"]["jump ip"],"a__PIPE__b");
        assert_eq!(v["s3"]["method"],"Unsupported");
        assert!(parse("[Passwords]\nsecret=#109#0%server%22%user").is_err());
    }
}
