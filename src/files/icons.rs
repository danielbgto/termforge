// Classify by name only. Never open remote files or follow links for icons.
use gtk::{prelude::*,Orientation::Horizontal};

type Icon=(&'static str,&'static str);

fn kind(name:&str,folder:bool,link:bool)->Icon {
    if folder {return ("folder-symbolic",if link {"violet"} else {"amber"});}
    if link {return ("insert-link-symbolic","violet");}
    let lower=name.to_ascii_lowercase();
    let ext=lower.rsplit_once('.').map(|(_,e)|e).unwrap_or("");
    match lower.as_str() {
        "makefile"|"dockerfile"|".bashrc"|".zshrc"|".profile"=>return ("utilities-terminal-symbolic","mint"),
        "known_hosts"|"authorized_keys"|"id_rsa"|"id_ed25519"=>return ("system-lock-screen-symbolic","gold"),
        _=>()
    }
    match ext {
        "zip"|"tar"|"gz"|"tgz"|"bz2"|"xz"|"zst"|"7z"|"rar"|"rpm"|"deb"|"jar"|"war"=>("package-x-generic-symbolic","amber"),
        "sh"|"bash"|"zsh"|"ps1"|"py"|"pl"|"rb"|"rs"|"go"|"js"|"ts"|"c"|"cpp"|"h"|"java"=>("utilities-terminal-symbolic","mint"),
        "ini"|"cfg"|"conf"|"cnf"|"yaml"|"yml"|"json"|"xml"|"toml"|"properties"|"service"|"env"=>("preferences-system-symbolic","violet"),
        "sql"|"sqlite"|"sqlite3"|"db"|"dump"|"ldif"=>("drive-multidisk-symbolic","cyan"),
        "log"|"out"|"trace"|"journal"=>("view-list-symbolic","cyan"),
        "csv"|"tsv"|"ods"|"xls"|"xlsx"=>("x-office-spreadsheet-symbolic","mint"),
        "pdf"=>("text-x-generic-symbolic","rose"),
        "key"|"pem"|"crt"|"cer"|"p12"|"pfx"|"pub"|"gpg"|"kdbx"=>("system-lock-screen-symbolic","gold"),
        "png"|"jpg"|"jpeg"|"svg"|"webp"|"gif"|"bmp"|"tif"|"tiff"|"avif"=>("image-x-generic-symbolic","violet"),
        "mp4"|"mkv"|"avi"|"mov"|"webm"|"mpeg"=>("video-x-generic-symbolic","rose"),
        "flac"|"mp3"|"wav"|"ogg"|"opus"|"m4a"=>("audio-x-generic-symbolic","violet"),
        "iso"|"img"|"vdi"|"qcow2"=>("drive-optical-symbolic","blue"),
        "txt"|"md"|"rst"|"odt"|"doc"|"docx"|"rtf"=>("text-x-generic-symbolic","blue"),
        _ if lower.contains(".log.")=>("view-list-symbolic","cyan"),
        _=>("text-x-generic-symbolic","default"),
    }
}

fn action(label:&str)->Icon {
    match label {
        "Local computer"=>("computer-symbolic","blue"),
        "Remote · SFTP"=>("network-server-symbolic","teal"),
        "Home"=>("go-home-symbolic","amber"),
        "Root /"=>("drive-harddisk-symbolic","cyan"),
        "Up"=>("go-up-symbolic","blue"),
        "Refresh"=>("view-refresh-symbolic","teal"),
        "Copy"=>("edit-copy-symbolic","violet"),
        "Paste"=>("edit-paste-symbolic","gold"),
        "Upload"=>("go-next-symbolic","mint"),
        "Download"=>("go-previous-symbolic","blue"),
        "Reconnect"=>("network-transmit-receive-symbolic","teal"),
        "Cancel transfer"|"Stop deleting"=>("process-stop-symbolic","rose"),
        "New folder…"=>("folder-new-symbolic","amber"),
        "Rename…"=>("document-edit-symbolic","blue"),
        "Permissions…"=>("system-lock-screen-symbolic","gold"),
        "Delete…"|"Clear waiting"=>("edit-delete-symbolic","rose"),
        "Resume queue"=>("media-playback-start-symbolic","mint"),
        "Actions"=>("view-list-bullet-symbolic","violet"),
        _=>("network-transmit-receive-symbolic","cyan"),
    }
}

fn picture((symbol,colour):Icon,size:i32)->gtk::Image {
    let image=crate::icons::image(symbol);
    image.set_pixel_size(size);
    image.add_css_class(&format!("tf-file-{colour}"));
    image
}
pub(super) fn blank()->gtk::Image {
    let image=gtk::Image::new();
    image.set_pixel_size(18);
    image
}
pub(super) fn file(image:&gtk::Image,name:&str,folder:bool,link:bool) {
    let (symbol,colour)=kind(name,folder,link);
    image.set_from_gicon(&crate::icons::themed(symbol));
    image.set_css_classes(&[&format!("tf-file-{colour}")]);
}
pub(super) fn caption(label:&str,heading:bool)->gtk::Box {
    let line=gtk::Box::new(Horizontal,if heading {7} else {5});
    line.append(&picture(action(label),if heading {20} else {16}));
    let title=gtk::Label::new(Some(label));
    if heading {title.add_css_class("heading");}
    line.append(&title);
    line
}
pub(super) fn button(label:&str)->gtk::Button {
    let button=gtk::Button::new();
    button.add_css_class("tf-file-button");
    button.set_child(Some(&caption(label,false)));
    button.set_tooltip_text(Some(label));
    button
}

#[test]
fn file_categories() {
    assert_eq!(kind("logs.sql",true,false).0,"folder-symbolic");
    assert_eq!((kind("folder",true,true),kind("file.sql",false,true).0),(("folder-symbolic","violet"),"insert-link-symbolic"));
    assert_eq!(kind("archive.LOG.GZ",false,false).0,"package-x-generic-symbolic");
    assert_eq!(kind("db.SQL",false,false).0,"drive-multidisk-symbolic");
    assert_eq!(kind("service.log.2",false,false).0,"view-list-symbolic");
    assert_eq!(kind("plain",false,false).1,"default");
}
