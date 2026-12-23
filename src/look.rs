// Light or dark windows on request, also when the desktop has its own colours.
//
// Plasma writes the colours of its current scheme to ~/.config/gtk-4.0. They
// win over the theme, so GTK's light or dark switch alone changes nothing. A
// choice in TermForge therefore also puts back the theme's own colours.
use gtk::{gdk,glib,prelude::*};
use std::cell::{Cell,RefCell};

const NAME:&str="gtk-theme-name";

thread_local! {
    static DONE:Cell<Option<i32>>=const {Cell::new(None)};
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

// 0 follows the desktop, 1 is light and 2 is dark.
pub fn apply(choice:i32) {
    if DONE.with(|d|d.replace(Some(choice)))==Some(choice) {return;}
    let (Some(settings),Some(display))=(gtk::Settings::default(),gdk::Display::default()) else {return};
    // Probe at runtime so GTK 4.10 builds work on newer desktops too.
    let scheme="gtk-interface-color-scheme";
    let legacy="gtk-application-prefer-dark-theme";
    let property=settings.find_property(scheme);
    // Start from the desktop's own values each time.
    if let Some(old)=COLOURS.with(|c|c.take()) {gtk::style_context_remove_provider_for_display(&display,&old);}
    settings.reset_property(NAME);
    settings.reset_property(if property.is_some() {scheme} else {legacy});
    if !matches!(choice,1|2) {return;}

    let dark=choice==2;
    if let Some(property)=property {
        if let Some(value)=glib::EnumClass::with_type(property.value_type())
            .and_then(|class|class.to_value_by_nick(if dark {"dark"} else {"light"})) {
            settings.set_property_from_value(scheme,&value);
        }
    } else {settings.set_property(legacy,dark);}
    let name=settings.property::<Option<glib::GString>>(NAME).unwrap_or_default();
    let base=family(&name);
    if base!=name.as_str() {settings.set_property(NAME,base);}
    let theme=gtk::CssProvider::new();
    theme.load_named(base,dark.then_some("dark"));
    let colours=gtk::CssProvider::new();
    colours.load_from_data(&complete(definitions(theme.to_str().as_str())));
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
