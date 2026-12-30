use crate::{session::Remote,zoom::Key};
use gtk::{gio,glib,prelude::*,Orientation::{Horizontal,Vertical}};
use webkit6::{NetworkSession,WebView,prelude::{PolicyDecisionExt,WebViewExt}};
use std::{cell::RefCell,collections::HashMap,os::unix::fs::DirBuilderExt,rc::Rc};
use sha2::{Digest,Sha256};

pub fn address(input:&str)->Result<String,String> {
    let raw=input.trim();
    if raw.is_empty() || raw.len()>8192 || raw.contains('\\') || raw.chars().any(char::is_control) {
        return Err("Enter a valid website address.".into());
    }
    let full=if raw.split(['/','?','#']).next().is_some_and(|part|part.ends_with(':')) && raw.contains("://") {raw.to_owned()} else {format!("https://{raw}")};
    let authority=full.split_once("://").ok_or("Missing website address.")?.1.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.chars().any(char::is_whitespace) {
        return Err("Enter a hostname without embedded credentials.".into());
    }
    let url=url::Url::parse(&full).map_err(|_|"Check the website name and port.")?;
    if !matches!(url.scheme(),"http"|"https") || !url.has_host() || !url.username().is_empty() || url.password().is_some() {
        return Err("Only HTTP and HTTPS websites without embedded credentials are supported.".into());
    }
    Ok(url.to_string())
}

pub fn profile(input:&str,private:bool)->Result<Remote,String> {
    let mut r=Remote::local_profile();
    r.target=format!("web:{}",address(input)?);
    r.profile.web_private=private;
    Ok(r)
}

thread_local! {
    static SESSIONS:RefCell<HashMap<String,glib::WeakRef<NetworkSession>>>=RefCell::new(HashMap::new());
}

fn session(id:i64,home:&str,private:bool)->Result<NetworkSession,String> {
    if private || id<=0 {return Ok(NetworkSession::new_ephemeral());}
    let origin=url::Url::parse(home).map_err(|_|"Invalid website")?.origin().ascii_serialization();
    let key=format!("{id}-{:x}",Sha256::digest(origin.as_bytes()));
    if let Some(s)=SESSIONS.with(|map|map.borrow().get(&key).and_then(|w|w.upgrade())) {return Ok(s);}
    let data=glib::user_data_dir().join("termforge/web").join(&key);
    let cache=glib::user_cache_dir().join("termforge/web").join(&key);
    for dir in [&data,&cache] {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(|e|e.to_string())?;
    }
    let err="Browser storage needs UTF-8 paths.";
    let s=NetworkSession::new(Some(data.to_str().ok_or(err)?),Some(cache.to_str().ok_or(err)?));
    let cookies=s.cookie_manager().ok_or("Browser cookie storage unavailable.")?;
    cookies.set_persistent_storage(data.join("cookies.sqlite").to_str().ok_or(err)?,webkit6::CookiePersistentStorage::Sqlite);
    SESSIONS.with(|map|{map.borrow_mut().insert(key,s.downgrade());});
    Ok(s)
}

fn button(bar:&gtk::Box,icon:&str,hint:&str)->gtk::Button {
    let b=gtk::Button::new();
    b.set_child(Some(&crate::icons::image(icon)));
    b.add_css_class("flat");
    b.set_tooltip_text(Some(hint));
    bar.append(&b);
    b
}

fn allowed(s:&str)->bool {
    (s.starts_with("https://") || s.starts_with("http://")) && address(s).is_ok()
}

// GTlsCertificateFlags may report multiple issues or only the first one.
fn tls_reasons(bits:u32)->String {
    let mut notes=Vec::new();
    for (flag,text) in [
        (1,"Untrusted issuer. Ask your administrator to check the server chain and the approved root CA on this computer."),
        (2,"Name mismatch. Check the saved address. If you used an IP address, confirm the DNS name covered by this certificate."),
        (4,"Not valid yet. Check your system clock and the certificate start date."),
        (8,"Expired certificate. Check your clock and ask the server owner to renew the certificate."),
        (16,"Revoked certificate. Contact the server owner before reconnecting."),
        (32,"Insecure certificate algorithm. Ask the server owner to replace the certificate."),
        (64,"Certificate validation failed. Ask the server owner to check the certificate chain."),
    ] {
        if bits & flag != 0 { notes.push(text); }
    }
    if notes.is_empty() || bits & !127 != 0 {notes.push("An unspecified certificate error prevented a secure connection.");}
    notes.join("\n\n")
}

