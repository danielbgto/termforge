use crate::{padded,session::Profile};
use gtk::{prelude::*,Orientation::{Horizontal,Vertical}};

fn row(parent:&gtk::Box,text:&str,widget:&impl IsA<gtk::Widget>)->gtk::Box {
    let line=gtk::Box::new(Horizontal,10);
    let label=gtk::Label::new(Some(text));
    label.set_width_chars(19);
    label.set_xalign(0.);
    line.append(&label);
    widget.set_hexpand(true);
    line.append(widget);
    parent.append(&line);
    line
}
fn tick(parent:&gtk::Box,text:&str,active:bool)->gtk::CheckButton {
    let b=gtk::CheckButton::with_label(text);
    b.set_active(active);
    parent.append(&b);
    b
}
fn choice(parent:&gtk::Box,text:&str,values:&[&str],v:u32)->gtk::DropDown {
    let b=gtk::DropDown::from_strings(values);
    b.set_selected(v.min(values.len() as u32-1));
    row(parent,text,&b);
    b
}
fn seconds(parent:&gtk::Box,text:&str,v:u32)->gtk::SpinButton {
    let b=gtk::SpinButton::with_range(0.,3600.,1.);
    b.set_value(v as f64);
    row(parent,text,&b);
    b
}
fn page(book:&gtk::Notebook,text:&str)->gtk::Box {
    let content=padded(Vertical,10,16);
    let scroll=gtk::ScrolledWindow::builder().child(&content).vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never).build();
    book.append_page(&scroll,Some(&gtk::Label::new(Some(text))));
    content
}
pub fn build(window:&gtk::Window,body:&gtk::Box,protocol:&gtk::DropDown,
    target:&gtk::Entry,port:&gtk::Entry,login:&gtk::Entry,jump:&gtk::Box,
    independent:&gtk::CheckButton,credentials:&gtk::Box,warning:&gtk::Label,
    previous:&Profile,quick:bool)->impl Fn(bool)->Result<Profile,String> {
    window.set_default_size(800,660);
    let book=gtk::Notebook::new();
    book.set_scrollable(true);
    body.append(&book);
    let details=page(&book,"Connection Details");
    let options=page(&book,"Protocol Options");
    let advanced=page(&book,"Advanced Parameters");
    let network=page(&book,"Network Settings");
    row(&details,"Method",protocol);
    details.append(warning);
    let host=row(&details,"Host / URL / command",target);
    port.set_width_chars(15);
    host.append(port);
    let title=gtk::Entry::new();
    title.set_text(&previous.title);
    title.set_placeholder_text(Some("Use connection name"));
    let caption=row(&details,"Tab title",&title);
    let auth=gtk::DropDown::from_strings(&["User / Password","Manual","Private key"]);
    auth.set_selected(previous.auth.min(2));
    let auth_line=row(&details,"Authentication",&auth);
    let user=row(&details,"User",login);
    details.append(credentials);
    let identity=gtk::Entry::new();
    identity.set_text(&previous.identity);
    identity.set_placeholder_text(Some("Absolute path to private key"));
    let key=row(&details,"Private key file",&identity);
    let browse=gtk::Button::with_label("Browse…");
    key.append(&browse);
    let parent=window.downgrade();
    let entry=identity.downgrade();
    browse.connect_clicked(move |_|{
        let Some(w)=parent.upgrade() else {return};
        let entry=entry.clone();
        gtk::FileDialog::builder().title("Select SSH private key").build()
            .open(Some(&w),None::<&gtk::gio::Cancellable>,move |result|{
                if let (Ok(file),Some(e))=(result,entry.upgrade()) {
                    if let Some(path)=file.path().and_then(|p|p.into_os_string().into_string().ok()) {
                        e.set_text(&path);
                    }
                }
            });
    });
    let pass=gtk::Label::new(Some("Unlock encrypted keys through OpenSSH or your SSH agent."));
    details.append(&pass);
    let exclusive=tick(&details,"Use only the selected authentication method",previous.exclusive);
    let ssh=gtk::Box::new(Vertical,8);
    options.append(&ssh);
    let start=gtk::Entry::new();
    start.set_text(&previous.ssh_start);
    start.set_placeholder_text(Some("Optional remote command · no passwords"));
    row(&ssh,"On login",&start);
    let hint=gtk::Label::new(Some("You will be asked before running this on the SSH server. Saved as plain text."));
    hint.set_wrap(true);
    ssh.append(&hint);
    let compression=tick(&ssh,"SSH compression",previous.compression);
    let x11=tick(&ssh,"Forward X11",previous.x11);
    let agent=tick(&ssh,"Forward SSH agent (trusted hosts only)",previous.agent);
    let extra=gtk::Entry::new();
    extra.set_text(&previous.ssh_extra);
    extra.set_placeholder_text(Some("Example -o KexAlgorithms=+diffie-hellman-group14-sha1 -v"));
    row(&ssh,"Other options",&extra);
    let hint=gtk::Label::new(Some("Options of the ssh command. They also apply to SFTP and monitoring. OpenSSH checks them when you save. Never enter passwords here."));
    hint.set_wrap(true);
    hint.set_xalign(0.);
    ssh.append(&hint);
    let highlight=choice(&ssh,"Highlighting",&["Use toolbar setting","ChromaTerm","Native Rust","Off"],previous.highlight);
    let desktop=gtk::Box::new(Vertical,8);
    options.append(&desktop);
    let clients:Vec<String>=crate::rdp::CLIENTS.iter().enumerate().map(|(i,name)|{
        if crate::rdp::client(i as u32).is_some() {(*name).to_owned()} else {format!("{name} (not installed)")}
    }).collect();
    let client=choice(&desktop,"FreeRDP client",&clients.iter().map(String::as_str).collect::<Vec<_>>(),previous.client);
    let display=choice(&desktop,"Window size",&["Client default","Full screen","1280 × 720","1920 × 1080","Multiple monitors","Width × height","Screen percentage","Embed in tab"],previous.display.saturating_sub(1));
    let clipboard=tick(&desktop,"Enable shared clipboard",previous.clipboard);
    let external_only={
        let client=client.clone();

        move |d:&gtk::DropDown| {
            client.set_sensitive(d.selected()!=7);

        }
    };
    external_only(&display);
    display.connect_selected_notify(external_only);
    let sound=tick(&desktop,"Play remote sound locally",previous.sound);
    let admin=tick(&desktop,"Attach to console (administrative session)",previous.admin);
    let read_options=rdp_controls(&desktop,previous,login,protocol.selected()==1,&display);
    let startup=tick(&advanced,"Launch at startup",previous.startup);
    startup.set_visible(!quick);
    let retry=tick(&advanced,"Retry once after failure while this terminal has focus",previous.retry);
    retry.set_tooltip_text(Some("Tries again 5 seconds after a lost connection. Signing out does not count. After a retry, the session must last 5 minutes to get another one."));
    network.append(jump);
    let logging=page(&book,"Logging");
    let modes=["Use global setting","Always on","Always off"];
    let log_mode=choice(&logging,"Session output",&modes,previous.log_mode);
    let history_mode=choice(&logging,"Command history",&modes,previous.history_mode);
    let tip=gtk::Label::new(Some("Output can contain secrets. To exclude this connection, set both options to Always off."));
    tip.set_wrap(true);logging.append(&tip);
    let monitor_page=page(&book,"Monitoring");
    let monitor=tick(&monitor_page,"Show remote monitoring below the terminal",!previous.monitor_disabled);
    let help=gtk::Label::new(None);
    help.set_xalign(0.);
    help.set_wrap(true);
    help.set_max_width_chars(75);
    monitor_page.append(&help);
    let ssh_user=gtk::Entry::new();
    ssh_user.set_text(&previous.monitor_user);
    let user_line=row(&monitor_page,"SSH monitor user",&ssh_user);
    let interval=gtk::SpinButton::with_range(2.,120.,1.);
    interval.set_value(previous.monitor_interval() as f64);
    row(&monitor_page,"Refresh (seconds)",&interval);
    let network_mode=choice(&monitor_page,"Network traffic",&["Automatic · default route","Physical interfaces","Specific interface","All except loopback","SSH route"],previous.network_mode);
    let interface=gtk::Entry::new();
    interface.set_placeholder_text(Some("eth0, bond0 or another interface name"));
    interface.set_text(&previous.network_interface);
    let line=row(&monitor_page,"Interface name",&interface);
    line.set_visible(network_mode.selected()==2);
    network_mode.connect_selected_notify(move |d|line.set_visible(d.selected()==2));
    let mut metrics=Vec::new();
    for (i,name) in ["CPU usage","Memory usage","Network receive and send rates","Uptime","Logged-in users","Local filesystem usage"].iter().enumerate() {
        metrics.push(tick(&monitor_page,name,previous.monitor_metrics() & (1u32<<i)!=0));
    }
    let tunnel_page=page(&book,"SSH Tunnels");
    let read_tunnels=tunnels(&tunnel_page,previous);
    let net=gtk::Box::new(Vertical,8);
    network.append(&net);
    net.append(independent);
    let timeout=seconds(&net,"Timeout (seconds)",previous.timeout);
    let alive=seconds(&net,"Keepalive (seconds)",previous.alive);
    net.append(&gtk::Label::new(Some("Zero uses the global SSH and SFTP settings. Other values apply to both.")));
    let credentials=credentials.clone();
    let exclusive_view=exclusive.clone();
    let refresh=move |mode:u32,a:&gtk::DropDown| {
        let method=a.selected();
        credentials.set_visible(!quick && mode<2 && method==0);
        key.set_visible(mode==0 && method==2);
        pass.set_visible(mode==0 && method==2);
        exclusive_view.set_visible(mode==0 && method!=1);
    };
    let refresh=std::rc::Rc::new(refresh);
    let local_mode=protocol.downgrade();
    let proto=protocol.downgrade();
    let update=refresh.clone();
    auth.connect_selected_notify(move |a|if let Some(p)=proto.upgrade(){update(p.selected(),a);});
    let selector=auth.clone();
    let login=login.clone();
    let book=book.downgrade();
    let change=move |p:&gtk::DropDown|{
        let Some(book)=book.upgrade() else {return};
        let m=p.selected();
        let rdp=m==1;
        if rdp && selector.selected()==2 {selector.set_selected(0);}
        let model=if rdp {gtk::StringList::new(&["User / Password","Manual"])}
                  else {gtk::StringList::new(&["User / Password","Manual","Private key"])};
        let selected=selector.selected();
        selector.set_model(Some(&model));
        selector.set_selected(selected);
        login.set_placeholder_text(Some(if rdp {"DOMAIN\\user or user@domain"} else {"Optional · inherit SSH configuration"}));
        for w in [&user,&caption,&auth_line] {w.set_visible(m<2);}
        host.set_visible(m!=3);
        ssh.set_visible(m==0);
        net.set_visible(m==0);
        desktop.set_visible(rdp);
        user_line.set_visible(rdp);
        help.set_text(if rdp {
            "Leave the SSH user blank to skip monitoring for this desktop. Requires Linux and SSH access on the RDP host via the same jumps. Uses the SSH user and keys or agent, never the Windows password. Windows performance counters are unavailable."
        } else {
            "Linux via SSH. Manual logins share this pane’s connection. Fully saved routes use a separate login. Hover over the strip for the full readings."
        });
        for i in 1..7 {
            if let Some(child)=book.nth_page(Some(i)) {child.set_visible(match i {4=>m==0 || m==3,6=>m==0,_=>m<2});}
        }
        refresh(m,&selector);
    };
    change(protocol);
    protocol.connect_selected_notify(change);
    move |rdp| {
        let method=auth.selected();
        let log_mode=log_mode.selected();let history_mode=history_mode.selected();
        if local_mode.upgrade().is_some_and(|p|p.selected()==3) {return Ok(Profile{log_mode,history_mode,..Profile::default()});}
        let path=if method==2 {identity.text().trim().to_owned()} else {String::new()};
        if method==2 && (!std::path::Path::new(&path).is_absolute() || !std::path::Path::new(&path).is_file()
            || path.contains([',','\n','\r','%'])) {
            return Err("Choose an existing absolute key path without commas or percent signs.".into());
        }
        let enabled=monitor.is_active();
        let mask=metrics.iter().enumerate().fold(0u32,|bits,(i,w)|if w.is_active(){bits|(1u32<<i)}else{bits});
        if enabled && mask==0 {return Err("Select one or more monitoring metrics.".into());}
        let monitor_user=ssh_user.text().trim().to_owned();
        if enabled && rdp && !monitor_user.is_empty() && crate::session::Remote::parse(&format!("{monitor_user}@host"),"").is_err() {
            return Err("Enter the Linux SSH user on the Monitoring tab.".into());
        }
        let ssh_start=if rdp {String::new()} else {start.text().trim().to_owned()};
        if ssh_start.len()>4096 || ssh_start.chars().any(char::is_control) {return Err("Check the SSH startup command.".into());}
        let network_interface=interface.text().trim().to_owned();
        if network_mode.selected()==2 && !Profile::interface_ok(&network_interface){
            return Err("Enter a single Linux interface name, for example enp3s0.".into());
        }
        let (tunnels,tunnel_only)=if rdp {Default::default()} else {read_tunnels()};
        let ssh_extra=if rdp {String::new()} else {extra.text().trim().to_owned()};
        let profile=Profile{ssh_extra,tunnels,tunnel_only,network_mode:network_mode.selected(),network_interface,ssh_start,web_private:false,log_mode,history_mode,monitor_disabled:!enabled,monitor_user,metrics:mask,interval:interval.value_as_int() as u32,
            hop_keys:Default::default(),title:title.text().trim().to_owned(),auth:method,identity:path,
            exclusive:!rdp && method!=1 && exclusive.is_active(),
            compression:compression.is_active(),x11:x11.is_active(),agent:agent.is_active(),
            startup:!quick && startup.is_active(),retry:retry.is_active(),display:display_id(display.selected()),
            rdp_options:if rdp {read_options()?} else {Default::default()},
            clipboard:clipboard.is_active(),sound:sound.is_active(),admin:admin.is_active(),
            client:client.selected(),highlight:highlight.selected(),
            timeout:timeout.value_as_int() as u32,alive:alive.value_as_int() as u32};
        crate::ssh_options::check(&profile)?;
        Ok(profile)
    }
}

