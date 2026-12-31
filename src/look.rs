// Light or dark windows on request, also when the desktop has its own colours.
//
// Plasma writes the colours of its current scheme to ~/.config/gtk-4.0. They
// win over the theme, so GTK's light or dark switch alone changes nothing. A
// choice in TermForge therefore also puts back the theme's own colours.
use gtk::{gdk,gio,glib,prelude::*};
use std::cell::{Cell,RefCell};

const NAME:&str="gtk-theme-name";
// Probe at runtime so GTK 4.10 builds work on newer desktops too.
const SCHEME:&str="gtk-interface-color-scheme";
const LEGACY:&str="gtk-application-prefer-dark-theme";

thread_local! {
    static DONE:Cell<Option<i32>>=const {Cell::new(None)};
    static WATCHED:Cell<bool>=const {Cell::new(false)};
    static BUSY:Cell<bool>=const {Cell::new(false)};
    static PINNED:RefCell<Option<(String,gio::Resource)>>=const {RefCell::new(None)};
    static COLOURS:RefCell<Option<gtk::CssProvider>>=const {RefCell::new(None)};
}

// Some desktops use a separate dark theme, which has no light variant.
fn family(name:&str)->&str {
    let cut=name.len().saturating_sub(5);
    if cut>0 && name.get(cut..).is_some_and(|end|end.eq_ignore_ascii_case("-dark")) {&name[..cut]} else {name}
}

fn definitions(css:&str)->String {
    css.lines().map(str::trim).filter(|l|l.starts_with("@define-color") && l.ends_with(';')).fold(String::new(),|s,l|s+l+"\n")
}

// Breeze paints its menu bar with "header" colours that only Plasma defines, and
// the theme file does not. Without them the bar keeps the colour of the Plasma
// scheme. Breeze uses the same values for its title bar, so take those.
fn complete(colours:String)->String {
    let name=|line:&str|line.split_whitespace().nth(1).map(str::to_owned);
    let known:std::collections::HashSet<_>=colours.lines().filter_map(name).collect();
    let mut all=colours.clone();
    let mut add=|target:String,source:&str|if !known.contains(&target) {
        all+=&format!("@define-color {target} @{source};\n");
    };
    for source in &known {
        if let Some(rest)=source.strip_prefix("theme_titlebar_") {add(format!("theme_header_{rest}"),source);}
    }
    if known.contains("insensitive_base_fg_color_breeze") {
        add("placeholder_text_color_breeze".into(),"theme_unfocused_text_color_breeze");
    }
    all
}

// Some themes have only an empty or unfinished part for GTK 4. The window would be
// transparent and without any spacing.
fn complete_theme(css:&str)->bool {
    ["window","button","menubar","padding","background"].iter().all(|part|css.contains(part))
}

// The packed files of a theme, from the same places and in the same order as GTK.
fn packed(name:&str,folders:&[std::path::PathBuf],minor:u32)->Option<std::path::PathBuf> {
    if name.is_empty() || name.contains('/') {return None;}
    folders.iter().flat_map(|folder|(0..=minor/2).rev().map(move |v|folder.join(name).join(format!("gtk-4.{}",v*2))))
        .find(|dir|dir.join("gtk.css").is_file()).map(|dir|dir.join("gtk.gresource")).filter(|file|file.is_file())
}

// Themes such as Yaru and Arc keep their style sheet in a packed file. GTK 4.22 can
// drop that file when it loads the theme again after a change of the settings, and
// then draws no theme at all. So TermForge keeps the file of the current theme.
// The result is true if the theme has a new file.
fn pin(name:&str)->bool {
    if PINNED.with(|p|p.borrow().as_ref().is_some_and(|(old,_)|old==name)) {return false;}
    let mut folders=vec![glib::user_data_dir().join("themes"),glib::home_dir().join(".themes")];
    folders.extend(glib::system_data_dirs().into_iter().map(|dir|dir.join("themes")));
    let new=packed(name,&folders,gtk::minor_version()).and_then(|file|gio::Resource::load(file).ok());
    if let Some(resource)=&new {gio::resources_register(resource);}
    let found=new.is_some();
    let old=PINNED.with(|p|p.replace(new.map(|resource|(name.to_owned(),resource))));
    if let Some((_,resource))=old {gio::resources_unregister(&resource);}
    found
}

fn sheet(name:&str,variant:Option<&str>)->String {
    let theme=gtk::CssProvider::new();
    theme.load_named(name,variant);
    theme.to_str().to_string()
}

// Use GTK's own theme instead of a broken one, and keep a dark desktop dark.
fn guard(settings:&gtk::Settings) {
    if std::env::var_os("GTK_THEME").is_some_and(|v|!v.is_empty()) {return;}
    let follow=DONE.with(Cell::get)==Some(0);
    let name=settings.property::<Option<glib::GString>>(NAME).unwrap_or_default();
    if pin(&name) {
        // GTK may have lost the theme already. Any change of this setting loads it again.
        settings.set_property(LEGACY,!settings.property::<bool>(LEGACY));
        settings.reset_property(LEGACY);
    }
    let plain=sheet(&name,None);
    let good=complete_theme(&plain) && complete_theme(&sheet(&name,Some("dark")));
    // GTK shows its own light theme for a dark theme that it does not have.
    let dark=name.to_ascii_lowercase().contains("dark") && (!good || family(&name)=="Adwaita" || plain==sheet("Default",None));
    if !good {
        eprintln!("The desktop theme {name} is not complete for GTK 4. TermForge uses the GTK theme.");
        settings.set_property(NAME,"Default");
    }
    if follow && dark {darken(settings,true);}
}

