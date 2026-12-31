// Linux PTY relay for the built-in highlighter. Runs before GTK initialization.
use std::{env,fs::File,io::{self,IsTerminal,Read,Write},os::fd::{AsRawFd,FromRawFd},
          os::unix::process::{CommandExt,ExitStatusExt},process::{self,Command},time::{Duration,Instant}};
use crate::{engine,highlight::{Filter,Rules}};

pub const FLAG:&str="--termforge-highlight";

pub fn entry() {
    let flag=env::args().nth(1).unwrap_or_default();
    if (flag!=FLAG && flag!=crate::record::FLAG)
        || !io::stdout().is_terminal() || !io::stdin().is_terminal() { return; }
    process::exit(run().unwrap_or_else(|e|{
        eprintln!("TermForge terminal relay failed ({e}). Check logging and highlighting settings.");
        1
    }));
}

fn check(n:libc::c_int)->io::Result<()> {
    if n<0 {Err(io::Error::last_os_error())} else {Ok(())}
}

struct Restore(libc::termios);
impl Drop for Restore {
    fn drop(&mut self) {unsafe {libc::tcsetattr(0,libc::TCSANOW,&self.0);}}
}

fn size()->io::Result<libc::winsize> {
    unsafe {
        let mut ws:libc::winsize=std::mem::zeroed();
        check(libc::ioctl(0,libc::TIOCGWINSZ,&mut ws))?;
        Ok(ws)
    }
}

// A new window size, the end of the program and a change of the highlighting switch
// arrive as signals. So a session without output needs no processor time.
fn signals()->io::Result<File> {
    unsafe {
        let mut set:libc::sigset_t=std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for s in [libc::SIGWINCH,libc::SIGCHLD] {libc::sigaddset(&mut set,s);}
        check(libc::sigprocmask(libc::SIG_BLOCK,&set,std::ptr::null_mut()))?;
        let fd=libc::signalfd(-1,&set,libc::SFD_NONBLOCK|libc::SFD_CLOEXEC);
        check(fd)?;
        Ok(File::from_raw_fd(fd))
    }
}

fn run()->io::Result<i32> {
    let mut args=env::args_os().skip(2);
    let mut native=env::args().nth(1).as_deref()==Some(FLAG);
    let mut writer=None;
    if !native {
        let data=args.next().ok_or_else(||io::Error::other("missing recording plan"))?;
        let plan:crate::record::Plan=serde_json::from_slice(data.as_encoded_bytes()).map_err(io::Error::other)?;
        native=args.next().as_deref()==Some(std::ffi::OsStr::new("1"));
        match crate::record::Writer::new(plan.clone()) {
            Ok(w)=>writer=Some(w),
            Err(e)=>{plan.fail();eprintln!("Recording unavailable: {e}");}
        }
    }
    let rules=native.then(Rules::load);
    for note in rules.iter().flat_map(|r|&r.notes).take(3) {eprintln!("Highlighting: {note}");}
    let program=args.next().ok_or_else(||io::Error::other("missing program"))?;
    // Before the first look at the size and the switch, so that no change gets lost.
    let signals=signals()?;
    let ws=size()?;
    let (master,slave,original)=unsafe {
        let mut attrs:libc::termios=std::mem::zeroed();
        check(libc::tcgetattr(0,&mut attrs))?;
        let (mut m,mut s)=(-1,-1);
        check(libc::openpty(&mut m,&mut s,std::ptr::null_mut(),&attrs,&ws))?;
        (File::from_raw_fd(m),File::from_raw_fd(s),attrs)
    };
    let fd=master.as_raw_fd();
    let _restore=Restore(original);
    let switch=env::var_os(engine::SWITCH).map(std::path::PathBuf::from);
    let mut cmd=Command::new(program);
    cmd.env_remove(engine::SWITCH);
    cmd.args(args).stdin(slave.try_clone()?).stdout(slave.try_clone()?).stderr(slave);
    unsafe {
        check(libc::fcntl(fd,libc::F_SETFD,libc::FD_CLOEXEC))?;
        let flags=libc::fcntl(fd,libc::F_GETFL);
        check(flags)?;
        check(libc::fcntl(fd,libc::F_SETFL,flags|libc::O_NONBLOCK))?;
        let mut raw=original;
        libc::cfmakeraw(&mut raw);
        check(libc::tcsetattr(0,libc::TCSANOW,&raw))?;
        // Only async-signal-safe syscalls between fork and exec.
        cmd.pre_exec(|| {
            let mut none:libc::sigset_t=std::mem::zeroed();
            libc::sigemptyset(&mut none);
            check(libc::sigprocmask(libc::SIG_SETMASK,&none,std::ptr::null_mut()))?;
            check(libc::setsid())?;
            check(libc::ioctl(0,libc::TIOCSCTTY,0))
        });
    }
    let mut child=cmd.spawn()?;
    drop(cmd); // Release the parent's copies of the slave.
    let result=pump(master,signals,ws,&mut child,rules.map(Filter::new),writer,switch);
    if !matches!(result,Ok(true)) {
        let _=child.kill();
    }
    let status=child.wait()?;
    result?;
    Ok(status.code().unwrap_or_else(||128+status.signal().unwrap_or(1)))
}

// Progress lines are erased and written again many times each second. The filter
// holds back the new text for a moment, because it may continue. Without the text,
// the terminal would show an empty line. So both go out together, after this time
// at the latest.
const TOGETHER:Duration=Duration::from_millis(16);

