use crate::{files,prefs::Desktop,session::{Profile,Remote}};
use gtk::{gio,glib,prelude::*,Orientation::{Horizontal,Vertical}};
use std::{io::Write,path::PathBuf,process::{Command,Stdio},rc::Rc};

#[derive(serde::Deserialize)]
struct Preview {
    token:String, lines:Vec<(String,bool)>, settings:Vec<String>, count:usize,
    checks:Vec<(String,Option<u16>,Option<String>,String,String)>,
}
#[derive(serde::Deserialize)]
struct Summary { backup:String, added:usize, skipped:usize, unclear:usize }

fn invoke<T:serde::de::DeserializeOwned>(source:PathBuf,request:String)->Result<T,String>{
    let db=glib::user_data_dir().join("termforge").join("connections.sqlite3");
    let mut child=Command::new("/usr/bin/python3")
        .args(["-I","-c",include_str!("restore.py")]).arg(db).arg(source)
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
        .spawn().map_err(|_|"Python 3 is required for importing backups.")?;
    let sent=child.stdin.take().ok_or("Missing input pipe")?.write_all(request.as_bytes());
    let out=child.wait_with_output().map_err(|_|"Import did not finish.")?;
    if sent.is_err() || out.stdout.is_empty(){return Err("Could not read the backup. Check Python 3 and SQLite support.".into());}
    if !out.status.success(){return Err(String::from_utf8_lossy(&out.stdout).trim().to_owned());}
    serde_json::from_slice(&out.stdout).map_err(|_|"Invalid backup response.".into())
}

fn inspect(source:PathBuf)->Result<Preview,String>{
    let data:Preview=invoke(source,"null".into())?;
    for (target,port,user,jump,json) in &data.checks {
        let _profile=Profile::decode(json).map_err(|_|"Unsupported session settings in backup.")?;
        let port=port.map(|p|p.to_string()).unwrap_or_default();
        let mut r=if target.starts_with("smb://") {
            if user.is_some() || !jump.is_empty() || !port.is_empty(){return Err("Invalid SMB profile.".into());}
            crate::smb::profile(target)?
        } else if let Some(host)=target.strip_prefix("vnc:") {
            if user.is_some() || !jump.is_empty(){return Err("Invalid VNC profile.".into());}
            crate::vnc::profile(host,&port)?
        } else if let Some(url)=target.strip_prefix("web:") {
            if user.is_some() || !jump.is_empty() || !port.is_empty(){return Err("Invalid website profile.".into());}
            crate::web::profile(url,_profile.web_private)?
        } else if target.starts_with("cmd:") || target=="local-shell:" {
            Remote::local_profile()
        } else if let Some(user)=user {
            crate::rdp::parse(target,&port,user)?
        } else { Remote::parse(target,&port)? };
        r.set_jump(jump)?;
    }
    Ok(data)
}

fn note(message:&str)->gtk::Label {
    let l=gtk::Label::new(Some(message));
    l.set_wrap(true);
    l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    l.set_xalign(0.);
    l.set_max_width_chars(90);
    l
}

pub fn choose(desktop:&Rc<Desktop>,parent:&gtk::ApplicationWindow) {
    let d=desktop.clone();
    gtk::FileDialog::builder().title("Choose a TermForge SQLite export").build()
        .open(Some(parent),None::<&gio::Cancellable>,move |result|{
            let Ok(file)=result else {return};
            let Some(source)=file.path() else {d.ui.note.set_text("Choose a local SQLite file.");return};
            let Some(parent)=d.ui.window.upgrade() else {return};
            let w=gtk::Window::builder().title("Import TermForge backup").transient_for(&parent)
                .modal(true).destroy_with_parent(true).default_width(740).default_height(530).build();
            crate::icons::window(&w);
            let body=crate::padded(Vertical,10,16);
            w.set_child(Some(&body));
            let status=note("Checking the selected database…");
            body.append(&status);
            let cancel=gtk::Button::with_label("Cancel");
            body.append(&cancel);
            crate::escape_cancels(&w,&cancel);
            let weak=w.downgrade();
            cancel.connect_clicked(move |_|if let Some(w)=weak.upgrade(){w.close();});
            w.present();
            let path=source.clone();
            files::worker(move ||inspect(path),move |result|{
                if !w.is_visible(){return;}
                match result {
                    Err(e)=>status.set_text(&e),
                    Ok(data)=>{
                        body.remove(&cancel);
                        body.remove(&status);
                        preview(w,body,status,cancel,d,source,data);
                    }
                }
            });
        });
}

