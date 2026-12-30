use gtk::{gio,glib,prelude::*};
use std::{fs,io::{Read,Write},os::unix::fs::{MetadataExt,OpenOptionsExt,PermissionsExt},
          path::{Path,PathBuf},sync::mpsc,time::Duration};

#[derive(Clone,Copy,PartialEq,Debug)]
pub enum Choice { Stop, Skip, Replace, KeepBoth, SkipAll, ReplaceAll }

pub struct Question {
    pub path: PathBuf,
    pub incoming: i64,
    pub existing: u64,
    pub reply: mpsc::Sender<Choice>,
}

pub fn prompt(parent:&gtk::ApplicationWindow, q:Question, dest:&str) {
    let win = gtk::Window::builder().transient_for(parent).modal(true)
        .destroy_with_parent(true).title("File already exists").default_width(470).build();
    let body = crate::padded(gtk::Orientation::Vertical,12,18);
    win.set_child(Some(&body));
    let name = q.path.file_name().unwrap_or_default().to_string_lossy();
    let heading = gtk::Label::new(Some(&format!("“{name}” already exists")));
    heading.add_css_class("title-3");
    heading.set_wrap(true);
    heading.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    heading.set_max_width_chars(55);
    heading.set_xalign(0.0);
    body.append(&heading);
    let summary = gtk::Label::new(Some(&format!(
        "Destination  {dest}\nExisting file  {} bytes\nIncoming file  {} bytes\n\nKeep Both adds a number to the incoming filename. Skip All and Overwrite All apply only to file conflicts in this transfer.",
        q.existing,q.incoming)));
    summary.set_xalign(0.0);
    summary.set_wrap(true);
    summary.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    summary.set_max_width_chars(55);
    body.append(&summary);
    let bar = gtk::Box::new(gtk::Orientation::Horizontal,8);
    bar.set_halign(gtk::Align::End);
    body.append(&bar);
    let all = gtk::Box::new(gtk::Orientation::Horizontal,8);
    all.set_halign(gtk::Align::End);
    body.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
    body.append(&all);
    for (text,choice) in [
        ("Stop",Choice::Stop), ("Skip",Choice::Skip), ("Keep Both",Choice::KeepBoth),
        ("Overwrite",Choice::Replace), ("Skip All",Choice::SkipAll), ("Overwrite All",Choice::ReplaceAll)
    ] {
        let button = gtk::Button::with_label(text);
        if matches!(choice,Choice::ReplaceAll | Choice::SkipAll) {
            all.append(&button);
        } else {
            bar.append(&button);
        }
        if choice == Choice::Stop {
            win.set_default_widget(Some(&button));
            button.grab_focus();
        }
        if matches!(choice,Choice::Replace | Choice::ReplaceAll) {button.add_css_class("destructive-action");}
        let weak = win.downgrade();
        let reply = q.reply.clone();
        button.connect_clicked(move |_| {
            let _ = reply.send(choice);
            if let Some(w) = weak.upgrade() {w.close();}
        });
    }
    let keys = gtk::EventControllerKey::new();
    let weak = win.downgrade();
    keys.connect_key_pressed(move |_,key,_,_| {
        if key == gtk::gdk::Key::Escape {
            if let Some(w)=weak.upgrade() {w.close();}
            return glib::Propagation::Stop;
        }
        glib::Propagation::Proceed
    });
    win.add_controller(keys);
    win.connect_close_request(move |_| {
        let _ = q.reply.send(Choice::Stop);
        glib::Propagation::Proceed
    });
    win.present();
}

pub fn ask(sender:&mpsc::Sender<Question>,path:PathBuf,incoming:i64,existing:u64,
           cancel:&gio::Cancellable) -> Choice {
    let (reply,rx) = mpsc::channel();
    if sender.send(Question{path,incoming,existing,reply}).is_err() {return Choice::Stop;}
    while !cancel.is_cancelled() {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(choice) => return choice,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => (),
        }
    }
    Choice::Stop
}

fn identity(m:&fs::Metadata) -> (u64,u64,u64,i64,i64,i64,i64) {
    (m.dev(),m.ino(),m.len(),m.mtime(),m.mtime_nsec(),m.ctime(),m.ctime_nsec())
}