const KINDS:[&str;3]=["L","R","D"];

fn tunnels(parent:&gtk::Box,previous:&Profile)->impl Fn()->(Vec<crate::ssh_options::Tunnel>,bool) {
    use std::{cell::RefCell,rc::Rc};
    let help=gtk::Label::new(Some("The tunnels are open while the connection is open.\n\n\
        • Local: a port on this computer leads to a host that the server can reach.\n\
        • Remote: a port on the server leads to a host that this computer can reach.\n\
        • SOCKS proxy: programs on this computer reach the network through the server."));
    help.set_xalign(0.);
    help.set_wrap(true);
    help.set_max_width_chars(75);
    parent.append(&help);
    let list=gtk::Box::new(Vertical,6);
    parent.append(&list);
    let add=gtk::Button::with_label("+ Add tunnel");
    add.set_halign(gtk::Align::Start);
    parent.append(&add);
    let only=tick(parent,"Tunnels only · do not open a shell",previous.tunnel_only);
    only.set_tooltip_text(Some("The terminal stays empty after the login. Close the tab to close the tunnels."));
    let rows=Rc::new(RefCell::new(Vec::new()));
    let all=rows.clone();
    let append=move |t:&crate::ssh_options::Tunnel| {
        let line=gtk::Box::new(Horizontal,6);
        let kind=gtk::DropDown::from_strings(&["Local","Remote","SOCKS proxy"]);
        kind.set_selected(KINDS.iter().position(|k|*k==t.kind).unwrap_or(0) as u32);
        let listen=gtk::Entry::builder().placeholder_text("Port, such as 8080").width_chars(18).build();
        listen.set_tooltip_text(Some("The port to listen on. Only this machine can use it. To open it for others, write address:port, such as 0.0.0.0:8080."));
        listen.set_text(&t.listen);
        let arrow=gtk::Label::new(Some("→"));
        let to=gtk::Entry::builder().placeholder_text("host:port, such as localhost:5432").hexpand(true).build();
        to.set_text(&t.to);
        let remove=gtk::Button::with_label("Remove");
        remove.set_halign(gtk::Align::End);
        line.append(&kind);line.append(&listen);line.append(&arrow);line.append(&to);line.append(&remove);
        list.append(&line);
        let (dest,sign)=(to.clone(),arrow);
        let show=move |d:&gtk::DropDown| {
            let proxy=d.selected()==2;
            dest.set_opacity(if proxy {0.} else {1.});
            dest.set_sensitive(!proxy);
            sign.set_opacity(if proxy {0.} else {1.});
        };
        show(&kind);
        kind.connect_selected_notify(show);
        let weak=line.downgrade();
        remove.connect_clicked(move |_|if let Some(row)=weak.upgrade(){row.set_visible(false);});
        all.borrow_mut().push((line,kind,listen,to));
    };
    for t in &previous.tunnels {append(t);}
    add.connect_clicked(move |_|append(&Default::default()));
    move || {
        let tunnels=rows.borrow().iter().filter(|(line,..)|line.property::<bool>("visible")).filter_map(|(_,kind,listen,to)|{
            let kind=KINDS[kind.selected().min(2) as usize];
            let to=if kind=="D" {String::new()} else {to.text().trim().to_owned()};
            let listen=listen.text().trim().to_owned();
            // An empty row is not a mistake.
            (!listen.is_empty() || !to.is_empty()).then(||crate::ssh_options::Tunnel{kind:kind.into(),listen,to})
        }).collect();
        (tunnels,only.is_active())
    }
}

