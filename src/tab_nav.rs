use gtk::{glib, prelude::*, Orientation::{Horizontal, Vertical}};
use std::{cell::Cell, rc::Rc};

fn adjacent(index: u32, count: u32, dx: f64, dy: f64) -> Option<u32> {
    let delta = if dx.abs() > dy.abs() { dx } else { dy };
    if delta > 0.0 && index + 1 < count { Some(index + 1) }
    else if delta < 0.0 { index.checked_sub(1) }
    else { None }
}

pub fn select(book: &gtk::Notebook, page: &gtk::Widget) {
    // Look up the live position, even if another tab closed or moved.
    let Some(index) = book.page_num(page) else { return };
    book.set_current_page(Some(index));
    if page.has_css_class("termforge-terminal") {
        let _ = gtk::prelude::WidgetExt::activate_action(page, "session.focus-tab", None);
    }
}

// Install on headers only. Terminal, browser and file views keep their own scrolling.
pub fn wheel(header: &gtk::Box, book: impl Fn() -> Option<gtk::Notebook> + 'static) {
    let flags = gtk::EventControllerScrollFlags::BOTH_AXES | gtk::EventControllerScrollFlags::DISCRETE;
    let scroll = gtk::EventControllerScroll::new(flags);
    scroll.set_propagation_phase(gtk::PropagationPhase::Capture);
    scroll.connect_scroll(move |controller, dx, dy| {
        if controller.current_event_state().intersects(gtk::gdk::ModifierType::CONTROL_MASK) {
            return glib::Propagation::Proceed;
        }
        let Some(book) = book() else { return glib::Propagation::Proceed };
        if let Some(i) = book.current_page().and_then(|i| adjacent(i, book.n_pages(), dx, dy)) {
            if let Some(page) = book.nth_page(Some(i)) { select(&book, &page); }
        }
        glib::Propagation::Stop
    });
    header.add_controller(scroll);
}

// Ctrl and the wheel zoom. A touchpad sends many small movements, so they add
// up to whole steps. Returns +1 for each step in and -1 for each step out.
pub fn zoom_wheel(widget: &impl IsA<gtk::Widget>, step: impl Fn(i32) + 'static) {
    let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::VERTICAL);
    scroll.set_propagation_phase(gtk::PropagationPhase::Capture);
    let total = Rc::new(Cell::new(0.0f64));
    let reset = total.clone();
    scroll.connect_scroll_begin(move |_| reset.set(0.0));
    let reset = total.clone();
    scroll.connect_scroll_end(move |_| reset.set(0.0));
    scroll.connect_scroll(move |controller, _, dy| {
        let mods = controller.current_event_state() & gtk::accelerator_get_default_mod_mask();
        if mods != gtk::gdk::ModifierType::CONTROL_MASK || dy == 0.0 {
            return glib::Propagation::Proceed;
        }
        let units = if controller.unit() == gtk::gdk::ScrollUnit::Surface { dy / 50.0 } else { dy };
        let (sum, steps) = add(total.get(), units);
        total.set(sum);
        for _ in 0..steps.abs() { step(steps.signum()); }
        glib::Propagation::Stop
    });
    widget.add_controller(scroll);
}

// Up is negative and zooms in. A change of direction starts again from zero.
fn add(sum: f64, units: f64) -> (f64, i32) {
    let mut sum = if sum * units < 0.0 { 0.0 } else { sum } + units;
    let mut steps = 0;
    while sum <= -1.0 { sum += 1.0; steps += 1; }
    while sum >= 1.0 { sum -= 1.0; steps -= 1; }
    (sum, steps)
}

#[test]
fn wheel_steps() {
    assert_eq!(add(0.0, -1.0), (0.0, 1));
    assert_eq!(add(0.0, 3.0), (0.0, -3));
    // A touchpad: small movements add up, and a turn does not count old ones.
    let mut sum = 0.0;
    let mut steps = 0;
    for _ in 0..24 { let (s, n) = add(sum, -2.0 / 50.0); sum = s; steps += n; }
    assert_eq!(steps, 0);
    for _ in 0..3 { let (s, n) = add(sum, -2.0 / 50.0); sum = s; steps += n; }
    assert_eq!(steps, 1);
    assert_eq!(add(-0.9, 0.5).1, 0);
    assert_eq!(add(0.25, 0.25), (0.5, 0));
}

pub fn title(book: &gtk::Notebook, page: &gtk::Widget) -> Option<gtk::Label> {
    book.tab_label(page)?.first_child()?.next_sibling()?.downcast().ok()
}