fn check_mode(actual:u32,requested:u32)->Result<(),String> {
    // FAT, exFAT and Windows shares report fixed modes such as 777. Refuse that
    // only for private files, which would otherwise become readable by others.
    if requested & 0o077 != 0 {return Ok(())}
    if actual & !requested & 0o777 != 0 {
        return Err(format!("Server granted broader permissions than requested ({:03o} instead of {:03o})",actual & 0o777,requested))
    }
    Ok(())
}

// Reading it with umask(2) would change it for a moment, also for other threads.
fn umask()->u32 {
    fs::read_to_string("/proc/self/status").ok()
        .and_then(|s|s.lines().find_map(|l|l.strip_prefix("Umask:")).and_then(|v|u32::from_str_radix(v.trim(),8).ok()))
        .unwrap_or(0o022)
}

// Keep incomplete bytes out of the destination namespace, including when
// creating a file for the first time. Dropping the staging file unlinks it.
fn stage(src:&Path,dest:&Path,mode:Option<u32>,upload:bool,cancel:&gio::Cancellable,
         progress:&mut dyn FnMut(i64,i64))->Result<tempfile::NamedTempFile,String>{
    let input=fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW|libc::O_NONBLOCK)
        .open(src).map_err(|e|e.to_string())?;
    let meta=input.metadata().map_err(|e|e.to_string())?;
    if !meta.is_file(){return Err("Expected a regular file".into())}
    // Bound a growing log to its initial length. EOF before that is still an error.
    let mut input=input.take(meta.len());
    // A new local file respects the umask, like any other. A replaced one keeps its mode.
    let limit=if upload || mode.is_some() {0} else {umask()};
    let mode=mode.unwrap_or(meta.mode()) & 0o777 & !limit;
    // Never grant extra owner permissions or let other users write the partial file.
    // Local staging stays private. Some servers accept mode only during creation.
    let initial=if upload {mode & 0o755} else {0o600};
    let mut temp=tempfile::Builder::new().prefix(".termforge-").suffix(".part")
        .permissions(fs::Permissions::from_mode(initial))
        .tempfile_in(dest.parent().ok_or("Missing destination folder")?).map_err(|e|e.to_string())?;
    if upload {
        check_mode(temp.as_file().metadata().map_err(|e|e.to_string())?.mode(),initial)?;
    }
    let mut buf=vec![0;256*1024];
    let mut done=0u64;
    loop {
        if cancel.is_cancelled(){return Err("Cancelled".into())}
        let n=input.read(&mut buf).map_err(|e|e.to_string())?;
        if n==0 {break}
        temp.write_all(&buf[..n]).map_err(|e|e.to_string())?;
        done+=n as u64;
        progress(done as i64,meta.len() as i64);
    }
    if done!=meta.len(){return Err("Source ended before its initial size was copied".into())}
    let output=temp.as_file();
    if let Err(e)=output.set_permissions(fs::Permissions::from_mode(mode)) {
        if !upload || !matches!(e.kind(),std::io::ErrorKind::Unsupported|std::io::ErrorKind::PermissionDenied) {
            return Err(e.to_string())
        }
    }
    if upload {
        check_mode(output.metadata().map_err(|e|e.to_string())?.mode(),mode)?;
    }
    output.sync_all().map_err(|e|e.to_string())?;
    // Send both times together for SFTP servers using paired atime/mtime.
    let times=fs::FileTimes::new()
        .set_accessed(meta.accessed().map_err(|e|e.to_string())?)
        .set_modified(meta.modified().map_err(|e|e.to_string())?);
    if let Err(e)=output.set_times(times) {
        // Some SFTP servers allow uploads but prohibit changes to timestamps.
        if !matches!(e.kind(),std::io::ErrorKind::Unsupported|std::io::ErrorKind::PermissionDenied)
            && e.raw_os_error()!=Some(libc::EINVAL) {
            return Err(format!("Cannot preserve file times · {e}"))
        }
    }
    if cancel.is_cancelled(){return Err("Cancelled".into())}
    Ok(temp)
}

