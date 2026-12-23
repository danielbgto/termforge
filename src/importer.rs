use crate::{files,padded,Ui};
use gtk::{gio,glib,prelude::*,Orientation::{Horizontal,Vertical}};
use std::{cell::Cell,io::Write,path::PathBuf,process::{Command,Stdio},rc::Rc};

fn digest(text:&str)->String {
    use sha2::{Digest,Sha256};
    format!("{:x}",Sha256::digest(text.as_bytes()))
}

fn explain(box_:&gtk::Box,text:&str,heading:bool) {
    let l=gtk::Label::new(Some(text));
    l.set_wrap(true);
    l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    l.set_xalign(0.);
    if heading {l.add_css_class("heading");l.set_margin_top(6);}
    box_.append(&l);
}
fn input(box_:&gtk::Box,title:&str,hint:&str)->gtk::Entry {
    let row=gtk::Box::new(Horizontal,8);
    let label=gtk::Label::new(Some(title));
    label.set_width_chars(27);
    label.set_max_width_chars(33);
    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
    label.set_tooltip_text(Some(title));
    label.set_xalign(0.);
    row.append(&label);
    let entry=gtk::Entry::builder().hexpand(true).placeholder_text(hint).build();
    row.append(&entry);
    box_.append(&row);
    entry
}

fn setup(ui:Rc<Ui>,source:PathBuf,raw:String) {
    let Some(parent)=ui.window.upgrade() else {return};
    let Ok(serde_json::Value::Object(records))=serde_json::from_str(&raw) else {
        ui.note.set_text("Cannot read bookmark fields.");return;
    };
    let hash=digest(&raw);
    let win=gtk::Window::builder().title("MobaXterm import settings").modal(true)
        .transient_for(&parent).destroy_with_parent(true).default_width(790).default_height(620).build();
    let outer=padded(Vertical,10,16);
    win.set_child(Some(&outer));
    let body=padded(Vertical,7,10);
    outer.append(&gtk::ScrolledWindow::builder().child(&body).vexpand(true)
        .hscrollbar_policy(gtk::PolicyType::Never).build());
    explain(&body,"Default usernames for this import",true);
    explain(&body,"Only empty fields are filled. Leave a field blank to keep the client default. Enter usernames only.",false);
    let ssh=input(&body,"SSH destination","user");
    let rdp=input(&body,"Remote desktop",r"DOMAIN\User or user@example.org");
    let jump=input(&body,"SSH jump hosts",r"user or DOMAIN\User");
    let mut counts=std::collections::BTreeMap::new();
    for row in records.values() {
        let user=row["user"].as_str().unwrap_or("");
        if row["method"]=="RDP" && user.starts_with('[') && user.ends_with(']') {
            *counts.entry(user.to_string()).or_insert(0usize)+=1;
        }
    }
    let mut mappings=Vec::new();
    if !counts.is_empty() {
        explain(&body,"RDP credential labels",true);
        explain(&body,"Enter the Windows account for each label. Blank mappings use manual login, even if an RDP default is set.",false);
        for (label,n) in counts {
            let entry=input(&body,&format!("{label}  × {n}"),r"DOMAIN\User or leave blank");
            mappings.push((label,entry));
        }
    }
    let mut checks=Vec::new();
    for (id,row) in &records {
        let Some(command)=row["remote command"].as_str() else {continue};
        if checks.is_empty() {
            explain(&body,"SSH startup commands",true);
            explain(&body,"Tick only commands you trust. Selected commands are stored as plain text with imported profiles. Never save passwords here. TermForge will ask again before running each command.",false);
        }
        let block=gtk::Box::new(Vertical,2);
        let b=gtk::CheckButton::with_label(&format!("{}  ·  {}",row["name"].as_str().unwrap_or("SSH"),row["ip"].as_str().unwrap_or("")));
        block.append(&b);
        explain(&block,&format!("{command:?}"),false);
        if command.len()>4096 || command.chars().any(char::is_control) {b.set_sensitive(false);}
        body.append(&block);
        checks.push((id.clone(),b));
    }
    let msg=gtk::Label::new(None);
    msg.set_wrap(true);
    outer.append(&msg);
    let buttons=gtk::Box::new(Horizontal,8);
    buttons.set_halign(gtk::Align::End);
    let cancel=gtk::Button::with_label("Cancel");
    let next=gtk::Button::with_label("Preview sessions");
    next.add_css_class("suggested-action");
    buttons.append(&cancel);buttons.append(&next);outer.append(&buttons);
    crate::escape_cancels(&win,&cancel);
    let weak=win.downgrade();
    cancel.connect_clicked(move |_|if let Some(w)=weak.upgrade(){w.close();});
    let weak=win.downgrade();
    next.connect_clicked(move |_|{
        let Some(w)=weak.upgrade() else {return};
        let labels:std::collections::BTreeMap<_,_>=mappings.iter().map(|(k,e)|(k.clone(),e.text().trim().to_owned())).collect();
        let commands:Vec<_>=checks.iter().filter(|(_,b)|b.is_active()).map(|(k,_)|k.clone()).collect();
        let options=serde_json::json!({"digest":hash,"ssh":ssh.text().to_string(),"rdp":rdp.text().to_string(),
            "jump":jump.text().to_string(),"labels":labels,"commands":commands});
        let (owner,path,src,options2,status)=(ui.clone(),source.clone(),source.clone(),options.clone(),msg.clone());
        w.set_sensitive(false);w.set_deletable(false);
        files::worker(move || invoke(path,None,"moba",options2),move |result| {
            w.set_sensitive(true);w.set_deletable(true);
            match result {
                Ok(data)=>{w.close();preview(&owner,src,&data,"moba",options);}
                Err(e)=>status.set_text(&e),
            }
        });
    });
    win.present();
}