fn certificate_info(cert:&gio::TlsCertificate)->String {
    let mut info=Vec::new();
    for (key,label) in [("subject-name","Subject"),("issuer-name","Issuer")] {
        if cert.find_property(key).is_some() {
            if let Some(value)=cert.property::<Option<String>>(key) {
                let name:String=value.chars().filter(|c|!c.is_control()).take(512).collect();
                info.push(format!("{label}    {name}"));
            }
        }
    }
    for (key,label) in [("not-valid-before","Valid from"),("not-valid-after","Valid until")] {
        if cert.find_property(key).is_some() {
            if let Some(date)=cert.property::<Option<glib::DateTime>>(key) {
                if let Ok(value)=date.format("%Y-%m-%d %H:%M %Z") {info.push(format!("{label}    {value}"));}
            }
        }
    }
    if info.is_empty() {return "The TLS provider did not return certificate details.".into();}
    info.join("\n")
}

#[test]
fn certificate_errors(){
    assert!(tls_reasons(1).contains("Untrusted issuer"));
    assert!(tls_reasons(2).contains("Name mismatch"));
    assert!(tls_reasons(9).contains("Expired") && tls_reasons(9).contains("Untrusted"));
    assert!(tls_reasons(16).contains("Revoked"));
    assert!(tls_reasons(0).contains("unspecified"));
    assert!(tls_reasons(128).contains("unspecified"));
}

pub fn open(ui:&crate::Ui,name:&str,r:&Remote,id:i64) {
    if let Err(e)=show(&ui.tabs,name,r,id,None) {ui.note.set_text(&e);}
}

// WebKit exceptions are certificate + host scoped (not port scoped).
// A fresh ephemeral session prevents an exception leaking into a saved profile.
fn exception_host(uri:&str)->Result<String,String> {
    let bad="Only the failed HTTPS website can be opened here.";
    if !uri.starts_with("https://") || !allowed(uri) {return Err(bad.into());}
    let parsed=url::Url::parse(uri).map_err(|_|bad)?;
    match parsed.host() {
        Some(url::Host::Domain(host))=>Ok(host.to_string()),
        Some(url::Host::Ipv4(ip))=>Ok(ip.to_string()),
        Some(url::Host::Ipv6(ip))=>Ok(ip.to_string()),
        None=>Err(bad.into()),
    }
}