// Where the protocol stands in a tab title that this app made: before the name,
// after it or not at all.
pub fn arrange(title: &str, mode: i32) -> String {
    for kind in ["SSH", "RDP", "VNC", "CMD", "Files"] {
        let Some(rest) = title.strip_prefix(kind) else { continue };
        for between in [" · ", " - "] {
            let Some(name) = rest.strip_prefix(between).filter(|n| !n.is_empty()) else { continue };
            return match mode { 1 => format!("{name}{between}{kind}"), 2 => name.to_owned(), _ => title.to_owned() };
        }
    }
    title.to_owned()
}

#[test]
fn protocol_moves_in_titles() {
    assert_eq!(arrange("SSH · web 1", 0), "SSH · web 1");
    assert_eq!(arrange("SSH · web 1", 1), "web 1 · SSH");
    assert_eq!(arrange("SSH - 192.0.2.1", 2), "192.0.2.1");
    assert_eq!(arrange("Files · web 1", 1), "web 1 · Files");
    for text in ["Local", "SSH", "SSH · ", "SSHD · x", "me@host"] { assert_eq!(arrange(text, 2), text); }
}

// Open the list of tabs. It is the last widget after the tabs.
pub fn find(book: &gtk::Notebook) {
    if let Some(shelf) = crate::shelf::shown(book) {
        if shelf.menu().is_mapped() { shelf.menu().popup(); }
        return;
    }
    let Some(end) = book.action_widget(gtk::PackType::End) else { return };
    let menu = end.clone().downcast::<gtk::MenuButton>().ok().or_else(|| end.last_child().and_downcast());
    if let Some(menu) = menu.filter(|m| m.is_mapped()) { menu.popup(); }
}

pub fn install(book: &gtk::Notebook, extra: Option<&gtk::Button>) {
    let menu = list(book);
    if let Some(button) = extra {
        let row = gtk::Box::new(Horizontal, 2);
        row.append(button);
        row.append(&menu);
        book.set_action_widget(&row, gtk::PackType::End);
    } else { book.set_action_widget(&menu, gtk::PackType::End); }
}

// The button that opens the list of tabs.
pub fn list(book: &gtk::Notebook) -> gtk::MenuButton {
    let menu = gtk::MenuButton::builder().icon_name("pan-down-symbolic")
        .tooltip_text("Find an open tab").build();
    menu.add_css_class("flat");
    let popup = gtk::Popover::new();
    // Themes have rules for the close buttons of tabs. They must not reach the list.
    popup.add_css_class("tf-tab-list");
    let body = crate::padded(Vertical, 6, 6);
    let entry = gtk::Entry::builder().placeholder_text("Find by title or #number").build();
    body.append(&entry);
    let list = gtk::Box::new(Vertical, 1);
    let scroll = gtk::ScrolledWindow::builder().min_content_width(330)
        .propagate_natural_height(true).propagate_natural_width(true)
        .hscrollbar_policy(gtk::PolicyType::Never).child(&list).build();
    body.append(&scroll);
    let empty = gtk::Label::new(Some("No matching tabs"));
    empty.add_css_class("dim-label");
    body.append(&empty);
    popup.set_child(Some(&body));
    let rows = list.clone();
    let no_match = empty.clone();
    entry.connect_changed(move |field| {
        let query = field.text().trim().to_lowercase();
        let mut row = rows.first_child();
        let mut any = false;
        while let Some(item) = row {
            let found = item.tooltip_text().is_some_and(|s| matches_tab(&s, &query));
            item.set_visible(found);
            any |= found;
            row = item.next_sibling();
        }
        no_match.set_visible(!any);
    });
    let rows = list.clone();
    entry.connect_activate(move |_| {
        let mut row = rows.first_child();
        while let Some(item) = row {
            if item.is_visible() {
                if let Ok(button) = item.downcast::<gtk::Button>() { button.emit_clicked(); }
                break;
            }
            row = item.next_sibling();
        }
    });
    entry.connect_map(|field| { field.grab_focus(); });
    let weak = book.downgrade();
    popup.connect_show(move |pop| {
        let Some(book) = weak.upgrade() else { return };
        while let Some(old) = list.first_child() { list.remove(&old); }
        for i in 0..book.n_pages() {
            let Some(page) = book.nth_page(Some(i)) else { continue };
            let Some(header) = book.tab_label(&page) else { continue };
            let Some(slot) = header.first_child() else { continue };
            let Some(label) = slot.next_sibling().and_then(|w| w.downcast::<gtk::Label>().ok()) else { continue };
            let title = label.tooltip_text().unwrap_or_else(|| label.text());
            let button = gtk::Button::new();
            button.add_css_class("flat");
            button.set_tooltip_text(Some(&format!("#{}  {}", i + 1, title)));
            let row = gtk::Box::new(Horizontal, 8);
            let number = gtk::Label::new(Some(&format!("{:02}", i + 1)));
            number.add_css_class("dim-label");
            row.append(&number);
            row.append(&crate::terminal::tab_image(slot.widget_name().as_str()));
            let text = gtk::Label::new(Some(&title));
            text.set_hexpand(true);
            text.set_xalign(0.);
            // The list is as wide as its longest title, within reason.
            text.set_ellipsize(gtk::pango::EllipsizeMode::Middle);
            text.set_max_width_chars(110);
            for class in ["tf-activity", "tf-ended", "tf-partial"] {
                if label.has_css_class(class) { text.add_css_class(class); }
            }
            row.append(&text);
            if book.current_page() == Some(i) {
                text.add_css_class("heading");
                row.append(&gtk::Image::from_icon_name("object-select-symbolic"));
            }
            button.set_child(Some(&row));
            let (tabs, target, popup) = (book.downgrade(), page.downgrade(), pop.downgrade());
            button.connect_clicked(move |_| {
                if let Some(pop) = popup.upgrade() { pop.popdown(); }
                if let (Some(book), Some(page)) = (tabs.upgrade(), target.upgrade()) {
                    select(&book, &page);
                }
            });
            list.append(&button);
        }
        if let Some(row) = list.first_child() {
            let rows = crate::terminal::option("tab_rows").unwrap_or(12);
            scroll.set_max_content_height((row.measure(Vertical, -1).1 + list.spacing()) * rows);
        }
        entry.set_text("");
        empty.set_visible(list.first_child().is_none());
        scroll.vadjustment().set_value(0.);
    });
    menu.set_popover(Some(&popup));
    menu
}