pub fn replace(src:&Path, dest:&Path, original:&fs::Metadata, upload:bool, cancel:&gio::Cancellable,
               progress:&mut dyn FnMut(i64,i64)) -> Result<(),String> {
    let temp=stage(src,dest,Some(original.mode()),upload,cancel,progress)?;
    let now=fs::symlink_metadata(dest).map_err(|e|e.to_string())?;
    if !now.is_file() || identity(&now)!=identity(original) {
        return Err("Destination changed. Check it and try again.".into());
    }
    if cancel.is_cancelled(){return Err("Cancelled".into())}
    temp.persist(dest).map(|_|()).map_err(|e|format!("Cannot replace by rename · {e}"))
}

// Prefer atomic no-replace. Some SSHFS mounts reject both RENAME_NOREPLACE
// and hard links. Reserve an unused name only after all data has been staged.
type PublishError=(std::io::Error,tempfile::NamedTempFile);
fn publish(temp:tempfile::NamedTempFile,dest:&Path,mount:Option<&crate::mount::Mount>,cancel:&gio::Cancellable)->Result<(),PublishError> {
    match temp.persist_noclobber(dest) {
        Ok(_)=>Ok(()),
        Err(e) if e.error.kind()==std::io::ErrorKind::Unsupported || matches!(e.error.raw_os_error(),Some(libc::EOPNOTSUPP | libc::ENOSYS |
            libc::EINVAL | libc::EPERM | libc::EACCES | libc::EXDEV | libc::EMLINK)) =>
            publish_reserved(e.file,dest,mount,cancel),
        Err(e)=>Err((e.error,e.file)),
    }
}

fn publish_reserved(temp:tempfile::NamedTempFile,dest:&Path,mount:Option<&crate::mount::Mount>,cancel:&gio::Cancellable)->Result<(),PublishError> {
    let reservation=match fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(dest) {
        Ok(file)=>file,
        Err(error)=>return Err((error,temp)),
    };
    let original=match reservation.metadata() {
        Ok(m)=>identity(&m),
        Err(error)=>return Err((error,temp)),
    };
    drop(reservation);
    // Never remove a name that no longer refers to our empty reservation.
    let unchanged=||fs::symlink_metadata(dest).is_ok_and(|m|
        m.is_file() && m.len()==0 && identity(&m)==original);
    if !unchanged() {
        return Err((std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,"Destination changed during publication"),temp))
    }
    if cancel.is_cancelled(){
        if unchanged(){let _=fs::remove_file(dest);}
        return Err((std::io::ErrorKind::Interrupted.into(),temp))
    }
    match temp.persist(dest) {
        Ok(_)=>Ok(()),
        Err(e)=>{
            if !unchanged(){return Err((e.error,e.file))}
            if let Err(error)=fs::remove_file(dest){return Err((error,e.file))}
            // Only a managed upload can use plain SFTP rename. Local rename
            // could silently replace a concurrent creator. Fail closed on I/O errors.
            if !replacement_refused(&e.error) ||
                !mount.is_some_and(|m|dest.starts_with(&m.path) && m.live()) {
                return Err((e.error,e.file))
            }
            retry_plain(e.file,dest,cancel)
        }
    }
}

fn replacement_refused(error:&std::io::Error)->bool{
    matches!(error.kind(),std::io::ErrorKind::AlreadyExists |
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::Unsupported)
}

fn retry_plain(temp:tempfile::NamedTempFile,dest:&Path,cancel:&gio::Cancellable)->Result<(),PublishError>{
    match fs::symlink_metadata(dest) {
        Ok(_)=>return Err((std::io::ErrorKind::AlreadyExists.into(),temp)),
        Err(error) if error.kind()!=std::io::ErrorKind::NotFound=>return Err((error,temp)),
        Err(_)=>()
    }
    if cancel.is_cancelled(){return Err((std::io::ErrorKind::Interrupted.into(),temp))}
    // The final race is decided by the server's non-replacing SFTP rename.
    temp.persist(dest).map(|_|()).map_err(|e|(e.error,e.file))
}

