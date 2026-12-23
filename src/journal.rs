use crate::{files,prefs::Settings,record::{self,Plan},session::Profile};
use gtk::{gio,glib,prelude::*,Orientation::{Horizontal,Vertical}};
use serde_json::{json,Value};
use std::{cell::{Cell,RefCell},rc::Rc,path::{Path,PathBuf},process::{Command,Stdio},io::Write};

pub fn root(c:&Settings)->PathBuf {
    c.1.0.get("logs_dir").filter(|s|!s.is_empty()).map(PathBuf::from)
        .unwrap_or_else(||glib::user_data_dir().join("termforge/logs"))
}
fn enabled(mode:u32,default:bool)->bool {match mode {1=>true,2=>false,_=>default}}
pub fn prepare(c:&Settings,p:&Profile,title:&str,host:&str,local:bool,args:&mut Vec<String>)->Result<Option<Plan>,String> {
    let allowed=!local || c.on("log_local");
    let logs=enabled(p.log_mode,allowed && c.on("session_log"));
    let commands=enabled(p.history_mode,allowed && c.on("command_history"));
    if !logs && !commands {return Ok(None);}
    let path=root(c);
    record::private(&path).map_err(|e|e.to_string())?;
    let slug:String=title.chars().take(80).map(|c|if c.is_alphanumeric() || matches!(c,'-'|'_') {c} else {'_'}).collect();
    let dir=path.join(if slug.is_empty() {"session"} else {&slug});
    record::private(&dir).map_err(|e|e.to_string())?;
    let stamp=record::now().replace(':',"").replace(' ',"_");
    let base=dir.join(format!("{stamp}-{}",glib::uuid_string_random()));
    let plan=Plan{base,title:title.into(),host:host.into(),logs,commands,ansi:c.on("log_ansi"),
        stamps:c.on("log_stamps"),exclude:c.1.0.get("log_exclude").cloned().unwrap_or_default()};
    let exe=std::env::current_exe().map_err(|e|e.to_string())?.to_string_lossy().into_owned();
    let serialized=serde_json::to_string(&plan).map_err(|e|e.to_string())?;
    let native=args.get(1).is_some_and(|s|s==crate::relay::FLAG) && args.first()==Some(&exe);
    if native {args.drain(..2);}
    args.splice(0..0,[exe,record::FLAG.into(),serialized,if native {"1".to_owned()}else{"0".to_owned()}]);
    Ok(Some(plan))
}
fn run(q:Value)->Result<Value,String> {
    let mut child=Command::new("/usr/bin/python3").args(["-I","-c",include_str!("archive.py")])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e|e.to_string())?;
    child.stdin.take().ok_or("Archive input unavailable")?.write_all(q.to_string().as_bytes()).map_err(|e|e.to_string())?;
    let out=child.wait_with_output().map_err(|e|e.to_string())?;
    if !out.status.success() {return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());}
    serde_json::from_slice(&out.stdout).map_err(|e|e.to_string())
}
pub fn maintain(c:&Settings,note:&gtk::Label) {
    let q=json!({"action":"maintain","root":root(c),"days":c.get("log_days"),"compress":c.on("log_compress")});
    let status=note.clone();
    files::worker(move ||run(q),move |res|if let Err(e)=res {status.set_text(&format!("Log maintenance · {e}"));});
}
pub fn folder(path:&Path,status:&gtk::Label) {
    if let Err(e)=record::private(path) {status.set_text(&e.to_string());return;}
    let uri=gio::File::for_path(path).uri();
    if let Err(e)=gio::AppInfo::launch_default_for_uri(&uri,None::<&gio::AppLaunchContext>) {status.set_text(&e.to_string());}
}
fn entry(hint:&str)->gtk::Entry {
    let e=gtk::Entry::new();e.set_placeholder_text(Some(hint));e.set_width_chars(14);e
}
struct View {
    window:glib::WeakRef<gtk::Window>,tabs:gtk::Notebook,dir:PathBuf,history:bool,
    query:gtk::Entry,filter:gtk::Entry,from:gtk::Entry,to:gtk::Entry,
    list:gtk::ListBox,buf:gtk::TextBuffer,status:gtk::Label,rows:RefCell<Vec<Value>>,
    session:String,sequence:Cell<u64>,confirm:gtk::CheckButton,
}
impl View {
    fn selected(&self)->Option<Value> {
        self.rows.borrow().get(self.list.selected_row()?.index() as usize).cloned()
    }
    fn request(self:&Rc<Self>,action:&'static str) {
        let mut q=json!({"root":self.dir,"action":action,"history":self.history,"session":self.session,
            "query":self.query.text().as_str(),"filter":self.filter.text().as_str(),
            "from":self.from.text().trim(),"to":self.to.text().trim()});
        if matches!(action,"preview"|"delete") {
            let Some(v)=self.selected() else {self.status.set_text("Select a row first");return};
            for field in ["session","index","digest"] {q[field]=v[field].clone();}
        }
        let seq=self.sequence.get()+1;
        self.sequence.set(seq);
        self.status.set_text("Working…");
        let weak=Rc::downgrade(self);
        files::worker(move ||run(q),move |res|{
            let Some(v)=weak.upgrade() else {return};
            if v.sequence.get()!=seq {return;}
            let out=match res {Ok(o)=>o,Err(e)=>{v.status.set_text(&e);return;}};
            if action=="delete" {v.confirm.set_active(false);v.request("list");return;}
            if action=="preview" {
                v.buf.set_text(out["preview"].as_str().unwrap_or("Session unavailable"));
                v.status.set_text("Transcript preview · up to 1 MiB");return;
            }
            if action=="export" {v.status.set_text(out["message"].as_str().unwrap_or("Export finished"));return;}
            v.buf.set_text("");
            while let Some(w)=v.list.first_child(){v.list.remove(&w);}
            let rows=out["rows"].as_array().cloned().unwrap_or_default();
            for row in &rows {
                let body=row["body"].as_str().unwrap_or("");
                let title=format!("{}   {}",row["date"].as_str().unwrap_or(""),row["title"].as_str().unwrap_or(""));
                let line=gtk::Box::new(Vertical,2);
                for s in [title.as_str(),body] {
                    if s.is_empty() {continue;}
                    let label=gtk::Label::new(Some(s));
                    label.set_xalign(0.);
                    label.set_ellipsize(gtk::pango::EllipsizeMode::End);
                    label.set_max_width_chars(80);
                    line.append(&label);
                }
                v.list.append(&line);
            }
            let n=rows.len();
            v.rows.replace(rows);
            v.status.set_text(&if out["more"]==true {"Showing 600 most recent matches · narrow the filters".into()}
                else {format!("{n} matches")});
            if n>0 {v.list.select_row(v.list.row_at_index(0).as_ref());}
        });
    }
    fn paste(&self) {
        let Some(row)=self.selected() else {return};
        let command=row["body"].as_str().unwrap_or("");
        if command.is_empty() || command.chars().any(char::is_control) {return;}
        if let Some(page)=self.tabs.nth_page(self.tabs.current_page()) {
            if gtk::prelude::WidgetExt::activate_action(&page,"session.insert",Some(&command.to_variant())).is_ok() {
                if let Some(w)=self.window.upgrade(){w.close();}
                return;
            }
        }
        self.status.set_text("Open a terminal tab before inserting a command.");
    }
}
pub fn show(tabs:&gtk::Notebook,dir:PathBuf,history:bool,session:String) {
    let Some(parent)=tabs.root().and_then(|r|r.downcast::<gtk::ApplicationWindow>().ok()) else {return};
    let w=gtk::Window::builder().transient_for(&parent).modal(true).destroy_with_parent(true)
        .title(if history {"Command history"} else {"Session logs"}).default_width(1030).default_height(700).build();
    crate::icons::window(&w);
    let page=crate::padded(Vertical,9,12);
    w.set_child(Some(&page));
    let hint=gtk::Label::new(Some(if history {"Inferred from visible shell prompts. Review each command before pasting. Double-click to paste without Enter."}
        else {"Filter by session start date. Export includes full matching transcripts, including sensitive output."}));
    hint.set_wrap(true);hint.set_xalign(0.);page.append(&hint);
    let bar=gtk::Box::new(Horizontal,6);
    let query=entry("Search text");let filter=entry("Connection or user");
    let from=entry("From YYYY-MM-DD");let to=entry("To YYYY-MM-DD");
    query.set_hexpand(true);filter.set_hexpand(true);
    for e in [&query,&filter,&from,&to] {bar.append(e);}
    let search=gtk::Button::with_label("Search");
    bar.append(&search);page.append(&bar);
    let split=gtk::Paned::new(Horizontal);
    let list=gtk::ListBox::new();
    list.set_activate_on_single_click(false);
    let left=gtk::ScrolledWindow::builder().child(&list).hscrollbar_policy(gtk::PolicyType::Never).build();
    let preview=gtk::TextView::new();preview.set_editable(false);preview.set_monospace(true);
    preview.set_wrap_mode(gtk::WrapMode::WordChar);
    let right=gtk::ScrolledWindow::builder().child(&preview).build();
    split.set_start_child(Some(&left));split.set_end_child(Some(&right));split.set_position(410);
    split.set_vexpand(true);page.append(&split);
    let status=gtk::Label::new(None);status.set_wrap(true);status.set_xalign(0.);page.append(&status);
    let bottom=gtk::Box::new(Horizontal,6);page.append(&bottom);
    let confirm=gtk::CheckButton::with_label("Confirm deletion");
    let v=Rc::new(View{window:w.downgrade(),tabs:tabs.clone(),dir,history,query,filter,from,to,list,
        buf:preview.buffer(),status,rows:RefCell::new(vec![]),session,sequence:Cell::new(0),confirm});
    let view=v.clone();
    search.connect_clicked(move |_|view.request("list"));
    for e in [&v.query,&v.filter,&v.from,&v.to] {
        let weak=Rc::downgrade(&v);e.connect_activate(move |_|if let Some(v)=weak.upgrade(){v.request("list");});
    }
    let weak=Rc::downgrade(&v);
    v.list.connect_row_selected(move |_,row|if let Some(v)=weak.upgrade() {
        v.confirm.set_active(false);
        if row.is_some() {
            if history {
                if let Some(r)=v.selected(){v.buf.set_text(r["body"].as_str().unwrap_or(""));}
            } else {v.request("preview");}
        }
    });
    let open=gtk::Button::with_label("Open log directory");
    let a=v.clone();open.connect_clicked(move |_|folder(&a.dir,&a.status));bottom.append(&open);
    if history {
        let weak=Rc::downgrade(&v);
        v.list.connect_row_activated(move |_,_|if let Some(v)=weak.upgrade(){v.paste();});
        for name in ["Copy","Paste","Delete"] {
            let button=gtk::Button::with_label(name);
            if name=="Delete" {bottom.append(&v.confirm);button.add_css_class("destructive-action");}
            let a=v.clone();
            button.connect_clicked(move |_|match name {
                "Copy"=>if let Some(row)=a.selected(){a.list.clipboard().set_text(row["body"].as_str().unwrap_or(""));},
                "Delete"=>if a.confirm.is_active() {a.request("delete");} else {a.status.set_text("Confirm deletion first. The transcript will be retained.");},
                _=>a.paste(),
            });
            bottom.append(&button);
        }
    } else {
        let export=gtk::Button::with_label("Export matches to ZIP");
        let a=v.clone();export.connect_clicked(move |_|a.request("export"));bottom.append(&export);
    }
    let close=gtk::Button::with_label("Close");
    let weak=w.downgrade();
    close.connect_clicked(move |_|if let Some(w)=weak.upgrade(){w.close();});
    crate::escape_cancels(&w,&close);bottom.append(&close);
    w.present();v.request("list");
}
