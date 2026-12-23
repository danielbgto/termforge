// Use individual argv values, including when a saved password goes through /args-from.
#[derive(Clone,Debug,Default,PartialEq,serde::Serialize,serde::Deserialize)]
#[serde(default)]
pub struct Options {
    pub bpp:u32, pub width:u32, pub height:u32, pub percent:u32, pub dynamic:bool,
    pub compress:Option<bool>, pub fonts:Option<bool>, pub no_grab:bool,
    // FreeRDP 3 has no switch for this and refuses to start with the old one.
    pub slow:bool, pub rfx:bool, pub nsc:bool, pub ignore_cert:bool,
    pub no_auth:bool, pub no_rdp:bool, pub no_tls:bool, pub no_nla:bool,
    pub tls:Option<u32>, pub layout:String, pub shell:String, pub extra:String,
    pub drives:Vec<(String,String)>,
    pub explicit_clipboard:bool, pub review:bool,
    // Editor-only. Persist the domain as part of the existing wallet login.
    #[serde(skip)]
    pub domain:String,
}

impl Options {
    pub fn flags(&self,display:u32)->Result<Vec<String>,&'static str> {
        let mut args=Vec::<String>::new();
        if self.bpp!=0 {
            if !matches!(self.bpp,8|15|16|24|32) {return Err("Invalid colour depth.");}
            args.push(format!("/bpp:{}",self.bpp));
        }
        match display {
            0..=5=>(),
            8 if (self.width==0 || (200..=3840).contains(&self.width)) &&
                 (self.height==0 || (200..=2160).contains(&self.height))=>args.push(format!("/size:{}x{}",
                     if self.width==0 {1280}else{self.width},if self.height==0 {720}else{self.height})),
            8=>return Err("Embedded desktop limit is 3840 × 2160."),
            6 if (200..=8192).contains(&self.width) && (200..=8192).contains(&self.height)=>
                args.push(format!("/size:{}x{}",self.width,self.height)),
            7 if (10..=100).contains(&self.percent)=>args.push(format!("/size:{}%",self.percent)),
            _=>return Err("Check the desktop dimensions or percentage."),
        }
        for (on,opt) in [
            (self.dynamic && display!=1,"+dynamic-resolution"),
            (self.no_grab,"-grab-keyboard"),
            (self.rfx,"/rfx"),(self.nsc,"/nsc"),(self.ignore_cert,"/cert:ignore"),
            (self.no_auth,"-authentication"),(self.no_rdp,"/sec:rdp:off"),
            (self.no_tls,"/sec:tls:off"),(self.no_nla,"/sec:nla:off")
        ] { if on {args.push(opt.into());} }
        for (option,name) in [(self.compress,"compression"),(self.fonts,"fonts")] {
            if let Some(on)=option {args.push(format!("{}{name}",if on {"+"} else {"-"}));}
        }
        if self.no_rdp && self.no_tls && self.no_nla {
            return Err("Leave at least one RDP security protocol enabled.");
        }
        if let Some(level)=self.tls {
            if level>5 {return Err("TLS security level must be 0–5.");}
            args.push(format!("/tls:seclevel:{level}"));
        }
        if !self.layout.is_empty() {
            if self.layout.len()>100 || self.layout.contains([',',':']) || self.layout.chars().any(char::is_control) {
                return Err("Use a keyboard layout name or hexadecimal ID.");
            }
            args.push(format!("/kbd:layout:{}",self.layout));
        }
        if !self.shell.is_empty() {
            if self.shell.len()>1024 || self.shell.chars().any(char::is_control) {return Err("Check the startup shell.");}
            args.push(format!("/shell:{}",self.shell));
        }
        let mut security=false;
        for arg in self.extra.split_whitespace() {
            if display==8 && matches!(arg,"/span"|"/floatbar"|"/smart-sizing"){
                return Err("Remove external window options before embedding the desktop.");
            }
            match arg {
                "/sec:tls"|"/sec:rdp"|"/sec:nla" => {
                    if security || self.no_rdp || self.no_tls || self.no_nla {
                        return Err("Choose one /sec mode or use the security checkboxes separately.");
                    }
                    security=true;
                }
                "/network:lan"|"/network:wan"|"/network:auto"|"/network:broadband"|"/gfx"|"/gdi:sw"|"/gdi:hw"|
                "+auto-reconnect"|"+wallpaper"|"-wallpaper"|"+themes"|"-themes"|"+window-drag"|"-window-drag"|
                "+menu-anims"|"-menu-anims"|"/smart-sizing"|"/span"|"/floatbar"=>(),
                _=>return Err("Unsupported extra option. See the options hint. Use dedicated fields for credentials, disks and connection settings."),
            }
            args.push(arg.to_owned());
        }
        let mut used=std::collections::HashSet::new();
        for (name,path) in &self.drives {
            if name.is_empty() || name.len()>64 || !name.bytes().all(|b|b.is_ascii_alphanumeric() || b"_-.".contains(&b))
                || !used.insert(name.to_ascii_lowercase()) || name.eq_ignore_ascii_case("hotplug")
                || !std::path::Path::new(path).is_absolute() || path.contains(',') || path.chars().any(char::is_control) {
                return Err("Use unique share names and absolute local folder paths without commas.");
            }
            args.push(format!("/drive:{name},{path}"));
        }
        Ok(args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_defaults_and_screenshot() {
        assert!(Options::default().flags(0).unwrap().is_empty());
        let o=Options {bpp:24,percent:99,compress:Some(true),fonts:Some(true),dynamic:true,
            tls:Some(0),extra:"/sec:tls".into(),..Default::default()};
        let a=o.flags(7).unwrap();
        for flag in ["/bpp:24","/size:99%","+compression","+fonts","+dynamic-resolution","/tls:seclevel:0","/sec:tls"] {
            assert!(a.iter().any(|v|v==flag));
        }
        assert!(!a.iter().any(|v|v=="/cert:ignore"));
    }
    #[test]
    fn extra_options_and_drives() {
        let mut o=Options::default();
        for bad in ["/p:test","/args-from:stdin","/v:new","/drive:all,/","/sec:rdp /sec:tls"] {
            o.extra=bad.into();
            assert!(o.flags(0).is_err());
        }
        o.extra.clear();
        o.drives.push(("Work".into(),"/home/test/My Files".into()));
        assert_eq!(o.flags(0).unwrap(),["/drive:Work,/home/test/My Files"]);
        o.slow=true;
        assert!(!o.flags(0).unwrap().iter().any(|a|a.contains("fast-path")));
        o.drives.push(("work".into(),"/tmp".into()));
        assert!(o.flags(0).is_err());
    }
}