pub fn create(src:&gio::File,dest:&Path,mount:Option<&crate::mount::Mount>,cancel:&gio::Cancellable,
              progress:&mut dyn FnMut(i64,i64))->Result<(),String>{
    let input=src.path().ok_or("Missing source path")?;
    let temp=stage(&input,dest,None,mount.is_some(),cancel,progress)?;
    publish(temp,dest,mount,cancel).map_err(|(e,_)|format!("Cannot publish new file · {e}"))
}

#[derive(Default)]
pub struct Batch {
    remembered: Option<Choice>,
    pub skipped: usize,
    pub renamed: usize,
}

impl Batch {
    pub fn decide(&mut self, prompt: impl FnOnce() -> Choice) -> Choice {
        let action = match self.remembered.unwrap_or_else(prompt) {
            Choice::SkipAll => {
                self.remembered = Some(Choice::Skip);
                Choice::Skip
            }
            Choice::ReplaceAll => {
                self.remembered = Some(Choice::Replace);
                Choice::Replace
            }
            other => other,
        };
        match action {
            Choice::Skip => self.skipped += 1,
            Choice::KeepBoth => self.renamed += 1,
            _ => (),
        }
        action
    }
}

fn numbered(path:&Path, index:u32) -> PathBuf {
    let mut name = path.file_stem().unwrap_or_default().to_os_string();
    name.push(format!(" ({index})"));
    if let Some(ext) = path.extension() {
        name.push(".");
        name.push(ext);
    }
    path.with_file_name(name)
}

