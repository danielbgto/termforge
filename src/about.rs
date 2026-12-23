use gtk::{glib, prelude::*, Orientation::Vertical};

pub fn show(parent: &gtk::ApplicationWindow) {
    let win = gtk::Window::builder()
        .title("About TermForge").transient_for(parent).destroy_with_parent(true)
        .modal(true).default_width(620).default_height(420).build();
    crate::icons::window(&win);

    let stack = gtk::Stack::new();
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    let switcher = gtk::StackSwitcher::new();
    switcher.set_stack(Some(&stack));
    let header = gtk::HeaderBar::new();
    header.set_title_widget(Some(&switcher));
    win.set_titlebar(Some(&header));

    let about = crate::padded(Vertical, 6, 24);
    about.set_valign(gtk::Align::Center);
    about.set_halign(gtk::Align::Center);
    let logo = crate::icons::logo();
    logo.set_margin_bottom(10);
    about.append(&logo);
    let name = gtk::Label::new(None);
    name.set_markup("<span size='xx-large' weight='bold'>TermForge</span>");
    about.append(&name);
    let version = gtk::Label::new(None);
    version.set_markup(concat!("<span size='x-large' weight='600'>Version ", env!("CARGO_PKG_VERSION"), "</span>"));
    version.set_selectable(true);
    about.append(&version);

    let line = gtk::Separator::new(gtk::Orientation::Horizontal);
    line.set_halign(gtk::Align::Center);
    line.set_size_request(160, -1);
    line.set_margin_top(12);
    line.set_margin_bottom(12);
    about.append(&line);
    about.append(&gtk::Label::new(Some("Connection manager for Linux")));
    let tech = gtk::Label::new(Some("Rust   ·   GTK4   ·   VTE"));
    tech.add_css_class("dim-label");
    about.append(&tech);
    let license = gtk::Label::new(Some(env!("CARGO_PKG_LICENSE")));
    license.add_css_class("dim-label");
    license.set_margin_top(10);
    about.append(&license);
    let owner = gtk::Label::new(Some("Copyright © 2026 TermForge contributors"));
    owner.add_css_class("dim-label");
    about.append(&owner);
    let link = gtk::LinkButton::with_label(env!("CARGO_PKG_REPOSITORY"), "Website and source code");
    link.set_tooltip_text(Some(env!("CARGO_PKG_REPOSITORY")));
    about.append(&link);
    stack.add_titled(&about, Some("about"), "About");

    let page = crate::padded(Vertical, 12, 16);
    let heading = gtk::Label::new(Some(concat!("TermForge   ·   ", env!("CARGO_PKG_LICENSE"))));
    heading.add_css_class("heading");
    page.append(&heading);
    let text = gtk::TextView::builder().editable(false).cursor_visible(false)
        .wrap_mode(gtk::WrapMode::WordChar).left_margin(16).right_margin(16)
        .top_margin(14).bottom_margin(14).build();
    text.buffer().set_text(include_str!("../LICENSE"));
    let scroll = gtk::ScrolledWindow::builder().vexpand(true).has_frame(true)
        .hscrollbar_policy(gtk::PolicyType::Never).child(&text).build();
    page.append(&scroll);
    stack.add_titled(&page, Some("license"), "License");
    win.set_child(Some(&stack));

    let keys = gtk::EventControllerKey::new();
    let weak = win.downgrade();
    keys.connect_key_pressed(move |_, key, _, _| {
        if key == gtk::gdk::Key::Escape {
            if let Some(window) = weak.upgrade() { window.close(); }
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    win.add_controller(keys);
    win.present();
    // A focused selectable label starts with all its text marked.
    gtk::prelude::GtkWindowExt::set_focus(&win, None::<&gtk::Widget>);
    version.select_region(0, 0);
}
