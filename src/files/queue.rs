use super::*;

pub(super) struct Job {
    pub files: Vec<gio::File>,
    pub dest: gio::File,
    pub target: String,
    pub i: usize,
}

impl Job {
    fn summary(&self) -> String {
        let name=self.files.first().and_then(|f| f.basename()).unwrap_or_default();
        let other=if self.files.len()>1 {format!(" +{}",self.files.len()-1)} else {String::new()};
        format!("{} · {}{} → {}",if self.i==1 {"Upload"} else {"Download"},name.display(),other,self.target)
    }
}

impl Browser {
    pub(super) fn submit(self:&Rc<Self>, files:Vec<gio::File>, i:usize) -> bool {
        if self.busy.get() {self.message("Wait for the folder change");return false;}
        if files.is_empty() {self.message("Select files or folders first");return false;}
        if !self.panes.iter().all(|p| p.ready.get()) {self.message("Wait for both folders to load");return false;}
        let dest=self.panes[i].dir.borrow().clone();
        let Some(m)=self.mount.borrow().clone() else {return false};
        if !m.live() {self.message("SSHFS disconnected · click Reconnect");return false;}
        let root=gio::File::for_path(&m.path);
        let remote_dest=dest.equal(&root) || dest.has_prefix(&root);
        if (i==1)!=remote_dest || files.iter().any(|f| !f.is_native() || f.equal(&root) ||
            if i==1 {f.has_prefix(&root) || root.has_prefix(f)} else {!f.has_prefix(&root)}) {
            self.message("Copy between this server and the local computer only");return false;
        }
        let target=self.panes[i].path.text().to_string();
        self.jobs.borrow_mut().push_back(Job{files,dest,target,i});
        self.advance();
        true
    }
    pub(super) fn advance(self:&Rc<Self>) {
        if !self.paused.get() && self.cancel.borrow().is_none() {
            let next=self.jobs.borrow_mut().pop_front();
            if let Some(job)=next {
                self.running.replace(job.summary());
                self.run_job(job);
            }
        }
        self.update_queue();
    }
    pub(super) fn update_queue(&self) {
        let mut lines=Vec::new();
        if self.cancel.borrow().is_some() {lines.push(format!("Active · {}",self.running.borrow()));}
        for (n,j) in self.jobs.borrow().iter().enumerate() {
            lines.push(format!("{}. {}",n+1,j.summary()));
        }
        let count=lines.len();
        if lines.is_empty() {lines.push("No transfers pending".into());}
        self.queue_label.set_text(&lines.join("\n"));
        let heading=format!("Transfers · {count}{}",if self.paused.get() {" · paused"} else {""});
        self.queue_view.set_label_widget(Some(&icons::caption(&heading,false)));
    }
}

pub(super) fn view(b:&Rc<Browser>) {
    let v=padded(Vertical,4,4);
    b.queue_label.set_xalign(0.0);
    b.queue_label.set_wrap(true);
    b.queue_label.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    v.append(&gtk::ScrolledWindow::builder().min_content_height(72).child(&b.queue_label)
        .hscrollbar_policy(gtk::PolicyType::Never).build());
    let bar=gtk::Box::new(Horizontal,4);
    button(&bar,"Resume queue",b,|b| {b.paused.set(false);b.advance();});
    button(&bar,"Clear waiting",b,|b| {
        b.jobs.borrow_mut().clear();
        b.paused.set(false);
        b.update_queue();
    });
    v.append(&bar);
    b.queue_view.set_child(Some(&v));
    b.update_queue();
}
