// Plasma StatusNotifierItem. All GTK work stays on the main thread.
use ksni::blocking::TrayMethods;
use std::sync::mpsc::{self,Sender,Receiver};

#[derive(Clone,Copy)]
pub enum Event {Toggle, Show, Local, Quick, Preferences, Quit, Offline, Online}

pub struct Icon(Sender<Event>,bool);
impl Icon {
    // From the thread of the tray. The window looks at the event in the main loop.
    fn send(&self,event:Event) {
        let _=self.0.send(event);
        gtk::glib::idle_add_once(crate::prefs::tray_event);
    }
}

impl ksni::Tray for Icon {
    fn id(&self)->String {"termforge".into()}
    fn title(&self)->String {"TermForge".into()}
    fn icon_pixmap(&self)->Vec<ksni::Icon> {
        let icon=|size:i32,bytes:&[u8]| {
            let mut data=bytes.to_vec();
            for pixel in data.chunks_exact_mut(4) {if self.1 {
                let v=if pixel[0]>110 || pixel[1]>115 {255} else {0};
                pixel[..3].fill(v);
            }
            pixel.rotate_right(1);}
            ksni::Icon{width:size,height:size,data}
        };
        vec![icon(22,include_bytes!("../assets/icon22.rgba")),
             icon(32,include_bytes!("../assets/icon32.rgba")),
             icon(64,include_bytes!("../assets/icon64.rgba")),
             icon(128,include_bytes!("../assets/icon128.rgba"))]
    }
    fn activate(&mut self,_x:i32,_y:i32) {self.send(Event::Toggle);}
    fn watcher_offline(&self,_reason:ksni::OfflineReason)->bool {
        self.send(Event::Offline);
        true
    }
    fn watcher_online(&self) {self.send(Event::Online);}
    fn menu(&self)->Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        let item=|label:&str,icon:&str,event:Event| -> ksni::MenuItem<Self> {
            StandardItem {
                label:label.into(),icon_name:icon.into(),
                activate:Box::new(move |this:&mut Self|this.send(event)),
                ..Default::default()
            }.into()
        };
        vec![item("Show TermForge","io.github.danielbgto.TermForge",Event::Show),
             item("Show / Hide","view-restore",Event::Toggle),
             ksni::MenuItem::Separator,
             item("Local terminal","utilities-terminal",Event::Local),
             item("Quick connect…","network-connect",Event::Quick),
             item("Preferences…","configure",Event::Preferences),
             ksni::MenuItem::Separator,
             item("Quit TermForge","application-exit",Event::Quit)]
    }
}

pub struct Service {
    handle:ksni::blocking::Handle<Icon>,
    pub events:Receiver<Event>,
    pub online:bool,
}
impl Service {
    pub fn start(mono:bool)->Result<Self,String> {
        let (tx,events)=mpsc::channel();
        let handle=Icon(tx,mono).spawn().map_err(|e|format!("System tray unavailable · {e}"))?;
        Ok(Self{handle,events,online:true})
    }
    pub fn closed(&self)->bool { self.handle.is_closed() }
}
impl Drop for Service {
    fn drop(&mut self) {let _=self.handle.shutdown();}
}