fn matches_tab(description: &str, query: &str) -> bool {
    if query.starts_with('#') {
        description.split_whitespace().next() == Some(query)
    } else {
        description.to_lowercase().contains(query)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wheel_stops_at_edges() {
        assert_eq!(adjacent(0, 3, 0., -1.), None);
        assert_eq!(adjacent(2, 3, 1., 0.), None);
        assert_eq!(adjacent(1, 3, -1., 0.), Some(0));
        assert_eq!(adjacent(1, 3, 0., 1.), Some(2));
    }
    #[test]
    fn repeated_titles() {
        assert!(matches_tab("#11  Local", "local"));
        assert!(!matches_tab("#11  Local", "#1"));
        assert!(matches_tab("#11  Local", "#11"));
    }
}

// Keep page identities across reorder and skip pages closed since the last switch.
fn previous(current: u32, order: impl Iterator<Item=u32>) -> Option<u32> {
    order.into_iter().find(|&n| n != current)
}

fn number(key: char) -> Option<u32> {
    match key {
        '1'..='9' => Some(key as u32 - '1' as u32),
        '0' => Some(9),
        _ => None,
    }
}

// A key that types or moves the cursor needs Ctrl, Alt or Super. Alone it would
// no longer reach a terminal or a text field.
pub fn usable(text: &str) -> bool {
    gtk::accelerator_parse(text).is_some_and(|(key, mods)| gtk::accelerator_valid(key, mods) && free(key, mods))
}
fn free(key: gtk::gdk::Key, mods: gtk::gdk::ModifierType) -> bool {
    use gtk::gdk::{Key, ModifierType as M};
    mods.intersects(M::CONTROL_MASK | M::ALT_MASK | M::SUPER_MASK | M::META_MASK | M::HYPER_MASK)
        || (Key::F1..=Key::F35).contains(&key)
        || matches!(key, Key::Insert | Key::Pause | Key::Print | Key::Scroll_Lock | Key::Menu | Key::Help)
        || glib::translate::IntoGlib::into_glib(key) >> 16 == 0x1008 // media keys
}

thread_local! {
    static DEFAULTS: std::cell::RefCell<Vec<(&'static str, &'static str)>> = const { std::cell::RefCell::new(Vec::new()) };
}
pub fn defaults(list: Vec<(&'static str, &'static str)>) { DEFAULTS.with(|d| d.replace(list)); }

// Keys that belong to the program in a terminal. GTK would otherwise use them
// first: F10 and Alt+letter for the menu bar, the others for shortcuts. A remote
// desktop also gets the rest, except combinations such as Ctrl+Shift+W.
fn program_key(key: gtk::gdk::Key, mods: gtk::gdk::ModifierType, remote: bool) -> bool {
    use gtk::gdk::{Key, ModifierType as M};
    if remote {
        // Copy and paste in a remote terminal. Here they would act on the console.
        let clipboard = mods == M::CONTROL_MASK | M::SHIFT_MASK && matches!(key.to_lower(), Key::c | Key::v);
        return clipboard || mods.is_empty() || mods == M::SHIFT_MASK || mods == M::CONTROL_MASK || mods == M::ALT_MASK;
    }
    if mods.is_empty() { return (Key::F1..=Key::F12).contains(&key); }
    (mods == M::CONTROL_MASK || mods == M::ALT_MASK) && key.to_unicode().is_some_and(char::is_alphabetic)
}

// Full screen must also work in a terminal, to leave it again. The same is true
// for a shortcut that the user chose.
fn kept(id: &str, default: &str, current: &str, key: gtk::gdk::Key, mods: gtk::gdk::ModifierType) -> bool {
    let Some((code, set)) = gtk::accelerator_parse(current) else { return false };
    code.to_lower() == key.to_lower() && set == mods
        && (id == "fullscreen" || gtk::accelerator_parse(default) != Some((code, set)))
}

// Give such a key to the focused terminal or remote desktop.
fn pass(keys: &gtk::EventControllerKey, window: &gtk::ApplicationWindow, key: gtk::gdk::Key, mods: gtk::gdk::ModifierType) -> bool {
    let Some(focus) = gtk::prelude::GtkWindowExt::focus(window) else { return false };
    let remote = focus.has_css_class("tf-remote");
    // F2 renames the selected file there, and edits a connection elsewhere.
    let files = (key == gtk::gdk::Key::F2 && mods.is_empty())
        .then(|| if focus.has_css_class("tf-files") { Some(focus.clone()) } else { within(&focus, "tf-files") }).flatten();
    // It then gets every key, also those of this app.
    let all = focus.has_css_class("tf-keys");
    if files.is_none() && !all && (!(remote || focus.is::<vte4::Terminal>()) || !program_key(key, mods, remote)) { return false; }
    let Some(app) = window.application() else { return false };
    let taken = DEFAULTS.with(|d| d.borrow().iter().any(|(id, default)| {
        app.accels_for_action(&format!("win.{id}")).iter().any(|current| kept(id, default, current, key, mods))
    }));
    !taken && keys.forward(&files.unwrap_or(focus))
}

// The action of a shortcut that is greyed out now.
fn idle(ui: &crate::Ui, window: &gtk::ApplicationWindow, key: gtk::gdk::Key, mods: gtk::gdk::ModifierType) -> Option<&'static str> {
    let app = window.application()?;
    let id = DEFAULTS.with(|d| d.borrow().iter().map(|&(id, _)| id).find(|id| {
        app.accels_for_action(&format!("win.{id}")).iter().filter_map(|a| gtk::accelerator_parse(a.as_str()))
            .any(|(code, set)| code.to_lower() == key.to_lower() && set == mods)
    }))?;
    // Something may have changed since the last look.
    crate::available::update(ui);
    (!window.is_action_enabled(id)).then_some(id)
}