fn display_id(index:u32)->u32 {if index==0 {0} else {index+1}}

fn rdp_controls(parent:&gtk::Box, previous:&Profile, login:&gtk::Entry, is_rdp:bool, display:&gtk::DropDown)
    -> impl Fn()->Result<crate::rdp_options::Options,&'static str>
{
    use std::{cell::RefCell,rc::Rc};
    let p=&previous.rdp_options;
    if p.review {
        let notice=gtk::Label::new(Some("Imported settings need review. Check security and shared folders before saving."));
        notice.set_wrap(true);
        notice.add_css_class("warning");
        parent.append(&notice);
    }
    let section=|name:&str| {
        parent.append(&gtk::Separator::new(Horizontal));
        let label=gtk::Label::new(Some(name));
        label.add_css_class("heading");
        label.set_xalign(0.);
        parent.append(&label);
    };
    let pair=|| {let line=gtk::Box::new(Horizontal,18);parent.append(&line);line};
    let field=|label:&str,initial:&str,hint:&str| {
        let entry=gtk::Entry::new();
        entry.set_text(initial);
        entry.set_placeholder_text(Some(hint));
        row(parent,label,&entry);
        entry
    };
    let spin=|line:&gtk::Box,min:u32,max:u32,v:u32,default:u32| {
        let input=gtk::SpinButton::with_range(min as f64,max as f64,1.);
        input.set_value((if v==0 {default} else {v}) as f64);
        line.append(&input);
        input
    };
    let sizes=pair();
    sizes.append(&gtk::Label::new(Some("Width × height")));
    let width=spin(&sizes,200,8192,p.width,1280);
    let height=spin(&sizes,200,8192,p.height,720);
    let scale=pair();
    scale.append(&gtk::Label::new(Some("Screen percentage")));
    let percent=spin(&scale,10,100,p.percent,99);
    let hint=gtk::Label::new(Some("Native FreeRDP · Width and height set the initial size. Dynamic resolution follows the tab when supported. Shared clipboard copies text and pictures in both directions. For files, use a shared folder below."));
    hint.set_wrap(true);
    hint.set_xalign(0.);
    parent.append(&hint);
    let dynamic=tick(parent,"Enable dynamic resolution",p.dynamic || previous.display==1);

    let show=move |d:&gtk::DropDown| {

        hint.set_visible(d.selected()==7);
        sizes.set_visible(matches!(d.selected(),5|7));
        scale.set_visible(d.selected()==6);
    };
    show(display);
    display.connect_selected_notify(show);
    let bpp=choice(parent,"Colour depth (BPP)",&["Client default","8","15","16","24","32"],
        [0,8,15,16,24,32].iter().position(|v|*v==p.bpp).unwrap_or(0) as u32);
    let tri=|name:&str,value:Option<bool>|choice(parent,name,&["Client default","On","Off"],
        match value {None=>0,Some(true)=>1,Some(false)=>2});
    let compression=tri("Compression",p.compress);
    let fonts=tri("Font smoothing",p.fonts);
    let line=pair();
    let no_grab=tick(&line,"Do not grab keyboard",p.no_grab);
    no_grab.set_tooltip_text(Some("Alt+Tab, the Super key and the shortcuts of TermForge then stay on this computer. Without this, the remote desktop gets them while it has the focus."));
    let line=pair();
    let rfx=tick(&line,"RemoteFX",p.rfx);
    let nsc=tick(&line,"NSCodec",p.nsc);
    let layout=field("Keyboard layout",&p.layout,"Client default, name or ID such as 0x00000409");
    let domain=field("Windows domain","","Optional with a plain username");
    if is_rdp {
        let user=login.text();
        if let Some((d,u))=user.split_once('\\') {domain.set_text(d);login.set_text(u);}
    }
    section("Security");
    let warning=gtk::Label::new(Some("Changing verification, authentication or TLS settings can expose credentials. Keep client defaults unless required by a trusted server."));
    warning.set_wrap(true);
    warning.set_max_width_chars(72);
    warning.set_xalign(0.);
    parent.append(&warning);
    let line=pair();
    let ignore_cert=tick(&line,"Ignore server certificate verification",p.ignore_cert);
    let no_auth=tick(&line,"No authentication",p.no_auth);
    let line=pair();
    let no_rdp=tick(&line,"Disable RDP security",p.no_rdp);
    let no_tls=tick(&line,"Disable TLS",p.no_tls);
    let no_nla=tick(&line,"Disable NLA",p.no_nla);
    let tls=choice(parent,"TLS security level",&["Client default","0","1","2","3","4","5"],p.tls.map(|n|n.min(5)+1).unwrap_or(0));
    section("Session");
    let shell=field("Startup shell",&p.shell,"Remote shell or application path");
    let extra=field("Other options",&p.extra,"Example /sec:tls /network:lan");
    let help=gtk::Label::new(Some("Supported groups include /sec, /network, /gdi, /gfx and /smart-sizing. The user guide has the full list. Never enter passwords here."));
    help.set_xalign(0.);
    help.set_wrap(true);
    help.set_max_width_chars(72);
    parent.append(&help);
    section("Disk redirects");
    let hint=gtk::Label::new(Some("The remote desktop can read and modify files in each shared local folder."));
    hint.set_xalign(0.);
    parent.append(&hint);
    let drives=gtk::Box::new(Vertical,6);
    parent.append(&drives);
    let add=gtk::Button::with_label("+ Add shared folder");
    parent.append(&add);
    let rows=Rc::new(RefCell::new(Vec::new()));
    let list=rows.clone();
    let append=move |name:&str,path:&str| {
        let line=gtk::Box::new(Horizontal,6);
        let share=gtk::Entry::builder().placeholder_text("Share name").build();
        share.set_text(name);
        let folder=gtk::Entry::builder().placeholder_text("/absolute/local/folder").hexpand(true).build();
        folder.set_text(path);
        let remove=gtk::Button::with_label("Remove");
        let browse=gtk::Button::with_label("Browse…");
        let target=folder.downgrade();
        browse.connect_clicked(move |b| {
            let Some(win)=b.root().and_then(|w|w.downcast::<gtk::Window>().ok()) else {return};
            let dest=target.clone();
            gtk::FileDialog::builder().title("Share a local folder with the remote desktop").build()
                .select_folder(Some(&win),None::<&gtk::gio::Cancellable>,move |result|{
                    if let (Some(entry),Some(path))=(dest.upgrade(),result.ok().and_then(|f|f.path())) {
                        if let Some(s)=path.to_str(){entry.set_text(s);}
                    }
                });
        });
        line.append(&share);line.append(&folder);line.append(&browse);line.append(&remove);
        drives.append(&line);
        let weak=line.downgrade();
        remove.connect_clicked(move |_|if let Some(row)=weak.upgrade(){row.set_visible(false);});
        list.borrow_mut().push((line,share,folder));
    };
    for (name,path) in &p.drives {append(name,path);}
    add.connect_clicked(move |_|append("",""));
    let tri_value=|d:&gtk::DropDown|match d.selected(){1=>Some(true),2=>Some(false),_=>None};
    let display=display.clone();
    move || {
        let drives=rows.borrow().iter().filter(|(line,_,_)|line.property::<bool>("visible"))
            .map(|(_,n,p)|(n.text().trim().to_owned(),p.text().trim().to_owned())).collect();
        let o=crate::rdp_options::Options {
            bpp:[0,8,15,16,24,32][bpp.selected() as usize], width:width.value_as_int() as u32,
            height:height.value_as_int() as u32,percent:percent.value_as_int() as u32,
            dynamic:dynamic.is_active(),compress:tri_value(&compression),fonts:tri_value(&fonts),
            no_grab:no_grab.is_active(),slow:false,rfx:rfx.is_active(),nsc:nsc.is_active(),
            ignore_cert:ignore_cert.is_active(),no_auth:no_auth.is_active(),no_rdp:no_rdp.is_active(),
            no_tls:no_tls.is_active(),no_nla:no_nla.is_active(),tls:tls.selected().checked_sub(1),
            layout:layout.text().trim().to_owned(),shell:shell.text().trim().to_owned(),
            extra:extra.text().trim().to_owned(),drives,domain:domain.text().trim().to_owned(),explicit_clipboard:true,review:false,
        };
        o.flags(display_id(display.selected()))?;
        Ok(o)
    }
}
