use super::*;
use std::{cell::Cell, process::{Command, Stdio}, time::{Duration, Instant}};

const ACTION: &str = "io.github.danielbgto.termforge.reveal-password";
const CHANGED: &str = "Entry unavailable or changed. Unlock your wallet and refresh.";
const DENIED: &str = "Authentication cancelled or unavailable. Check the TermForge RPM and desktop authentication agent.";

fn authorize() -> ResultOf<()> {
    let stat = std::fs::read_to_string("/proc/self/stat").map_err(|_| DENIED)?;
    // Field 22, counting from the state after the parenthesized process name.
    let start = stat.rsplit_once(") ").and_then(|(_, tail)| tail.split_whitespace().nth(19))
        .and_then(|s| s.parse::<u64>().ok()).ok_or(DENIED)?;
    let subject = format!("{},{start},{}", std::process::id(), unsafe { libc::getuid() });
    let status = Command::new("/usr/bin/pkcheck")
        .args(["--action-id", ACTION, "--process", subject.as_str(), "--allow-user-interaction"])
        .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
        .status().map_err(|_| DENIED)?;
    if status.success() { Ok(()) } else { Err(DENIED.into()) }
}

struct Secret(Vec<u8>);
impl Drop for Secret {
    fn drop(&mut self) { self.0.fill(0); }
}

fn selected(wallet: &Inventory, key: &str) -> ResultOf<(String,String)> {
    let mut matches = wallet.entries.iter().filter(|e| e.key == key);
    let e = matches.next().ok_or(CHANGED)?;
    if wallet.unknown != 0 || key.is_empty() || matches.next().is_some() || e.locked ||
        e.login.is_empty() || !matches!(e.port.parse::<u16>(), Ok(1..)) {
        return Err(CHANGED.into());
    }
    Ok((e.login.clone(), e.port.clone()))
}

fn read_one(key: String) -> ResultOf<Secret> {
    let (login,port) = selected(&scan().map_err(|_| CHANGED)?, &key)?;
    let out = Command::new(auth::TOOL).arg("lookup").args(auth::attrs(&key,&login,&port))
        .stdin(Stdio::null()).stderr(Stdio::null()).output().map_err(|_| CHANGED)?;
    let secret = Secret(out.stdout);
    if !out.status.success() || secret.0.is_empty() || secret.0.len() > 1024 ||
        std::str::from_utf8(&secret.0).map_or(true, |s| s.chars().any(char::is_control)) {
        return Err("Cannot display this entry as a single line of text.".into());
    }
    Ok(secret)
}

fn current(panel: &Panel, link: &Link) -> bool {
    panel.win.upgrade().is_some() && link.endpoint().is_ok() &&
        links(&panel.ui.db).is_ok_and(|list| list.contains(link))
}

pub(super) fn show(panel: &Rc<Panel>, link: Link) {
    let Some(parent) = panel.win.upgrade() else { return };
    if !current(panel,&link) { panel.notice.set_text(CHANGED); return; }
    let win = gtk::Window::builder().transient_for(&parent).modal(true)
        .destroy_with_parent(true).title("Show password").default_width(430).build();
    crate::icons::window(&win);
    let body = crate::padded(Vertical,10,16);
    win.set_child(Some(&body));
    body.append(&text(&link.description()));
    let note = text("Waiting for desktop authentication…");
    body.append(&note);
    let value = text("");
    value.set_selectable(false);
    value.set_use_markup(false);
    value.set_focusable(false);
    value.set_wrap_mode(gtk::pango::WrapMode::Char);
    value.add_css_class("monospace");
    body.append(&value);
    let close = gtk::Button::with_label("Close");
    let copy = gtk::Button::with_label("Copy password");
    copy.set_sensitive(false);
    copy.set_tooltip_text(Some("Your clipboard manager may retain a copy."));
    let actions = gtk::Box::new(Horizontal, 8);
    actions.set_halign(gtk::Align::End);
    actions.append(&copy);
    actions.append(&close);
    body.append(&actions);
    let shown = value.clone();
    let status = note.clone();
    let viewer = win.downgrade();
    copy.connect_clicked(move |button| {
        if !viewer.upgrade().is_some_and(|w| w.is_active() && w.is_mapped()) { return; }
        let visible = shown.text();
        if visible.is_empty() { return; }
        gtk::prelude::WidgetExt::clipboard(button).set_text(visible.as_str());
        status.set_text("Copied. TermForge will leave the password on the clipboard.");
    });
    crate::escape_cancels(&win,&close);
    let weak = win.downgrade();
    close.connect_clicked(move |_| if let Some(w) = weak.upgrade() { w.close(); });
    let clear = value.clone();
    win.connect_unmap(move |_| clear.set_text(""));
    // The authentication agent temporarily owns focus. Arm dismissal only
    // after focus returns and before starting the individual wallet request.
    let armed = Rc::new(Cell::new(false));
    let active = armed.clone();
    let clear = value.clone();
    win.connect_notify_local(Some("is-active"),move |w,_| {
        if active.get() && !w.is_active() { clear.set_text(""); w.close(); }
    });
    win.present();
    let weak = win.downgrade();
    let owner = Rc::downgrade(panel);
    files::worker(authorize,move |result| {
        if !weak.upgrade().is_some_and(|w| w.is_mapped()) { return; }
        if let Err(e) = result { note.set_text(&e); return; }
        let deadline = Instant::now() + Duration::from_secs(2);
        note.set_text("Waiting for the password window…");
        glib::timeout_add_local(Duration::from_millis(60),move || {
            use glib::ControlFlow::{Break,Continue};
            let Some(w) = weak.upgrade().filter(|w| w.is_mapped()) else { return Break };
            if Instant::now() >= deadline { w.close(); return Break; }
            if !w.is_active() { return Continue; }
            let Some(panel) = owner.upgrade() else { w.close(); return Break };
            if !current(&panel,&link) { note.set_text(CHANGED); return Break; }
            armed.set(true);
            note.set_text("Checking the selected wallet entry…");
            let (weak,owner,link,note,value) =
                (weak.clone(),owner.clone(),link.clone(),note.clone(),value.clone());
            let copy = copy.clone();
            let key = link.key.clone();
            files::worker(move || read_one(key),move |result| {
                let Some(w) = weak.upgrade().filter(|w| w.is_mapped() && w.is_active()) else { return };
                if !owner.upgrade().is_some_and(|p| current(&p,&link)) { w.close(); return; }
                match result {
                    Err(e) => note.set_text(&e),
                    Ok(secret) => {
                        note.set_text("Closes in 15 seconds or when you switch windows. Esc closes now.");
                        value.set_text(std::str::from_utf8(&secret.0).unwrap_or_default());
                        copy.set_sensitive(true);
                        glib::timeout_add_local_once(Duration::from_secs(15),move || {
                            if let Some(w) = weak.upgrade() { value.set_text(""); w.close(); }
                        });
                    }
                }
            });
            Break
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_unique_unlocked_reference_is_eligible() {
        let entry = || Entry { key:"test".into(), login:"test@example.invalid".into(),
            port:"22".into(), label:String::new(), locked:false };
        let mut wallet = Inventory { status:String::new(), entries:vec![entry()], unknown:0 };
        assert!(selected(&wallet,"test").is_ok());
        assert!(selected(&wallet,"other").is_err());
        wallet.unknown = 1;
        assert!(selected(&wallet,"test").is_err());
        wallet.unknown = 0;
        wallet.entries[0].locked = true;
        assert!(selected(&wallet,"test").is_err());
        wallet.entries.push(entry());
        assert!(selected(&wallet,"test").is_err());
    }
}