fn within(widget: &gtk::Widget, class: &str) -> Option<gtk::Widget> {
    let parent = widget.parent()?;
    if parent.has_css_class(class) { Some(parent) } else { within(&parent, class) }
}

pub fn shortcuts(ui: &std::rc::Rc<crate::Ui>, window: &gtk::ApplicationWindow, book: &gtk::Notebook) {
    use gtk::gdk::{Key, ModifierType};
    use std::{cell::RefCell, rc::Rc};
    let recent = Rc::new(RefCell::new(Vec::<glib::WeakRef<gtk::Widget>>::new()));
    let history = recent.clone();
    book.connect_switch_page(move |_, page, _| {
        let mut pages = history.borrow_mut();
        pages.retain(|weak| weak.upgrade().is_some_and(|p| &p != page));
        pages.insert(0, page.downgrade());
    });
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let (weak, target, owner) = (Rc::downgrade(ui), book.downgrade(), window.downgrade());
    // GTK also keeps the release of a key that was handled here. A remote desktop
    // needs it, or the key stays down there.
    let passed = Rc::new(RefCell::new(std::collections::HashSet::<u32>::new()));
    let (down, frame) = (passed.clone(), window.downgrade());
    keys.connect_key_released(move |keys, _, code, _| {
        if !down.borrow_mut().remove(&code) { return; }
        if let Some(focus) = frame.upgrade().and_then(|w| gtk::prelude::GtkWindowExt::focus(&w)) {
            if focus.has_css_class("tf-remote") || focus.is::<vte4::Terminal>() { keys.forward(&focus); }
        }
    });
    keys.connect_key_pressed(move |keys, key, code, state| {
        let (Some(ui), Some(book), Some(window)) = (weak.upgrade(), target.upgrade(), owner.upgrade()) else { return glib::Propagation::Proceed };
        let (toggle, numbered) = ui.tab_keys.get();
        let mods = state & gtk::accelerator_get_default_mod_mask();
        let all = gtk::prelude::GtkWindowExt::focus(&window).is_some_and(|f| f.has_css_class("tf-keys"));
        let index = if all { None } else if toggle && mods == ModifierType::CONTROL_MASK && key == Key::Tab {
            book.current_page().and_then(|current| {
                previous(current, recent.borrow().iter()
                    .filter_map(|w| w.upgrade()).filter_map(|page| book.page_num(&page)))
            })
        } else if numbered && mods == ModifierType::ALT_MASK {
            key.to_unicode().and_then(number)
        } else { None };
        // Do not let a missing position select the last tab or eat shell input.
        let Some(page) = index.filter(|&i| i < book.n_pages()).and_then(|i|book.nth_page(Some(i)))
            else {
                if !pass(keys, &window, key, mods) {
                    // A shortcut that has nothing to do must not type into the terminal.
                    let Some(id) = idle(&ui, &window, key, mods) else { return glib::Propagation::Proceed };
                    ui.note.set_text(crate::available::reason(id));
                    let terminal = gtk::prelude::GtkWindowExt::focus(&window).is_some_and(|f| f.is::<vte4::Terminal>());
                    return if terminal { glib::Propagation::Stop } else { glib::Propagation::Proceed };
                }
                passed.borrow_mut().insert(code);
                return glib::Propagation::Stop;
            };
        select(&book, &page);
        glib::Propagation::Stop
    });
    window.add_controller(keys);
}