fn preview(w:gtk::Window,body:gtk::Box,status:gtk::Label,cancel:gtk::Button,
           desktop:Rc<Desktop>,source:PathBuf,data:Preview) {
    let title=note(&source.display().to_string());
    title.add_css_class("heading");
    body.append(&title);
    body.append(&note("Only import trusted files. Imported sessions start manually. Wallet passwords are excluded. Settings overwrite the listed values only."));
    let options=gtk::Box::new(Horizontal,12);
    let sessions=gtk::CheckButton::with_label(&format!("Sessions ({}) and folders",data.checks.len()));
    let settings=gtk::CheckButton::with_label(&format!("Settings ({})",data.settings.len()));
    for (b,available) in [(&sessions,!data.lines.is_empty()),(&settings,!data.settings.is_empty())] {
        b.set_sensitive(available); b.set_active(available); options.append(b);
    }
    body.append(&options);
    let mode=gtk::DropDown::from_strings(&["Merge · keep existing matches","Replace the entire saved connection tree"]);
    body.append(&mode);
    let confirm=gtk::CheckButton::with_label(&format!("Remove all {} existing connections and folders. Saved passwords may become unlinked.",data.count));
    body.append(&confirm);
    let view=gtk::TextView::builder().editable(false).cursor_visible(false)
        .left_margin(10).right_margin(10).top_margin(8).bottom_margin(8).build();
    body.append(&gtk::ScrolledWindow::builder().vexpand(true).child(&view).build());
    body.append(&status);
    let actions=gtk::Box::new(Horizontal,8);
    actions.set_halign(gtk::Align::End);
    let apply=gtk::Button::with_label("Back up and import");
    apply.add_css_class("suggested-action");
    actions.append(&cancel);actions.append(&apply);body.append(&actions);
    let duplicates=data.lines.iter().filter(|(_,dup)|*dup).count();
    let token=data.token;
    let update={
        let (s,g,m,c)=(sessions.downgrade(),settings.downgrade(),mode.downgrade(),confirm.downgrade());
        let (a,status)=(apply.downgrade(),status.clone());
        Rc::new(move ||{
            let (Some(s),Some(g),Some(m),Some(c),Some(a))=(s.upgrade(),g.upgrade(),m.upgrade(),c.upgrade(),a.upgrade()) else{return};
            let replace=s.is_active() && m.selected()==1;
            m.set_sensitive(s.is_active());
            c.set_visible(replace);
            if !replace && c.is_active(){c.set_active(false);}
            let mut rows=Vec::new();
            if s.is_active(){
                for (line,dup) in &data.lines {
                    rows.push(format!("{}   {line}",if *dup && !replace {"Keep existing"} else {"Import"}));
                }
            }
            if g.is_active(){rows.extend(data.settings.iter().cloned());}
            view.buffer().set_text(&rows.join("\n"));
            a.set_sensitive(!rows.is_empty() && (!replace || c.is_active()));
            if rows.is_empty(){status.set_text("Select a category with data to import.");}
            else if replace {status.set_text("Replacement removes all existing sessions and folders after a verified backup.");}
            else if s.is_active(){status.set_text(&format!("{duplicates} matching sessions or folders will be kept. A backup will be created before import."));}
            else {status.set_text("Only settings will change. A backup will be created first.");}
        })
    };
    for b in [&sessions,&settings,&confirm] {let u=update.clone();b.connect_toggled(move |_|u());}
    let u=update.clone();
    mode.connect_selected_notify(move |_|u());
    update();
    let weak=w.downgrade();
    let button=apply.downgrade();
    apply.connect_clicked(move |_|{
        let Some(w)=weak.upgrade() else {return};
        let restore_settings=settings.is_active();
        let replace=sessions.is_active() && mode.selected()==1;
        let request=serde_json::json!({"token":&token,"sessions":sessions.is_active(),"settings":restore_settings,
            "replace":replace,"confirmed":confirm.is_active()}).to_string();
        let (source,d,status,cancel,button)=(source.clone(),desktop.clone(),status.clone(),cancel.clone(),button.clone());
        w.set_sensitive(false);w.set_deletable(false);
        status.set_text("Verifying backup and importing…");
        files::worker(move ||invoke::<Summary>(source,request),move |result|{
            w.set_sensitive(true);w.set_deletable(true);
            match result {
                Err(e)=>status.set_text(&e),
                Ok(done)=>{
                    let ui=&d.ui;
                    if replace {ui.history.borrow_mut().clear();}
                    if restore_settings {d.reload_import();}
                    ui.search.set_text("");
                    ui.tree.set_active(true);
                    ui.refresh(None);
                    let message=format!("Imported {} sessions · {} skipped. {}Backup saved to {}",done.added,done.skipped,
                        if restore_settings {"Settings imported. Restart for startup options. "} else {""},done.backup);
                    // Several connections looked the same and none had the same settings.
                    let message=if done.unclear==0 {message} else {
                        format!("{message}\n{} cluster members were left out, because several saved connections match. Add them in Clusters.",done.unclear)
                    };
                    ui.note.set_text(&message);
                    let result=crate::padded(Vertical,14,18);
                    result.append(&note(&message));
                    if let Some(b)=button.upgrade(){b.set_sensitive(false);}
                    cancel.unparent();
                    cancel.set_label("Close");
                    result.append(&cancel);
                    w.set_child(Some(&result));
                }
            }
        });
    });
}
