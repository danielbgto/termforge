use gtk::{gdk,glib,prelude::*};

fn texture(bytes:&'static [u8])->gdk::Texture {
    gdk::Texture::from_bytes(&glib::Bytes::from_static(bytes)).expect("bundled PNG")
}
thread_local! {
    static TREE:[gdk::Texture;7]=[
        texture(include_bytes!("../assets/connections/folder.png")),
        texture(include_bytes!("../assets/connections/open.png")),
        texture(include_bytes!("../assets/connections/ssh.png")),
        texture(include_bytes!("../assets/connections/jump.png")),
        texture(include_bytes!("../assets/connections/rdp.png")),
        texture(include_bytes!("../assets/connections/command.png")),
        texture(include_bytes!("../assets/connections/local.png")),
    ];
    static APP:Vec<gdk::Texture>=vec![
        texture(include_bytes!("../assets/app16.png")),
        texture(include_bytes!("../assets/app22.png")),
        texture(include_bytes!("../assets/app32.png")),
        texture(include_bytes!("../assets/app48.png")),
        texture(include_bytes!("../assets/app64.png")),
        texture(include_bytes!("../assets/app128.png")),
        texture(include_bytes!("../assets/app256.png")),
    ];
}

// Breeze lacks some names that Adwaita has. GTK takes the first one that exists.
fn names(symbol:&str)->Vec<&str> {
    let other:&[&str]=match symbol {
        "web-browser-symbolic"=>&["internet-web-browser-symbolic","globe-symbolic","applications-internet-symbolic","applications-internet"],
        "network-transmit-receive-symbolic"=>&["exchange-positions-symbolic","view-sort-symbolic","network-connect-symbolic","document-send-symbolic"],
        // Neither GNOME nor Ubuntu has this one.
        "network-connect-symbolic"=>&["network-wired-symbolic","network-transmit-receive-symbolic"],
        "view-list-bullet-symbolic"=>&["open-menu-symbolic","application-menu-symbolic"],
        "dialog-warning-symbolic"=>&["state-warning-symbolic","dialog-warning"],
        // Breeze has the types of files only in full colour, and hard to see when dark.
        "text-x-generic-symbolic"=>&["view-pages-single-symbolic"],
        "image-x-generic-symbolic"=>&["photo-symbolic"],
        "video-x-generic-symbolic"=>&["video-symbolic"],
        "audio-x-generic-symbolic"=>&["media-album-track-symbolic"],
        "package-x-generic-symbolic"=>&["package-symbolic"],
        "x-office-spreadsheet-symbolic"=>&["table-symbolic"],
        // Breeze draws a cross for "remove" at small sizes.
        "list-add-all-symbolic"=>return vec!["expand-all-symbolic","list-add-symbolic"],
        "list-remove-symbolic"=>return vec!["collapse-all-symbolic",symbol],
        _=>&[],
    };
    std::iter::once(symbol).chain(other.iter().copied()).collect()
}
pub fn themed(symbol:&str)->gtk::gio::ThemedIcon {gtk::gio::ThemedIcon::from_names(&names(symbol))}
pub fn image(symbol:&str)->gtk::Image {gtk::Image::from_gicon(&themed(symbol))}

fn tree(symbol:&str,colour:bool,local:bool)->gtk::Image {
    if !colour {return image(symbol);}
    if symbol=="web-browser-symbolic" {
        let icon=image(symbol);
        icon.add_css_class("tf-web");
        return icon;
    }
    let idx=match symbol {
        "folder-symbolic"=>0,
        "folder-open-symbolic"=>1,
        "network-server-symbolic"=>2,
        "network-transmit-receive-symbolic"=>3,
        "computer-symbolic"=>4,
        "utilities-terminal-symbolic" if local=>6,
        "utilities-terminal-symbolic"=>5,
        _=>return image(symbol),
    };
    TREE.with(|icons|{
        let image=gtk::Image::from_paintable(Some(&icons[idx]));
        image.set_pixel_size(18);
        image
    })
}

// Protocol as text, for people who read faster than they recognise pictures.
fn protocol(symbol:&str)->Option<(&'static str,&'static str)> {
    Some(match symbol {
        "network-server-symbolic"=>("SSH","tf-p-ssh"),
        "network-transmit-receive-symbolic"=>("SSH","tf-p-jump"),
        "computer-symbolic"=>("RDP","tf-p-rdp"),
        "vnc"=>("VNC","tf-p-vnc"),
        "web-browser-symbolic"=>("WEB","tf-p-web"),
        "folder-remote-symbolic"=>("SMB","tf-p-smb"),
        "folder-open-symbolic"=>("SFTP","tf-p-sftp"),
        "utilities-terminal-symbolic"=>("CMD","tf-p-cmd"),
        "local"=>("SH","tf-p-sh"),
        _=>return None,
    })
}

// The icon of a connection or tab. "local" and "vnc" share pictures with others.
// Kind 0 is a picture, 1 plain text and 2 coloured text.
pub fn connection(symbol:&str,colour:bool,kind:i32)->gtk::Widget {
    if let Some((text,class))=protocol(symbol).filter(|_|kind>0) {
        let label=gtk::Label::new(Some(text));
        label.set_valign(gtk::Align::Center);
        label.add_css_class("tf-badge");
        if kind==2 {label.add_css_class(class);}
        return label.upcast();
    }
    let name=match symbol {"local"=>"utilities-terminal-symbolic","vnc"=>"computer-symbolic",_=>symbol};
    tree(name,colour,symbol=="local").upcast()
}

#[test]
fn every_protocol_has_its_own_look() {
    let all=["network-server-symbolic","network-transmit-receive-symbolic","computer-symbolic","vnc","web-browser-symbolic",
        "folder-remote-symbolic","folder-open-symbolic","utilities-terminal-symbolic","local"];
    let looks:std::collections::HashSet<_>=all.iter().map(|s|protocol(s).unwrap().1).collect();
    assert_eq!(looks.len(),all.len());
    assert!(protocol("folder-symbolic").is_none() && protocol("dialog-warning-symbolic").is_none());
}

pub fn window(w:&impl IsA<gtk::Window>) {
    let win:&gtk::Window=w.as_ref();
    win.set_icon_name(Some("io.github.danielbgto.TermForge"));
    win.connect_map(|w|{
        if let Some(top)=w.surface().and_then(|s|s.downcast::<gdk::Toplevel>().ok()) {
            APP.with(|icons|gdk::prelude::ToplevelExt::set_icon_list(&top,icons.as_slice()));
        }
    });
}

// Optional, process-local workaround for incomplete desktop icon themes.
pub fn apply_override() {
    if let Ok(name) = std::env::var("TERMFORGE_ICON_THEME") {
        let name = name.trim();
        if !name.is_empty() && !name.contains('/') && !name.chars().any(char::is_control) {
            if let Some(settings) = gtk::Settings::default() {
                settings.set_property("gtk-icon-theme-name", name);
            }
        }
    }
}

pub fn logo() -> gtk::Image {
    APP.with(|icons| {
        let image = gtk::Image::from_paintable(Some(&icons[6]));
        image.set_pixel_size(104);
        image
    })
}