#[test]
fn shortcuts_leave_typing_alone() {
    use gtk::gdk::{Key, ModifierType as M};
    for (key, mods) in [(Key::n, M::CONTROL_MASK), (Key::Return, M::ALT_MASK), (Key::a, M::SUPER_MASK), (Key::F9, M::empty()),
        (Key::F5, M::SHIFT_MASK), (Key::Insert, M::SHIFT_MASK), (Key::AudioPlay, M::empty())] { assert!(free(key, mods), "{key:?}"); }
    for key in [Key::a, Key::Return, Key::Escape, Key::Tab, Key::space, Key::BackSpace, Key::Delete, Key::Up, Key::Home] {
        assert!(!free(key, M::empty()) && !free(key, M::SHIFT_MASK), "{key:?}");
    }
}

#[test]
fn terminal_programs_get_their_keys() {
    use gtk::gdk::{Key, ModifierType as M};
    let none = M::empty();
    for key in [Key::F1, Key::F2, Key::F9, Key::F10, Key::F12] { assert!(program_key(key, none, false)); }
    assert!(program_key(Key::n, M::CONTROL_MASK, false));
    assert!(program_key(Key::f, M::ALT_MASK, false));
    assert!(!program_key(Key::n, M::CONTROL_MASK | M::SHIFT_MASK, false));
    assert!(!program_key(Key::plus, M::CONTROL_MASK, false));
    assert!(program_key(Key::plus, M::CONTROL_MASK, true));
    assert!(!program_key(Key::w, M::CONTROL_MASK | M::SHIFT_MASK, true));
    assert!(program_key(Key::V, M::CONTROL_MASK | M::SHIFT_MASK, true));
    assert!(!program_key(Key::V, M::CONTROL_MASK | M::SHIFT_MASK, false));
}

#[test]
fn previous_uses_live_positions() {
    assert_eq!(previous(3, [3,0,1].into_iter()), Some(0));
    assert_eq!(previous(0, [0,3,1].into_iter()), Some(3));
    assert_eq!(previous(2, [2].into_iter()), None);
    assert_eq!(number('1'), Some(0));
    assert_eq!(number('9'), Some(8));
    assert_eq!(number('0'), Some(9));
    assert_eq!(number('a'), None);
}