fn invoke(source:PathBuf, selection:Option<String>,mode:&str,options:serde_json::Value) -> Result<String,String> {
    let db=glib::user_data_dir().join("termforge").join("connections.sqlite3");
    let action=if selection.is_some() {"import"} else {"preview"};
    let bookmarks=if mode=="moba" {
        let text=crate::moba::read(&source)?;
        if options["digest"]!=digest(&text) {return Err("Bookmarks changed. Reopen the import.".into());}
        let mut data:serde_json::Value=serde_json::from_str(&text).map_err(|_|"Invalid bookmarks")?;
        data["__tf_options"]=options;
        Some(data.to_string())
    } else {None};
    let mut child=Command::new("/usr/bin/python3")
        .args(["-I","-c",include_str!("asbru.py"),action])
        .arg(db).arg(source).arg(mode).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
        .spawn().map_err(|_|"Install python3 for session import.")?;
    if let Some(mut pipe)=child.stdin.take() {
        if let Some(json)=bookmarks {let _=writeln!(pipe,"{json}");}
        if let Some(ids)=selection {let _=pipe.write_all(ids.as_bytes());}
    }
    let out=child.wait_with_output().map_err(|_|"Could not finish import")?;
    let result=String::from_utf8(out.stdout).map_err(|_|"Export contains invalid text")?;
    if !out.status.success() {
        return Err(if result.trim().is_empty() {"Could not process the session export.".into()}
                   else {result.trim().to_owned()});
    }
    Ok(result)
}

// The status bar alone is easy to miss, and it can be hidden with the panel.
fn failed(ui:&Ui,title:&str,message:&str) {
    ui.note.set_text(message.lines().next().unwrap_or(title));
    let parent=ui.window.upgrade();
    gtk::AlertDialog::builder().message(title).detail(message.trim()).build().show(parent.as_ref());
}

pub fn choose(ui:&Rc<Ui>,parent:&gtk::ApplicationWindow,mode:&'static str) {
    if mode=="sshconfig" {
        // The helper finds the file OpenSSH itself reads.
        let (ui,source)=(ui.clone(),PathBuf::from("~/.ssh/config"));
        ui.note.set_text("Reading SSH config…");
        let path=source.clone();
        files::worker(move || invoke(path,None,"sshconfig",serde_json::Value::Null),move |result|match result {
            Ok(data)=>preview(&ui,source,&data,"sshconfig",serde_json::Value::Null),
            Err(message)=>failed(&ui,"SSH config was not imported",&message),
        });
        return;
    }
    let picker=gtk::FileDialog::builder().title(if mode=="moba" {"Choose .mxtsessions or MobaXterm.ini"} else {"Choose an Ásbrú YAML export"}).build();
    let owner=ui.clone();
    picker.open(Some(parent),None::<&gio::Cancellable>,move |result| {
        let Ok(file)=result else {return};
        let Some(source)=file.path() else {failed(&owner,"Nothing was imported","Choose a file on this computer.");return};
        let path=source.clone();
        let ui=owner.clone();
        owner.note.set_text("Reading session export…");
        if mode=="moba" {
            files::worker(move || crate::moba::read(&path),move |result|match result {
                Ok(raw)=>setup(ui,source,raw),
                Err(message)=>failed(&ui,"Nothing was imported",&message),
            });
            return;
        }
        files::worker(move || invoke(path,None,mode,serde_json::Value::Null),move |result| {
            match result {
                Ok(data)=>preview(&ui,source,&data,mode,serde_json::Value::Null),
                Err(message)=>failed(&ui,"Nothing was imported",&message),
            }
        });
    });
}