// Newer versions of GTK have the first setting. They still need the second one to
// load the separate dark file of a theme. GTK also derives values from the theme
// name, so set that before and the first setting last.
fn darken(settings:&gtk::Settings,dark:bool) {
    settings.set_property(LEGACY,dark);
    if let Some(property)=settings.find_property(SCHEME) {
        if let Some(value)=glib::EnumClass::with_type(property.value_type())
            .and_then(|class|class.to_value_by_nick(if dark {"dark"} else {"light"})) {
            settings.set_property_from_value(SCHEME,&value);
        }
    }
}

fn reset_scheme(settings:&gtk::Settings) {
    settings.reset_property(LEGACY);
    if settings.find_property(SCHEME).is_some() {settings.reset_property(SCHEME);}
}

// 0 follows the desktop, 1 is light and 2 is dark.
pub fn apply(choice:i32) {
    if DONE.with(|d|d.replace(Some(choice)))==Some(choice) {return;}
    let (Some(settings),Some(display))=(gtk::Settings::default(),gdk::Display::default()) else {return};
    // Start from the desktop's own values each time.
    if let Some(old)=COLOURS.with(|c|c.take()) {gtk::style_context_remove_provider_for_display(&display,&old);}
    BUSY.with(|b|b.set(true));
    settings.reset_property(NAME);
    reset_scheme(&settings);
    guard(&settings);
    // The desktop can change its theme while TermForge runs.
    if !WATCHED.with(|w|w.replace(true)) {settings.connect_notify_local(Some(NAME),|settings,_|{
        if BUSY.with(|b|b.replace(true)) {return;}
        if DONE.with(Cell::get)==Some(0) {reset_scheme(settings);}
        guard(settings);
        BUSY.with(|b|b.set(false));
    });}
    let name=settings.property::<Option<glib::GString>>(NAME).unwrap_or_default();
    let base=family(&name);
    let dark=choice==2;
    if matches!(choice,1|2) {
        if base!=name.as_str() {pin(base);settings.set_property(NAME,base);}
        darken(&settings,dark);
    }
    BUSY.with(|b|b.set(false));
    if !matches!(choice,1|2) {return;}

    let theme=gtk::CssProvider::new();
    theme.load_named(base,dark.then_some("dark"));
    let colours=gtk::CssProvider::new();
    colours.load_from_string(&complete(definitions(theme.to_str().as_str())));
    // Just above the user's own style sheet.
    gtk::style_context_add_provider_for_display(&display,&colours,gtk::STYLE_PROVIDER_PRIORITY_USER+1);
    COLOURS.with(|c|c.replace(Some(colours)));
}

#[test]
fn header_colours_come_from_the_title_bar() {
    let all=complete("@define-color theme_titlebar_background_breeze #eee;\n".into());
    assert!(all.contains("@define-color theme_header_background_breeze @theme_titlebar_background_breeze;"));
    // A theme that has its own header colours keeps them.
    let own="@define-color theme_titlebar_x #eee;\n@define-color theme_header_x #ddd;\n";
    assert_eq!(complete(own.into()),own);
    assert_eq!(complete("@define-color a #fff;\n".into()),"@define-color a #fff;\n");
}

#[test]
fn theme_names_and_colours() {
    assert_eq!(family("Breeze-Dark"),"Breeze");
    assert_eq!(family("Adwaita-dark"),"Adwaita");
    assert_eq!(family("Breeze"),"Breeze");
    assert_eq!(family("-dark"),"-dark");
    assert_eq!(family("Sötét"),"Sötét");
    assert_eq!(definitions("@define-color a #fff;\nbutton {\n  color: red;\n}\n@define-color b @a;\n"),
        "@define-color a #fff;\n@define-color b @a;\n");
}

#[test]
fn unfinished_themes() {
    assert!(!complete_theme(""));
    assert!(!complete_theme("@define-color window_bg_color #fff;\nbutton { padding: 1px; }\n"));
    assert!(complete_theme("window { background-color: #fff; }\nmenubar, button { padding: 1px; }\n"));
}

#[test]
fn packed_theme_files() {
    let dir=std::env::temp_dir().join(format!("tf-look-{}",std::process::id()));
    let (one,two)=(dir.join("one"),dir.join("two"));
    for theme in [one.join("Plain/gtk-4.0"),two.join("Plain/gtk-4.0"),two.join("Arc/gtk-4.0"),two.join("Arc/gtk-4.14")] {
        std::fs::create_dir_all(&theme).unwrap();
        std::fs::write(theme.join("gtk.css"),"").unwrap();
    }
    for file in ["Plain/gtk-4.0","Arc/gtk-4.0","Arc/gtk-4.14"] {std::fs::write(two.join(file).join("gtk.gresource"),"").unwrap();}
    let folders=[one,two.clone()];
    assert_eq!(packed("Arc",&folders,22),Some(two.join("Arc/gtk-4.14/gtk.gresource")));
    assert_eq!(packed("Arc",&folders,10),Some(two.join("Arc/gtk-4.0/gtk.gresource")));
    // The first theme with this name wins, and it is not packed.
    assert_eq!(packed("Plain",&folders,22),None);
    assert!(packed("",&folders,22).is_none() && packed("../two/Arc",&folders,22).is_none() && packed("Nope",&folders,22).is_none());
    std::fs::remove_dir_all(dir).unwrap();
}
