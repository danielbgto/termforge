use crate::session::Remote;
use gtk::{glib,prelude::*,Orientation::{Horizontal,Vertical}};
use std::{cell::RefCell,rc::Rc};

struct Row {
    line:gtk::Box, address:gtk::Entry, password:gtk::PasswordEntry,
    forget:gtk::CheckButton, original:String, key:String,
}

pub struct Pending(pub Remote,pub Vec<u8>);
impl Drop for Pending {fn drop(&mut self){self.1.fill(0);}}

pub struct Hops {
    pub view:gtk::Box,
    rows:RefCell<Vec<Row>>,
    quick:bool,
}
impl Hops {
    pub fn new(old:Option<&Remote>,quick:bool)->Rc<Self> {
        let view=gtk::Box::new(Vertical,8);
        let head=gtk::Box::new(Horizontal,8);
        let title=gtk::Label::new(Some("SSH jump hosts · first to last"));
        title.add_css_class("heading");
        title.set_hexpand(true);
        title.set_xalign(0.);
        head.append(&title);
        let add=gtk::Button::with_label("+ Add jump host");
        head.append(&add);
        view.append(&head);
        let hint=gtk::Label::new(Some(if quick {"Use a saved connection to remember jump passwords."}
            else {"One SSH alias or user@host:port per row. Blank passwords use SSH defaults or keep saved credentials. Verify each host first."}));
        hint.set_wrap(true);
        hint.set_xalign(0.);
        hint.set_max_width_chars(72);
        view.append(&hint);
        let this=Rc::new(Self{view,rows:RefCell::new(Vec::new()),quick});
        let weak=Rc::downgrade(&this);
        add.connect_clicked(move |_|if let Some(h)=weak.upgrade(){h.append("","");});
        if let Some(r)=old {
            for hop in r.jump.split(',').filter(|s|!s.is_empty()) {
                this.append(hop,r.profile.hop_keys.get(hop).map(String::as_str).unwrap_or(""));
            }
        }
        if this.rows.borrow().is_empty(){this.append("","");}
        this
    }

    fn append(self:&Rc<Self>,old:&str,key:&str) {
        let line=gtk::Box::new(Horizontal,5);
        let address=gtk::Entry::new();
        address.set_placeholder_text(Some("user@host:port"));
        address.set_tooltip_text(Some(r"Examples: user@host:22, DOMAIN\User@host:22 or user@domain@host:22"));
        address.set_text(old);
        address.set_hexpand(true);
        line.append(&address);
        let password=gtk::PasswordEntry::new();
        password.set_show_peek_icon(true);
        password.set_property("placeholder-text",if key.is_empty() {"Password (optional)"} else {"Saved · keep blank"});
        let forget=gtk::CheckButton::with_label("Forget");
        if !self.quick {line.append(&password);if !key.is_empty() {line.append(&forget);}}
        for (text,action) in [("↑",-1),("↓",1),("Remove",0)] {
            let button=gtk::Button::with_label(text);
            let owner=Rc::downgrade(self);
            let widget=line.downgrade();
            button.connect_clicked(move |_|{
                let (Some(owner),Some(widget))=(owner.upgrade(),widget.upgrade()) else {return};
                let mut rows=owner.rows.borrow_mut();
                let Some(i)=rows.iter().position(|row|row.line==widget) else {return};
                if action==0 {
                    rows.remove(i).password.set_text("");
                    owner.view.remove(&widget);
                } else {
                    let j=(i as i32+action) as usize;
                    if j>=rows.len() {return;}
                    rows.swap(i,j);
                    for row in rows.iter() {owner.view.remove(&row.line);}
                    for row in rows.iter() {owner.view.append(&row.line);}
                }
            });
            line.append(&button);
        }
        self.view.append(&line);
        self.rows.borrow_mut().push(Row{line,address,password,forget,original:old.into(),key:key.into()});
    }

    pub fn apply(&self,r:&mut Remote,pending:&mut Vec<Pending>)->Result<(),&'static str> {
        let mut path=Vec::new();
        for row in self.rows.borrow().iter() {
            let host=row.address.text().trim().to_owned();
            let pass=row.password.text();
            if host.is_empty() && pass.is_empty() && row.original.is_empty() {continue;}
            if host.is_empty() {return Err("Give the jump host an address or remove its row.");}
            let mut hop=Remote::hop(&host)?;
            if !pass.is_empty() {
                if row.forget.is_active() || pass.contains(['\n','\r']) {return Err("Uncheck Forget and use a single-line password.");}
                hop.key=glib::uuid_string_random().to_string();
                r.profile.hop_keys.insert(host.clone(),hop.key.clone());
                pending.push(Pending(hop,pass.as_bytes().to_vec()));
            } else if !row.key.is_empty() && !row.forget.is_active() {
                if row.original!=host {return Err("Jump address changed. Replace its password or tick Forget.");}
                r.profile.hop_keys.insert(host.clone(),row.key.clone());
            }
            path.push(host);
        }
        r.set_jump(&path.join(","))
    }
}