// Output that erases a part of the screen or moves up. Colours do not count.
fn redraws(data:&[u8])->bool {
    let mut rest=data;
    while let Some(at)=rest.windows(2).position(|w|w==b"\x1b[") {
        rest=&rest[at+2..];
        match rest.iter().find(|b|(64..=126).contains(*b)) {
            Some(b'J'|b'K'|b'A'|b'F'|b'H'|b'f'|b'd'|b'L'|b'M'|b'P'|b'X')=>return true,
            Some(_)=>(),
            None=>return false,
        }
    }
    false
}

fn pump(mut master:File,mut signals:File,mut old:libc::winsize,child:&mut process::Child,mut filter:Option<Filter>,mut writer:Option<crate::record::Writer>,switch:Option<std::path::PathBuf>)->io::Result<bool> {
    let fd=master.as_raw_fd();
    let mut checked=Instant::now();
    let mut kept=None::<Instant>;
    let mut look=true;
    let mut gone=false;
    let mut input=[0u8;8192];
    let mut output=[0u8;16384];
    let mut painted=Vec::with_capacity(32768);
    let (mut first,mut end)=(0,0);
    let mut stdout=io::stdout().lock();
    loop {
        let mut poll=[
            libc::pollfd{fd:0,events:if first==end {libc::POLLIN} else {0},revents:0},
            libc::pollfd{fd,events:libc::POLLIN | if first<end {libc::POLLOUT} else {0},revents:0},
            libc::pollfd{fd:signals.as_raw_fd(),events:libc::POLLIN,revents:0},
        ];
        // Text that waits for more goes out after a moment. After the program has ended,
        // its last output still arrives. Otherwise wait until something happens.
        let timeout=match &filter {Some(f) if f.waiting()=>if f.typing() {5} else {16},_ if gone=>120,_=>-1};
        let timeout=kept.map_or(timeout,|t|timeout.min(TOGETHER.saturating_sub(t.elapsed()).as_millis() as i32));
        let n=unsafe {libc::poll(poll.as_mut_ptr(),poll.len() as libc::nfds_t,timeout)};
        if n<0 {
            let e=io::Error::last_os_error();
            if e.kind()==io::ErrorKind::Interrupted {continue;}
            return Err(e);
        }
        if poll[0].revents & (libc::POLLHUP|libc::POLLERR|libc::POLLNVAL)!=0 {return Ok(false);}
        if poll[2].revents!=0 {
            while signals.read(&mut [0;1024]).is_ok_and(|n|n>0) {}
            gone=gone || child.try_wait()?.is_some();
            look=true;
        }
        let now=size()?;
        if (old.ws_row,old.ws_col,old.ws_xpixel,old.ws_ypixel)!=
           (now.ws_row,now.ws_col,now.ws_xpixel,now.ws_ypixel) {
            unsafe {check(libc::ioctl(fd,libc::TIOCSWINSZ,&now))?;}
            old=now;
        }
        // The toolbar turns highlighting on or off in this session.
        if let (Some(f),Some(path),true)=(&mut filter,&switch,std::mem::take(&mut look)) {
            if let Some(on)=engine::read(path) {f.enable(on);}
        }
        let mut done=false;
        if poll[1].revents & (libc::POLLIN|libc::POLLHUP|libc::POLLERR)!=0 {
            match master.read(&mut output) {
                Ok(0)=>done=true,
                Ok(len)=>{
                    if let Some(w)=&mut writer {w.output(&output[..len]);}
                    // Changed rules apply to the next output, also if that never pauses.
                    if let Some(f)=filter.as_mut().filter(|_|checked.elapsed().as_secs()>=2) {f.refresh();checked=Instant::now();}
                    if let Some(f)=&mut filter {f.push(&output[..len],&mut painted);}
                    else {painted.extend_from_slice(&output[..len]);}
                },
                Err(e) if e.raw_os_error()==Some(libc::EIO)=>done=true,
                Err(e) if matches!(e.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted)=>{},
                Err(e)=>return Err(e),
            }
        } else if n==0 && gone {done=true;}
        if let Some(f)=&mut filter {
            if done {f.finish(&mut painted);} else if n==0 {f.idle(&mut painted);}
        }
        if let Some(f)=filter.as_mut().filter(|f|!done && f.waiting() && painted.len()<65536 && redraws(&painted)) {
            if kept.get_or_insert_with(Instant::now).elapsed()<TOGETHER {
                // Keep it until the text is complete.
            } else {f.idle(&mut painted);kept=None;}
        } else {kept=None;}
        if !painted.is_empty() && kept.is_none() {
            stdout.write_all(&painted)?;
            stdout.flush()?;
            painted.clear();
        }
        if done {return Ok(true);}
        // Nonblocking writes allow the shell to produce output during large pastes.
        if poll[0].revents & libc::POLLIN!=0 {
            let len=unsafe {libc::read(0,input.as_mut_ptr().cast(),input.len())};
            if len<0 {
                let e=io::Error::last_os_error();
                if e.kind()==io::ErrorKind::Interrupted {continue;}
                return Err(e);
            }
            if len==0 {return Ok(false);}
            first=0;
            end=len as usize;
        }
        if first<end && poll[1].revents & libc::POLLOUT!=0 {
            match master.write(&input[first..end]) {
                Ok(len)=>{input[first..first+len].fill(0);first+=len;},
                Err(e) if matches!(e.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::Interrupted)=>{},
                Err(e)=>return Err(e),
            }
        }
    }
}

#[test]
fn output_that_draws_again() {
    for text in ["\r\x1b[K","\x1b[2K12%","a\x1b[31mb\x1b[1A","\x1b[H\x1b[J"] {assert!(redraws(text.as_bytes()),"{text:?}");}
    for text in ["","plain\r\n","\x1b[1;31mred\x1b[0m\r\n","12%\r","\x1b[?25l","\x1b[","\x1b[3"] {assert!(!redraws(text.as_bytes()),"{text:?}");}
}
