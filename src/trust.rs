// Runs in the SSH_ASKPASS subprocess. OpenSSH owns the live connection,
// compares the answer to its key, and updates its configured known_hosts.
use gtk::{glib, prelude::*};

fn first_use(prompt: &str) -> Option<(&str, &str, &str)> {
    let (header, rest) = prompt.split_once('\n')?;
    let host = header.strip_prefix("The authenticity of host '")?
        .strip_suffix("' can't be established.")?;
    let (key, tail) = rest.split_once('\n')?;
    let key = key.strip_suffix('.').unwrap_or(key);
    let (algorithm, fingerprint) = key.split_once(" key fingerprint is ")
        .or_else(|| key.split_once(" key fingerprint is: "))?;
    let hash = fingerprint.strip_prefix("SHA256:")?;
    if host.is_empty() || host.len() > 1024 || !host.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
        || algorithm.is_empty() || !algorithm.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        || hash.len() != 43 || !hash.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
        || tail.trim_end().lines().last()? != "Are you sure you want to continue connecting (yes/no/[fingerprint])?"
    {
        return None;
    }
    Some((host, algorithm, fingerprint))
}

pub fn answer(prompt: &str) -> Option<&str> {
    let (host, algorithm, fingerprint) = first_use(prompt)?;
    gtk::init().ok()?;
    crate::icons::apply_override();
    let dialog = gtk::Window::builder()
        .title("TermForge · Verify SSH host key")
        .modal(true).default_width(550).build();
    let body = crate::padded(gtk::Orientation::Vertical, 12, 18);
    let heading = gtk::Label::new(Some("Trust this SSH host?"));
    heading.add_css_class("title-2");
    heading.set_xalign(0.);
    body.append(&heading);
    let field = |text: &str, selectable: bool| {
        let label = gtk::Label::new(Some(text));
        label.set_xalign(0.);
        label.set_wrap(true);
        label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        label.set_max_width_chars(62);
        label.set_selectable(selectable);
        if selectable { label.add_css_class("monospace"); }
        body.append(&label);
    };
    field(host, true);
    field(&format!("{algorithm} fingerprint"), false);
    field(fingerprint, true);
    field("Compare this fingerprint with a trusted source before accepting. A jump host and the destination each have their own key.", false);
    let details = gtk::Expander::new(Some("OpenSSH details and other known addresses"));
    let text = gtk::Label::new(Some(prompt));
    text.set_selectable(true);
    text.set_xalign(0.);
    text.set_wrap(true);
    text.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    text.set_max_width_chars(62);
    let scroll = gtk::ScrolledWindow::builder().min_content_height(160)
        .hscrollbar_policy(gtk::PolicyType::Never).child(&text).build();
    details.set_child(Some(&scroll));
    body.append(&details);
    let actions = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    actions.set_halign(gtk::Align::End);
    let cancel = gtk::Button::with_label("Cancel");
    let accept = gtk::Button::with_label("Accept and remember");
    actions.append(&cancel);
    actions.append(&accept);
    body.append(&actions);
    dialog.set_child(Some(&body));
    dialog.set_default_widget(Some(&cancel));
    crate::escape_cancels(&dialog, &cancel);

    // This is a standalone askpass process. Only an explicit acceptance
    // releases the fingerprint to the waiting SSH client.
    let wait = glib::MainLoop::new(None, false);
    let accepted = std::rc::Rc::new(std::cell::Cell::new(false));
    let choice = accepted.clone();
    let done = wait.clone();
    accept.connect_clicked(move |_| {
        choice.set(true);
        done.quit();
    });
    let done = wait.clone();
    cancel.connect_clicked(move |_| done.quit());
    let done = wait.clone();
    dialog.connect_close_request(move |_| {
        done.quit();
        glib::Propagation::Stop
    });
    dialog.present();
    cancel.grab_focus();
    wait.run();
    dialog.destroy();
    accepted.get().then_some(fingerprint)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_first_use_can_be_approved() {
        let fp = format!("SHA256:{}", "a".repeat(43));
        let host = "[lab.invalid]:2222 (<no hostip for proxy command>)";
        let prompt = format!("The authenticity of host '{host}' can't be established.\nED25519 key fingerprint is {fp}.\nThis host key is known by the following other names/addresses:\n    ~/.ssh/known_hosts:7: alias\nAre you sure you want to continue connecting (yes/no/[fingerprint])? ");
        assert_eq!(first_use(&prompt), Some((host, "ED25519", fp.as_str())));
        let alternate = prompt.replace("fingerprint is ", "fingerprint is: ").replace(".\nThis", "\nThis");
        assert_eq!(first_use(&alternate), Some((host, "ED25519", fp.as_str())));
        for bad in [prompt.replace(&fp, "SHA256:short"), prompt.replace("yes/no", "no"),
            format!("WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!\n{prompt}"),
            "demo@host's password:".into(), "Enter passphrase for key:".into()] {
            assert!(first_use(&bad).is_none());
        }
    }
}
