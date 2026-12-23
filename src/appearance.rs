use gtk::{gdk::RGBA,pango,prelude::*,Orientation::Horizontal};
use rusqlite::{Connection,Transaction};
use std::collections::BTreeMap;

const FONTS:[(&str,&str,&str);4]=[
    ("terminal","Terminal","Monospace 11"),
    ("tree","Connection list","Sans 10"),
    ("tabs","Tab titles","Sans 10"),
    ("info","Connection details","Sans 10"),
];
const COLORS:[(&str,&str,&str);4]=[
    ("plain","Standard connections","#d8dee9"),
    ("saved","Saved password","#ffb441"),
    ("foreground","Terminal text","#e5e9f0"),
    ("background","Terminal background","#101421"),
];

// Black text has more contrast than white text on this colour (WCAG).
fn light(c:&RGBA)->bool {
    let part=|v:f32|if v<=0.04045 {v/12.92} else {((v+0.055)/1.055).powf(2.4)};
    0.2126*part(c.red())+0.7152*part(c.green())+0.0722*part(c.blue())>0.179
}

#[derive(Default,Clone)]
pub struct Style(pub(crate) BTreeMap<String,String>);
impl Style {
    pub fn load(db:&Connection)->Self {
        let mut values=BTreeMap::new();
        if let Ok(mut stmt)=db.prepare("SELECT key,value FROM appearance") {
            if let Ok(rows)=stmt.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))) {
                values.extend(rows.flatten());
            };
        }
        // Migrate the old numeric preference only until the first font save.
        if !values.contains_key("terminal") {
            if let Ok(n)=db.query_row("SELECT value FROM preferences WHERE key='font_size'",[],|r|r.get::<_,i32>(0)) {
                if n>0 {values.insert("terminal".into(),format!("Monospace {}",n.clamp(6,36)));}
            }
        }
        Self(values)
    }
    pub fn save(&self,tx:&Transaction<'_>)->rusqlite::Result<()> {
        for (k,v) in &self.0 {
            tx.execute("INSERT OR REPLACE INTO appearance(key,value) VALUES(?1,?2)",[k,v])?;
        }
        Ok(())
    }
    pub fn font(&self,key:&str)->Option<pango::FontDescription> {
        self.0.get(key).filter(|s|!s.is_empty()).map(|s|pango::FontDescription::from_string(s))
    }
    pub fn color(&self,key:&str)->RGBA {
        let default=COLORS.iter().find(|r|r.0==key).expect("known colour").2;
        self.0.get(key).and_then(|s|RGBA::parse(s).ok()).unwrap_or_else(||RGBA::parse(default).unwrap())
    }
    pub fn label(&self,label:&gtk::Label,font:&str,tint:Option<(&str,i32)>) {
        let attrs=pango::AttrList::new();
        if let Some(desc)=self.font(font) {attrs.insert(pango::AttrFontDesc::new(&desc));}
        if let Some((key,mode @ (1|2)))=tint {
            let rgba=self.color(key);
            let channel=|v:f32|(v*65535.).round() as u16;
            let (r,g,b)=(channel(rgba.red()),channel(rgba.green()),channel(rgba.blue()));
            if mode==1 {attrs.insert(pango::AttrColor::new_foreground(r,g,b));}
            else {
                attrs.insert(pango::AttrColor::new_background(r,g,b));
                let text=if light(&rgba) {0} else {u16::MAX};
                attrs.insert(pango::AttrColor::new_foreground(text,text,text));
            }
        }
        label.set_attributes(Some(&attrs));
    }
}

#[derive(Clone,Default)]
pub struct Pickers {
    fonts:Vec<(&'static str,gtk::FontDialogButton,gtk::CheckButton)>,
    colors:Vec<(&'static str,gtk::ColorDialogButton)>,
}
fn heading(page:&gtk::Box,text:&str) {
    let l=gtk::Label::new(Some(text));
    l.set_xalign(0.);
    l.add_css_class("heading");
    page.append(&l);
}
#[test]
fn text_on_a_background_stays_readable() {
    for (colour,black) in [("#d8dee9",true),("#ffb441",true),("#101421",false),("#1a5fb4",false),("#ffffff",true),("#000000",false)] {
        assert_eq!(light(&RGBA::parse(colour).unwrap()),black,"{colour}");
    }
}
impl Pickers {
    pub fn add(&mut self,page:&gtk::Box,terminal:bool) {
        heading(page,if terminal {"Terminal font"} else {"Fonts"});
        for (k,title,_) in FONTS {
            if terminal!=(k=="terminal") {continue;}
            let row=gtk::Box::new(Horizontal,10);
            let label=gtk::Label::new(Some(title));
            label.set_width_chars(17);
            label.set_xalign(0.);
            let chooser=gtk::FontDialogButton::new(Some(gtk::FontDialog::new()));
            chooser.set_hexpand(true);
            let system=gtk::CheckButton::with_label("System default");
            let check=system.clone();
            chooser.connect_notify_local(Some("font-desc"),move |_,_|check.set_active(false));
            row.append(&label);row.append(&chooser);row.append(&system);
            page.append(&row);
            self.fonts.push((k,chooser,system));
        }
        heading(page,if terminal {"Custom palette"} else {"Connection colours"});
        let row=gtk::Box::new(Horizontal,12);
        for (key,title,_) in COLORS {
            if terminal!=(key=="foreground" || key=="background") {continue;}
            let dialog=gtk::ColorDialog::new();
            dialog.set_property("with-alpha",false);
            let button=gtk::ColorDialogButton::new(Some(dialog));
            let label=gtk::Label::new(Some(title));
            row.append(&label);row.append(&button);
            self.colors.push((key,button));
        }
        page.append(&row);
        page.append(&gtk::Separator::new(Horizontal));
    }
    pub fn set(&self,style:&Style) {
        for (k,button,check) in &self.fonts {
            let font=style.font(k);
            let fallback=FONTS.iter().find(|f|f.0==*k).unwrap().2;
            button.set_font_desc(&font.clone().unwrap_or_else(||pango::FontDescription::from_string(fallback)));
            check.set_active(font.is_none());
        }
        for (k,button) in &self.colors {button.set_rgba(&style.color(k));}
    }
    pub fn read(&self)->Style {
        let mut result=Style::default();
        for (k,button,check) in &self.fonts {
            let value=if check.is_active() {String::new()} else {button.font_desc().map(|d|d.to_string()).unwrap_or_default()};
            result.0.insert(k.to_string(),value);
        }
        for (k,button) in &self.colors {result.0.insert(k.to_string(),button.rgba().to_string());}
        result
    }
}