fn show(tabs:&gtk::Notebook,name:&str,r:&Remote,id:i64,exception:Option<&gio::TlsCertificate>)->Result<(),String> {
    let home=address(r.web_url().ok_or("Missing website address.")?)?;
    let mut banner=None;
    let network=if let Some(cert)=exception {
        let host=exception_host(&home)?;
        let isolated=NetworkSession::new_ephemeral();
        isolated.allow_tls_certificate_for_host(cert,&host);
        banner=Some(format!("⚠  Private tab · Certificate exception for {host} · Close this tab to remove it"));
        isolated
    } else {session(id,&home,r.profile.web_private)?};
    let view=glib::Object::builder::<WebView>().property("network-session",&network).build();
    view.set_hexpand(true);
    view.set_vexpand(true);
    let page=gtk::Box::new(Vertical,2);
    page.add_css_class("termforge-web");
    let bar=crate::padded(Horizontal,3,4);
    page.append(&bar);
    if let Some(message)=banner {
        let label=gtk::Label::new(Some(&message));
        label.add_css_class("warning");
        label.set_xalign(0.);
        label.set_wrap(true);
        label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        page.append(&label);
    }
    let back=button(&bar,"go-previous-symbolic","Back");
    let forward=button(&bar,"go-next-symbolic","Forward");
    let reload=button(&bar,"view-refresh-symbolic","Reload");
    let stop=button(&bar,"process-stop-symbolic","Stop loading");
    let start=button(&bar,"go-home-symbolic","Open saved address");
    let location=gtk::Entry::builder().hexpand(true).text(home.as_str()).build();
    bar.append(&location);
    let find=button(&bar,"edit-find-symbolic","Find on page");
    let minus=button(&bar,"zoom-out-symbolic","Zoom out");
    let reset=gtk::Button::with_label("100%");
    reset.add_css_class("flat");
    reset.set_tooltip_text(Some("Reset zoom"));
    bar.append(&reset);
    let plus=button(&bar,"zoom-in-symbolic","Zoom in");
    let external=button(&bar,"web-browser-symbolic","Open current page in default browser");
    let search=crate::padded(Horizontal,4,4);
    let query=gtk::Entry::builder().hexpand(true).placeholder_text("Find on page").build();
    search.append(&query);
    let prev=button(&search,"go-up-symbolic","Previous match");
    let next=button(&search,"go-down-symbolic","Next match");
    let hide=button(&search,"window-close-symbolic","Close search");
    search.set_visible(false);
    page.append(&search);
    let status=gtk::Label::new(None);
    status.set_xalign(0.);
    status.set_ellipsize(gtk::pango::EllipsizeMode::End);
    status.set_visible(false);
    page.append(&status);
    let stack=gtk::Stack::new();
    stack.set_vexpand(true);
    stack.set_hexpand(true);
    stack.add_named(&view,Some("site"));
    let problem=crate::padded(Vertical,16,24);
    let heading=gtk::Label::new(Some("Could not verify this website"));
    heading.add_css_class("title-2");
    heading.set_xalign(0.);
    heading.set_wrap(true);
    problem.append(&heading);
    let site=gtk::Label::new(None);
    site.add_css_class("heading");
    let reason=gtk::Label::new(None);
    let details=gtk::Label::new(None);
    for label in [&site,&reason,&details] {
        label.set_xalign(0.);
        label.set_wrap(true);
        label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        label.set_max_width_chars(78);
        label.set_selectable(true);
        problem.append(label);
    }
    let actions=gtk::Box::new(Horizontal,8);
    let retry=gtk::Button::with_label("Try again");
    let edit=gtk::Button::with_label("Edit address");
    actions.append(&retry);
    actions.append(&edit);
    problem.append(&actions);
    let risk=gtk::Label::new(Some("The server’s identity could not be verified. Someone could intercept your data. Continue only if you have verified this certificate independently. This exception covers the same certificate on this host across ports in a new private tab."));
    risk.set_wrap(true);
    risk.set_xalign(0.);
    risk.set_max_width_chars(78);
    problem.append(&risk);
    let proceed=gtk::Button::with_label("Continue in private tab");
    proceed.add_css_class("destructive-action");
    proceed.set_halign(gtk::Align::Start);
    proceed.set_sensitive(false);
    problem.append(&proceed);
    let scroll=gtk::ScrolledWindow::builder().child(&problem).vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never).build();
    stack.add_named(&scroll,Some("error"));
    page.append(&stack);
    let failed=Rc::new(RefCell::new(None::<String>));
    let candidate=Rc::new(RefCell::new(None::<(String,gio::TlsCertificate)>));
    let (here,review,entry,message)=(page.downgrade(),candidate.clone(),location.clone(),status.clone());
    proceed.connect_clicked(move |_|{
        let Some(tabs)=here.upgrade().and_then(|p|crate::detach::home(&p)) else {return};
        let Some((uri,cert))=review.borrow().clone() else {return};
        let result=(||->Result<(),String>{
            if entry.text().as_str()!=uri.as_str() {
                return Err("The address changed. Press Enter to verify the new address first.".into());
            }
            let host=exception_host(&uri)?;
            let private=profile(&uri,true)?;
            show(&tabs,&format!("⚠ Private · {host}"),&private,0,Some(&cert))
        })();
        if let Err(e)=result {message.set_text(&e);message.set_visible(true);}
    });
    let entry=location.clone();
    edit.connect_clicked(move |_|{entry.grab_focus();entry.select_region(0,-1);});
    let reload_button=reload.downgrade();
    retry.connect_clicked(move |_|if let Some(b)=reload_button.upgrade(){b.emit_clicked();});
    let warn=move |msg:&str|{status.set_text(msg);status.set_visible(!msg.is_empty());};
    // WebKit saves files by itself. Tabs with one session share this signal.
    let (err,weak)=(warn.clone(),view.downgrade());
    let watch=network.connect_download_started(move |_,download|{
        let Some(v)=weak.upgrade() else {return};
        if download.web_view().is_some_and(|from|from!=v) {return;}
        download.cancel();
        err("Download blocked. Open the page in your browser to download the file.");
    });
    let (watched,watch)=(network.downgrade(),RefCell::new(Some(watch)));
    view.connect_destroy(move |_|if let (Some(n),Some(id))=(watched.upgrade(),watch.take()) {n.disconnect(id);});
    let err=warn.clone();
    view.connect_decide_policy(move |_,decision,kind|{
        use webkit6::PolicyDecisionType;
        if !matches!(kind,PolicyDecisionType::NavigationAction|PolicyDecisionType::NewWindowAction){return false;}
        let uri=decision.downcast_ref::<webkit6::NavigationPolicyDecision>()
            .and_then(|d|d.navigation_action()).and_then(|mut a|a.request()).and_then(|q|q.uri());
        if kind==PolicyDecisionType::NewWindowAction || !uri.is_some_and(|s|allowed(s.as_str()) || s.as_str()=="about:blank") {
            decision.ignore();
            err("Popup or unsupported address blocked. Use the external browser if needed.");
            return true;
        }
        false
    });
    let (err,pending)=(warn.clone(),failed.clone());
    view.connect_load_failed(move |v,_,_,e|{
        if pending.borrow().is_some(){return true;}
        // The page itself was a file. The message about it is there already.
        if e.matches(webkit6::PolicyError::FrameLoadInterruptedByPolicyChange) {return true;}
        if !v.is_loading(){err(&format!("Page failed to load · {e}"));}
        false
    });
    let (pending,panel,addr)=(failed.clone(),stack.downgrade(),location.clone());
    let (review,permit)=(candidate.clone(),proceed.clone());
    view.connect_load_failed_with_tls_errors(move |_,uri,cert,flags|{
        let dest=url::Url::parse(uri).ok().filter(|u|u.scheme()=="https" && u.has_host()
            && u.username().is_empty() && u.password().is_none());
        let origin=dest.as_ref().map(|u|u.origin().ascii_serialization()).unwrap_or_else(||"HTTPS website".into());
        site.set_text(&origin);
        reason.set_text(&tls_reasons(flags.bits()));
        details.set_text(&certificate_info(cert));
        retry.set_sensitive(dest.is_some());
        review.take();
        permit.set_sensitive(false);
        if let Some(url)=dest.as_ref().filter(|u|exception_host(u.as_str()).is_ok()) {
            review.replace(Some((url.to_string(),cert.clone())));
            permit.set_sensitive(true);
        }
        if let Some(url)=dest {
            addr.set_text(url.as_str());
            pending.replace(Some(url.to_string()));
        } else {
            addr.set_text("");
            pending.replace(Some(String::new()));
        }
        if let Some(p)=panel.upgrade(){p.set_visible_child_name("error");}
        true
    });
    let (addr,pending)=(location.clone(),failed.clone());
    view.connect_uri_notify(move |v|{
        if pending.borrow().is_none(){
            if let Some(uri)=v.uri().filter(|s|allowed(s.as_str())){addr.set_text(uri.as_str());}
        }
    });
    let (b,f,s)=(back.clone(),forward.clone(),stop.clone());
    back.set_sensitive(false);forward.set_sensitive(false);
    let (clear,pending,panel)=(warn.clone(),failed.clone(),stack.downgrade());
    view.connect_load_changed(move |v,event|{
        if event==webkit6::LoadEvent::Started {
            clear("");
            pending.take();
            candidate.take();
            proceed.set_sensitive(false);
            if let Some(p)=panel.upgrade(){p.set_visible_child_name("site");}
        }
        b.set_sensitive(v.can_go_back());
        f.set_sensitive(v.can_go_forward());
        s.set_sensitive(v.is_loading());
    });
    let weak=view.downgrade();
    let err=warn.clone();
    location.connect_activate(move |entry|if let Some(v)=weak.upgrade(){
        match address(entry.text().as_str()){
            Ok(url)=>{v.load_uri(&url);v.grab_focus();}
            Err(e)=>err(&e),
        }
    });
    let dest=home.clone();
    for (b,action) in [(back,0),(forward,1),(reload,2),(stop,3),(start,4),(external,5)] {
        let (weak,home,err)=(view.downgrade(),dest.clone(),warn.clone());
        let pending=failed.clone();
        b.connect_clicked(move |_|if let Some(v)=weak.upgrade(){
            let failed_url=pending.borrow().clone();
            match action {
                0=>v.go_back(),1=>v.go_forward(),2=>match failed_url {Some(u) if allowed(&u)=>v.load_uri(&u),Some(_)=>(),None=>v.reload()},3=>v.stop_loading(),4=>v.load_uri(&home),
                _=>if let Some(url)=failed_url.or_else(||v.uri().map(|u|u.to_string())).filter(|s|allowed(s)){
                    if let Err(e)=gio::AppInfo::launch_default_for_uri(url.as_str(),None::<&gio::AppLaunchContext>){err(&e.to_string());}
                }
            }
        });
    }
    let (row,input)=(search.clone(),query.clone());
    find.connect_clicked(move |_|{row.set_visible(true);input.grab_focus();});
    let weak=view.downgrade();
    query.connect_changed(move |q|if let Some(c)=weak.upgrade().and_then(|v|v.find_controller()){
        let text=q.text();
        if text.is_empty(){c.search_finish();}else{
            use webkit6::FindOptions as F;
            c.search(text.as_str(),(F::CASE_INSENSITIVE|F::WRAP_AROUND).bits(),10000);
        }
    });
    for (b,reverse) in [(prev,true),(next,false)] {
        let weak=view.downgrade();
        b.connect_clicked(move |_|if let Some(c)=weak.upgrade().and_then(|v|v.find_controller()){
            if reverse {c.search_previous();} else {c.search_next();}
        });
    }
    let weak=view.downgrade();
    query.connect_activate(move |_|if let Some(c)=weak.upgrade().and_then(|v|v.find_controller()){c.search_next();});
    let keys=gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let (addr,find_button,close_search,row)=(location.clone(),find.clone(),hide.clone(),search.clone());
    keys.connect_key_pressed(move |_,key,_,state|{
        use gtk::gdk::{Key,ModifierType};
        let mods=state & gtk::accelerator_get_default_mod_mask();
        if key==Key::l && mods==ModifierType::CONTROL_MASK {
            addr.grab_focus();addr.select_region(0,-1);
        } else if key==Key::f && mods==ModifierType::CONTROL_MASK {
            find_button.emit_clicked();
        } else if key==Key::Escape && row.is_visible() {
            close_search.emit_clicked();
        } else {return glib::Propagation::Proceed;}
        glib::Propagation::Stop
    });
    page.add_controller(keys);
    let (weak,row)=(view.downgrade(),search.downgrade());
    hide.connect_clicked(move |_|{
        query.set_text("");
        if let Some(r)=row.upgrade(){r.set_visible(false);}
        if let Some(v)=weak.upgrade(){v.grab_focus();}
    });
    let zoom=Key::new(id,Some(r));
    view.set_zoom_level(zoom.scale());
    reset.set_label(&format!("{:.0}%",view.zoom_level()*100.));
    let (weak,display)=(view.downgrade(),reset.downgrade());
    let adjust=Rc::new(move |step:i32|if let Some(v)=weak.upgrade(){
        let n=if step==0 {100} else {((v.zoom_level()*100.).round() as i32+step).clamp(50,300)};
        v.set_zoom_level(n as f64/100.);
        if let Some(b)=display.upgrade(){b.set_label(&format!("{n}%"));}
        if id>0 {zoom.save(n);}
    });
    let change=adjust.clone();
    crate::tab_nav::zoom_wheel(&view,move |step|change(step*10));
    let group=gio::SimpleActionGroup::new();
    for (b,key,delta) in [(minus,"smaller",-10),(reset,"reset",0),(plus,"larger",10)] {
        let change=adjust.clone();
        b.connect_clicked(move |_|change(delta));
        let action=gio::SimpleAction::new(key,None);
        let change=adjust.clone();
        action.connect_activate(move |_,_|change(delta));
        group.add_action(&action);
    }
    page.insert_action_group("session",Some(&group));
    crate::available::provide(&page,|id|matches!(id,"larger"|"smaller"|"reset"));
    crate::add_tab(tabs,&page,name);
    view.load_uri(&home);
    view.grab_focus();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exceptions_are_https_host_only() {
        assert_eq!(exception_host("https://LAB.invalid:9443/a?x=1#test").unwrap(),"lab.invalid");
        assert_eq!(exception_host("https://192.0.2.1:443/").unwrap(),"192.0.2.1");
        assert_eq!(exception_host("https://[::1]:443/").unwrap(),"::1");
        for bad in ["http://lab.invalid","lab.invalid","https://user:pass@lab.invalid","file:///tmp/x","https://"] {
            assert!(exception_host(bad).is_err());
        }
    }
    #[test]
    fn website_addresses() {
        assert_eq!(address("lab.invalid:8443/path?q=1#view").unwrap(),"https://lab.invalid:8443/path?q=1#view");
        for bad in ["","file:///tmp/x","javascript:alert(1)","https://user:pass@lab.invalid","https://","ftp://x"] {
            assert!(address(bad).is_err());
        }
    }
}
