use crate::{padded,session::Remote,terminal,Ui};
use gtk::{prelude::*,Orientation::{Horizontal,Vertical}};
use std::{io::Write,process::{Command,Stdio}};

fn argv(line:&str)->Result<Vec<String>,String> {
    let mut child=Command::new("/usr/bin/python3")
        .args(["-I","-c",include_str!("asbru.py"),"argv"])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
        .spawn().map_err(|_|"Python 3 is required for command validation.")?;
    let sent=child.stdin.take().ok_or("Missing input pipe")?.write_all(line.as_bytes());
    let out=child.wait_with_output().map_err(|_|"Command validation failed")?;
    if sent.is_err() {return Err("Command input failed".into());}
    let data=String::from_utf8(out.stdout).map_err(|_|"Invalid command text")?;
    if !out.status.success() || data.is_empty() {return Err(data.trim().to_owned());}
    Ok(data.split('\0').map(str::to_string).collect())
}

pub fn profile(value:&str)->Result<Remote,String> {
    argv(value)?;
    let mut r=Remote::local_profile();
    r.target=format!("cmd:{value}");
    Ok(r)
}

pub fn review(ui:&Ui,name:&str,r:&Remote,id:i64) {
    let Some(parent)=ui.window.upgrade() else {return};
    let (args,heading,detail)=if let Some(line)=r.target.strip_prefix("cmd:") {
        let args=match argv(line) {Ok(v)=>v,Err(e)=>{ui.note.set_text(&e);return;}};
        let shown=args.iter().enumerate().map(|(i,a)|format!("{i}   {a:?}")).collect::<Vec<_>>().join("\n");
        (args,"Run this command on your computer?",format!("Check the program and every argument. A program can change your files. Reconnect and duplicate repeat this command.\n\n{shown}"))
    } else {ui.note.set_text("Old shortcut disabled. Reimport the YAML or press F2 to replace it.");return;};
    let d=gtk::Window::builder().title(heading).modal(true).transient_for(&parent)
        .destroy_with_parent(true).default_width(620).default_height(370).build();
    let body=padded(Vertical,10,16);
    let title=gtk::Label::new(Some(name));
    title.set_ellipsize(gtk::pango::EllipsizeMode::End);
    title.add_css_class("heading");
    body.append(&title);
    let text=gtk::Label::new(Some(&detail));
    text.set_xalign(0.0);
    text.set_yalign(0.0);
    text.set_wrap(true);
    text.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    text.set_selectable(true);
    body.append(&gtk::ScrolledWindow::builder().vexpand(true).child(&text)
        .hscrollbar_policy(gtk::PolicyType::Never).build());
    let actions=gtk::Box::new(Horizontal,8);
    actions.set_halign(gtk::Align::End);
    let cancel=gtk::Button::with_label("Cancel");
    let run=gtk::Button::with_label("Run command");
    actions.append(&cancel);
    actions.append(&run);
    body.append(&actions);
    d.set_child(Some(&body));
    let weak=d.downgrade();
    cancel.connect_clicked(move |_|if let Some(w)=weak.upgrade(){w.close();});
    crate::escape_cancels(&d,&cancel);
    let weak=d.downgrade();
    let tabs=ui.tabs.clone();
    let label=format!("CMD · {name}");
    let zoom=crate::zoom::Key::new(id,Some(r));
    run.connect_clicked(move |_|{
        terminal::open_retry(&tabs,&label,args.clone(),false,zoom.clone(),"utilities-terminal-symbolic",None);
        if let Some(w)=weak.upgrade(){w.close();}
    });
    d.present();
    cancel.grab_focus();
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn command() {
        assert!(profile("printf hello").unwrap().custom());
        assert_eq!(argv("printf '%s' 'two words'").unwrap(),["printf","%s","two words"]);
        assert!(argv("xfreerdp /p:example").is_err());
        assert!(argv("echo one; echo two").is_err());
    }
}