struct Row {
    button:gtk::CheckButton,
    depth:usize,
    index:usize,
    kind:String,
    correction:Option<(gtk::DropDown,[gtk::Entry;4])>,
}

fn preview(ui:&Rc<Ui>,source:PathBuf,data:&str,mode:&'static str,options:serde_json::Value) {
    let Some(parent)=ui.window.upgrade() else {return};
    ui.note.set_text("Review the import preview");
    let mut lines=data.lines();
    let Some(token)=lines.next().and_then(|line|line.strip_prefix("preview\t")) else {
        ui.note.set_text("Invalid import preview");return;
    };
    let token=token.to_string();
    let win=gtk::Window::builder().transient_for(&parent).modal(true).destroy_with_parent(true)
        .title(match mode {"moba"=>"Import MobaXterm bookmarks","sshconfig"=>"Import SSH config",_=>"Import Ásbrú connections"}).default_width(930).default_height(610).build();
    let body=padded(Vertical,10,16);
    win.set_child(Some(&body));
    let heading=gtk::Label::new(Some(&source.to_string_lossy()));
    heading.set_xalign(0.0);
    heading.set_ellipsize(gtk::pango::EllipsizeMode::Start);
    heading.add_css_class("heading");
    body.append(&heading);
    let note=gtk::Label::new(Some(match mode {
        "moba"=>"Verify SSH, RDP, direct VNC and website destinations. Check jump order from first to last. Tick repeated destinations individually to keep both names. URLs are saved in plain text. SMB shares open in Dolphin. Passwords and keys are excluded. Only individually approved SSH commands are saved. Review other routes manually.",
        "sshconfig"=>"Each connection opens its SSH alias, so your SSH config still decides the user, port, keys and jump hosts, also after later changes. Patterns such as Host * are rules, not hosts, and are not listed. Hosts already in the SSH config folder are not imported again.",
        "native"=>"FreeRDP options are imported. Check flagged sessions in F2. Generic commands are saved as plain text and reviewed on launch. Import only trusted, password-free commands. Use Enter details for unresolved sessions. Matching old shortcuts can be replaced. No passwords are copied.",
        _=>"Convert supported commands to SSH or RDP. FreeRDP options are imported. Check extracted fields individually. Expand Enter details to repair unresolved entries."
    }));
    note.set_wrap(true);
    note.set_xalign(0.0);
    body.append(&note);
    let actions=gtk::Box::new(Horizontal,6);
    body.append(&actions);
    let list=gtk::Box::new(Vertical,2);
    body.append(&gtk::ScrolledWindow::builder().child(&list).vexpand(true).has_frame(true)
        .hscrollbar_policy(gtk::PolicyType::Never).build());
    let mut rows=Vec::new();
    let mut skipped=0;
    let mut existing=0;
    let mut extracted=0;
    let mut filter_rows=Vec::new();
    for line in lines {
        let fields:Vec<_>=line.splitn(5,'\t').collect();
        if fields.len()!=5 {continue;}
        let (Ok(index),Ok(depth))=(fields[1].parse::<usize>(),fields[2].parse::<usize>()) else {continue};
        let kind=fields[0];
        if matches!(kind,"review"|"extracted"|"command") {extracted+=1;}
        let row=padded(Horizontal,8,3);
        row.set_margin_start(6+14*depth.min(18) as i32);
        row.set_margin_end(20);
        let button=gtk::CheckButton::new();
        button.set_active(matches!(kind,"host"|"folder"|"command"));
        if kind=="skip" {
            if fields[4]=="Existing name in TermForge" {existing+=1;} else {skipped+=1;}
        }
        let title=gtk::Label::new(Some(fields[3]));
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        title.set_hexpand(true);
        title.set_xalign(0.0);
        if kind=="folder" {title.add_css_class("heading");}
        if kind=="skip" {
            row.append(&gtk::Label::new(Some("–")));
            row.append(&title);
        } else {
            button.set_child(Some(&title));
            button.set_hexpand(true);
            row.append(&button);
        }
        let detail=gtk::Label::new(Some(fields[4]));
        detail.set_wrap(true);
        detail.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        detail.set_max_width_chars(82);
        detail.set_xalign(0.0);
        detail.set_selectable(true);
        if kind!="skip" && kind!="folder" {
            row.set_orientation(Vertical);
            row.set_spacing(1);
            detail.set_margin_start(28);
        }
        row.set_tooltip_text(Some(&format!("{} · {}",fields[3],fields[4])));
        row.append(&detail);
        let correction=if kind=="fix" {
            skipped+=1;
            let more=gtk::Expander::new(Some("Enter details…"));
            more.set_margin_start(28);
            let line=gtk::Box::new(Horizontal,6);
            let protocol=gtk::DropDown::from_strings(&["SSH","RDP","Generic Command","Web Browser","VNC (direct)"]);
            if fields[4].starts_with("RDP") {protocol.set_selected(1);}
            line.append(&protocol);
            let entries=["Destination host","Port","Login","SSH jumps, comma-separated"].map(|hint| {
                let entry=gtk::Entry::builder().placeholder_text(hint).hexpand(true).build();
                entry.set_width_chars(if hint=="Port" {5} else {14});
                entry.set_tooltip_text(Some(hint));
                line.append(&entry);
                entry
            });
            let inputs=entries.clone();
            let update=move |p:&gtk::DropDown| {
                let cmd=p.selected()==2;
                let web=p.selected()==3;
                for (i,e) in inputs.iter().enumerate().skip(1) {e.set_visible(!cmd && !web && (p.selected()!=4 || i==1));}
                inputs[0].set_placeholder_text(Some(if web {"https://dashboard.example.org"} else if cmd {"Full command line (no passwords)"} else {"Destination host"}));
            };
            if fields[4].starts_with("VNC") {protocol.set_selected(4);}
            if fields[4].starts_with("Web") {protocol.set_selected(3);}
            if fields[4].starts_with("Generic") {protocol.set_selected(2);}
            update(&protocol);
            protocol.connect_selected_notify(update);
            more.set_child(Some(&line));
            row.append(&more);
            Some((protocol,entries))
        } else {None};
        list.append(&row);
        filter_rows.push((row,matches!(kind,"fix"|"review"|"extracted"|"command") || (kind=="skip" && fields[4]!="Existing name in TermForge")));
        if kind!="skip" {rows.push(Row{button,depth,index,kind:kind.into(),correction});}
    }
    let issues=gtk::ToggleButton::with_label("Review special entries");
    let rows=Rc::new(rows);
    let changing=Rc::new(Cell::new(false));
    let status=gtk::Label::new(None);
    status.set_wrap(true);
    status.set_xalign(0.0);
    body.append(&status);
    let bottom=gtk::Box::new(Horizontal,8);
    bottom.set_halign(gtk::Align::End);
    body.append(&bottom);
    let cancel=gtk::Button::with_label("Cancel");
    crate::escape_cancels(&win,&cancel);
    let import=gtk::Button::with_label("Back up and import");
    import.add_css_class("suggested-action");
    bottom.append(&cancel);
    bottom.append(&import);
    let weak=win.downgrade();
    let owner=ui.clone();
    win.connect_close_request(move |_| {
        owner.note.set_text("Double-click to open");
        glib::Propagation::Proceed
    });
    cancel.connect_clicked(move |_| {if let Some(w)=weak.upgrade(){w.close();}});
    let refs=Rc::downgrade(&rows);
    let summary=status.clone();
    let apply=import.downgrade();
    let update=Rc::new(move || {
        let Some(rows)=refs.upgrade() else {return};
        let mut hosts=0;
        let mut groups=0;
        for r in rows.iter().filter(|r|r.button.is_active()) {
            if r.kind=="folder" {groups+=1;} else {hosts+=1;}
        }
        summary.set_text(&format!("{hosts} connections selected · {groups} folders checked · {existing} existing · {skipped} require attention · {extracted} special. Required parent folders are included automatically."));
        if let Some(btn)=apply.upgrade() {btn.set_sensitive(hosts+groups>0);}
    });
    for (pos,row) in rows.iter().enumerate() {
        let (weak,lock,recount)=(Rc::downgrade(&rows),changing.clone(),update.clone());
        row.button.connect_toggled(move |check| {
            let Some(rows)=weak.upgrade() else {return};
            if lock.replace(true) {return;}
            if rows[pos].kind=="folder" {
                for sub in rows.iter().skip(pos+1).take_while(|s|s.depth>rows[pos].depth) {
                    if !check.is_active() || !matches!(sub.kind.as_str(),"fix"|"review"|"extracted") {sub.button.set_active(check.is_active());}
                }
            }
            lock.set(false);
            recount();
        });
    }
    for (text,all) in [("Select all",true),("Clear selection",false)] {
        let btn=gtk::Button::with_label(text);
        actions.append(&btn);
        let (weak,lock,recount)=(Rc::downgrade(&rows),changing.clone(),update.clone());
        btn.connect_clicked(move |_| {
            let Some(rows)=weak.upgrade() else {return};
            lock.set(true);
            for row in rows.iter() {if !all || !matches!(row.kind.as_str(),"fix"|"review"|"extracted") {row.button.set_active(all);}}
            lock.set(false);
            recount();
        });
    }
    let selector=actions.clone();
    let apply=import.clone();
    let recount=update.clone();
    issues.connect_toggled(move |toggle| {
        let only=toggle.is_active();
        for (row,issue) in &filter_rows {row.set_visible(!only || *issue);}
        selector.set_sensitive(!only);
        if only {apply.set_sensitive(false);} else {recount();}
    });
    issues.set_sensitive(skipped+extracted>0);
    body.insert_child_after(&issues,Some(&actions));
    update();
    let weak=win.downgrade();
    let owner=ui.clone();
    import.connect_clicked(move |_| {
        let Some(w)=weak.upgrade() else {return};
        let mut request=token.clone();
        for row in rows.iter().filter(|r|r.button.is_active()) {
            request.push_str(&format!(" {}",row.index));
        }
        for row in rows.iter().filter(|r|r.button.is_active()) {
            if let Some((protocol,entries))=&row.correction {
                let proto=match protocol.selected() {1=>"RDP",2=>"CMD",3=>"WEB",4=>"VNC",_=>"SSH"};
                request.push_str(&format!("\n{}\t{}",row.index,proto));
                for (idx,entry) in entries.iter().enumerate() {
                    let value=entry.text();
                    if proto=="WEB" && idx==0 {
                        match crate::web::address(value.as_str()) {
                            Ok(url)=>{request.push('\t');request.push_str(&url);continue;}
                            Err(e)=>{status.set_text(&e);return;}
                        }
                    }
                    if value.chars().any(|c|c.is_control()) {
                        status.set_text("Remove control characters from the edited fields.");return;
                    }
                    request.push('\t');
                    request.push_str(value.trim());
                }
            }
        }
        w.set_sensitive(false);
        w.set_deletable(false);
        status.set_text("Backing up and importing…");
        let (path,ui,msg)=(source.clone(),owner.clone(),status.clone());
        let settings=options.clone();
        files::worker(move || invoke(path,Some(request),mode,settings),move |result| {
            w.set_sensitive(true);
            w.set_deletable(true);
            match result {
                Ok(done)=>{
                    w.close();
                    ui.search.set_text("");
                    ui.tree.set_active(true);
                    ui.refresh(None);
                    ui.note.set_text(done.lines().next().unwrap_or("Import complete"));
                    if mode=="moba" {
                        if let Some(parent)=ui.window.upgrade(){
                            gtk::AlertDialog::builder().message("Import complete").detail(done.trim()).build().show(Some(&parent));
                        }
                    }
                    ui.note.set_tooltip_text(Some(done.trim()));
                }
                Err(e)=>msg.set_text(&e),
            }
        });
    });
    win.present();
}