pub fn keep_both(src:&gio::File, dest:&Path, mount:Option<&crate::mount::Mount>, cancel:&gio::Cancellable,
                 progress:&mut dyn FnMut(i64,i64)) -> Result<PathBuf,String> {
    let input=src.path().ok_or("Missing source path")?;
    let mut temp=stage(&input,dest,None,mount.is_some(),cancel,progress)?;
    for index in 1..=10000 {
        if cancel.is_cancelled() {return Err("Cancelled".into());}
        let candidate=numbered(dest,index);
        match publish(temp,&candidate,mount,cancel) {
            Ok(_) => return Ok(candidate),
            Err((e,file)) if e.kind()==std::io::ErrorKind::AlreadyExists => temp=file,
            Err((e,_)) => return Err(e.to_string()),
        }
    }
    Err("No free numbered filename found".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restricted_server_rules(){
        assert!(check_mode(0o600,0o644).is_ok());
        assert!(check_mode(0o644,0o600).is_err());
        assert!(check_mode(0o600,0o400).is_err());
        assert!(replacement_refused(&std::io::Error::from_raw_os_error(libc::EPERM)));
        for code in [libc::EIO,libc::ENOSPC,libc::EROFS,libc::ETIMEDOUT] {
            assert!(!replacement_refused(&std::io::Error::from_raw_os_error(code)));
        }
        let dir=tempfile::tempdir().unwrap();
        let src=dir.path().join("source");
        fs::write(&src,b"complete").unwrap();
        let dest=dir.path().join("target");
        let c=gio::Cancellable::new();
        let temp=stage(&src,&dest,None,true,&c,&mut |_,_|{}).unwrap();
        fs::write(&dest,b"other").unwrap();
        let (e,temp)=retry_plain(temp,&dest,&c).unwrap_err();
        assert_eq!(e.kind(),std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&dest).unwrap(),b"other");
        fs::remove_file(&dest).unwrap();
        c.cancel();
        let (e,temp)=retry_plain(temp,&dest,&c).unwrap_err();
        assert_eq!(e.kind(),std::io::ErrorKind::Interrupted);
        assert!(!dest.exists());
        retry_plain(temp,&dest,&gio::Cancellable::new()).unwrap();
        assert_eq!(fs::read(&dest).unwrap(),b"complete");
    }

    #[test]
    fn growing_log_and_linkless_publication(){
        let dir=tempfile::tempdir().unwrap();
        let src=dir.path().join("live.log");
        let dest=dir.path().join("uploaded.log");
        let initial=vec![42u8;600_000];
        fs::write(&src,&initial).unwrap();
        let stamp=std::time::UNIX_EPOCH+std::time::Duration::from_secs(1_600_000_000);
        fs::OpenOptions::new().write(true).open(&src).unwrap().set_modified(stamp).unwrap();
        let c=gio::Cancellable::new();
        let temp=stage(&src,&dest,None,false,&c,&mut |_,_|{
            fs::OpenOptions::new().append(true).open(&src).unwrap().write_all(b"later").unwrap();
        }).unwrap();
        assert!(src.metadata().unwrap().len()>initial.len() as u64);
        publish_reserved(temp,&dest,None,&c).unwrap();
        assert_eq!(fs::read(&dest).unwrap(),initial);
        assert_eq!(dest.metadata().unwrap().modified().unwrap(),stamp);

        let other=stage(&src,&dest,None,false,&c,&mut |_,_|{}).unwrap();
        let (err,file)=publish_reserved(other,&dest,None,&c).unwrap_err();
        assert_eq!(err.kind(),std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&dest).unwrap(),initial);
        publish_reserved(file,&numbered(&dest,1),None,&c).unwrap();
        assert_eq!(fs::read(numbered(&dest,1)).unwrap(),fs::read(&src).unwrap());
    }

    #[test]
    fn new_local_files_respect_the_umask(){
        let dir=tempfile::tempdir().unwrap();
        let (src,dest)=(dir.path().join("a"),dir.path().join("b"));
        fs::write(&src,b"x").unwrap();
        fs::set_permissions(&src,fs::Permissions::from_mode(0o777)).unwrap();
        let c=gio::Cancellable::new();
        let mode=|mode,upload|stage(&src,&dest,mode,upload,&c,&mut |_,_|{}).unwrap().as_file().metadata().unwrap().mode() & 0o777;
        assert_eq!(mode(None,false),0o777 & !umask());
        assert_eq!(mode(None,true),0o777);
        assert_eq!(mode(Some(0o664),false),0o664);
    }

    #[test]
    fn truncated_source_does_not_publish(){
        let dir=tempfile::tempdir().unwrap();
        let src=dir.path().join("input");
        fs::write(&src,vec![42u8;600_000]).unwrap();
        let dest=dir.path().join("output");
        let c=gio::Cancellable::new();
        assert!(create(&gio::File::for_path(&src),&dest,None,&c,&mut |_,_|{
            fs::File::create(&src).unwrap();
        }).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(),1);
    }

    #[test]
    fn interrupted_and_concurrent_creates(){
        let dir=tempfile::tempdir().unwrap();
        let input=dir.path().join("input");
        fs::write(&input,vec![42u8;512*1024]).unwrap();
        let src=gio::File::for_path(input);
        let dest=dir.path().join("out");
        for both in [false,true] {
            let c=gio::Cancellable::new();
            let mut stop=|_,_|c.cancel();
            if both {assert!(keep_both(&src,&dest,None,&c,&mut stop).is_err());}
            else {assert!(create(&src,&dest,None,&c,&mut stop).is_err());}
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(),1);
        }
        let c=gio::Cancellable::new();
        assert!(create(&src,&dest,None,&c,&mut |_,_|fs::write(&dest,b"other").unwrap()).is_err());
        assert_eq!(fs::read(&dest).unwrap(),b"other");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(),2);
    }
    #[test]
    fn numbered_names() {
        for (original, renamed) in [("report.csv","report (2).csv"),(".env",".env (2)"),
            ("notes","notes (2)"),("a/Σ data.txt","a/Σ data (2).txt")] {
            assert_eq!(numbered(Path::new(original),2),PathBuf::from(renamed));
        }
    }
    #[test]
    fn decisions_are_scoped_to_one_transfer() {
        for (all,single) in [(Choice::SkipAll,Choice::Skip),(Choice::ReplaceAll,Choice::Replace)] {
            let mut batch = Batch::default();
            assert_eq!(batch.decide(||Choice::KeepBoth),Choice::KeepBoth);
            assert_eq!(batch.decide(||all),single);
            assert_eq!(batch.decide(||panic!("unexpected second prompt")),single);
            assert_eq!(batch.renamed,1);
            assert_eq!(batch.skipped,if single==Choice::Skip {2} else {0});
            assert_eq!(Batch::default().decide(||Choice::Stop),Choice::Stop);
        }
    }
}

