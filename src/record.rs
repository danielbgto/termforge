// Only the child PTY's output reaches this module. Never inspect input.
use gtk::glib;
use regex::Regex;
use std::{fs::{self,File,OpenOptions},io::{self,Write,BufWriter},os::unix::{fs::{OpenOptionsExt,DirBuilderExt,MetadataExt},io::AsRawFd},path::{Path,PathBuf},sync::LazyLock};

pub const FLAG:&str="--termforge-record";
#[derive(serde::Serialize,serde::Deserialize,Clone)]
pub struct Plan {
    pub base:PathBuf,pub title:String,pub host:String,pub logs:bool,pub commands:bool,
    pub ansi:bool,pub stamps:bool,pub exclude:String,
}
pub fn now()->String {
    glib::DateTime::now_local().and_then(|d|d.format("%Y-%m-%d %H:%M:%S")).map(|s|s.to_string()).unwrap_or_default()
}
pub fn private(dir:&Path)->io::Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let m=fs::symlink_metadata(dir)?;
    if !m.is_dir() || m.uid()!=unsafe{libc::geteuid()} || m.mode()&0o077!=0 {
        return Err(io::Error::other("Choose a private directory you own with mode 0700"));
    }
    Ok(())
}
fn create(path:PathBuf)->io::Result<File> {
    OpenOptions::new().create_new(true).write(true).mode(0o600).open(path)
}
impl Plan {
    pub fn file(&self,ext:&str)->PathBuf {self.base.with_extension(ext)}
    pub fn paused(&self)->bool {self.file("pause").exists()}
    pub fn toggle(&self)->io::Result<()> {
        if self.paused() {fs::remove_file(self.file("pause"))} else {create(self.file("pause")).map(drop)}
    }
    pub fn fail(&self) {let _=create(self.file("error"));}
}

static PROMPT:LazyLock<Regex>=LazyLock::new(||Regex::new(
    r"^(?:\[[^\]\r\n]{1,256}\]|[^\s@]+@[^\s]+?|[A-Za-z0-9._-]+(?::\S*)?)?[$#%>]\s+(.+)$").unwrap());
static SENSITIVE:LazyLock<Regex>=LazyLock::new(||Regex::new(
    r"(?i)(passw(?:or)?d|passphrase|secret|token|authorization:|api[_-]?key|/p:|--password|sshpass|://[^/\s:]+:[^/\s]+@|private key|(?:mysql|mysqldump)\b.*\s-p\S)").unwrap());

// A prompt that cannot be a part of a quoted or commented key: "> " and "# " can.
static KEY_OVER:LazyLock<Regex>=LazyLock::new(||Regex::new(
    r"^(?:(?:\[[^\]\r\n]{1,256}\]|[^\s@]+@[^\s]+?)[$#%>]|(?:[A-Za-z0-9._-]+(?::\S*)?)?[$%])\s").unwrap());
// RSA with 16384 bits has about 200 lines.
const KEY_LINES:u32=400;

#[derive(Default)]
struct Line {
    buf:Vec<u8>, ansi:Vec<u8>, esc:Vec<u8>, state:u8, alt:bool,
    mark:Option<usize>, skip:bool, edited:bool,
    // Lines since a private key began, until it ends.
    private:Option<u32>,
}
impl Line {
    fn clear(&mut self) {
        self.buf.clear();self.ansi.clear();self.mark=None;self.skip=false;self.edited=false;
    }
    fn push(&mut self,b:u8)->bool {
        if self.state!=0 {
            if self.esc.len()<4096 {self.esc.push(b);}
            self.state=match self.state {
                // ESC may include intermediate bytes, e.g. ESC ( B in sgr0.
                1=>match b {b'['=>2,b']'|b'P'|b'_'|b'^'=>3,0x20..=0x2f=>5,_=>0},
                5 if (0x20..=0x2f).contains(&b)=>5,
                5=>0,
                2 if (0x40..=0x7e).contains(&b)=>{
                    match self.esc.as_slice() {
                        b"[?1049h"|b"[?1047h"|b"[?47h"=>self.alt=true,
                        b"[?1049l"|b"[?1047l"|b"[?47l"=>self.alt=false,
                        seq if b==b'm' && seq.len()<128 && seq[1..seq.len()-1].iter().all(|v|v.is_ascii_digit()||b";:".contains(v))=>{
                            self.ansi.push(27);self.ansi.extend_from_slice(seq);
                        }
                        _ if b"ABCDEFGHfJKP".contains(&b)=>self.edited=true,
                        _=>()
                    }
                    0
                }
                3 if b==27=>4,
                3 if b==7=>0,
                4 if b==b'\\'=>0,
                4=>3,
                n=>n,
            };
            if self.state==0 {
                if self.esc.starts_with(b"]133;B") || self.esc.starts_with(b"]633;B") {self.mark=Some(self.buf.len());}
                self.esc.clear();
            }
            return false;
        }
        if b==27 {self.state=1;return false;}
        if self.alt {return false;}
        if b==b'\n' {return true;}
        if self.ansi.len()>=65536 {self.skip=true;}
        if self.skip {return false;}
        match b {
            8=>self.edited=true,
            9|32..=126|128..=255=>{self.buf.push(b);self.ansi.push(b);}
            _=>()
        }
        false
    }
    fn classify(&mut self,exclude:&[String])->(String,Option<String>) {
        if self.skip {return ("[oversized line omitted]".into(),None);}
        let s=String::from_utf8_lossy(&self.buf);
        if s.contains("-----BEGIN ") && s.contains("PRIVATE KEY") {self.private=Some(0);}
        else if let Some(lines)=self.private {
            // Without an END line, the next prompt ends the key, or a length that no key has.
            self.private=if lines>=KEY_LINES || self.mark.is_some() || KEY_OVER.is_match(&s) {None} else {Some(lines+1)};
        }
        if self.private.is_some() {
            if s.contains("-----END ") && s.contains("PRIVATE KEY") {self.private=None;}
            return ("[private key omitted]".into(),None);
        }
        if SENSITIVE.is_match(&s) || exclude.iter().any(|e|s.to_lowercase().contains(e.as_str())) {
            return ("[sensitive line omitted]".into(),None);
        }
        let cmd=if self.edited {None} else {
            self.mark.and_then(|m|s.get(m..)).or_else(||PROMPT.captures(&s)?.get(1).map(|m|m.as_str()))
                .map(str::trim).filter(|c|!c.is_empty() && c.len()<=4096 && !c.chars().any(char::is_control))
                .map(str::to_owned)
        };
        (s.into_owned(),cmd)
    }
}
pub struct Writer {
    plan:Plan,_meta:File,log:Option<BufWriter<File>>,history:Option<BufWriter<File>>,line:Line,paused:bool,
    excluded:Vec<String>,failed:bool,
}
impl Writer {
    pub fn new(plan:Plan)->io::Result<Self> {
        let mut meta=create(plan.file("meta"))?;
        if unsafe{libc::flock(meta.as_raw_fd(),libc::LOCK_EX|libc::LOCK_NB)}!=0 {return Err(io::Error::last_os_error());}
        let log=if plan.logs {Some(BufWriter::new(create(plan.file("log"))?))} else {None};
        let history=if plan.commands {Some(BufWriter::new(create(plan.file("cmd"))?))} else {None};
        let info=serde_json::json!({"format":"termforge-1","title":plan.title,"host":plan.host,"start":now()});
        writeln!(meta,"{info}")?;
        let excluded=plan.exclude.split(',').map(|s|s.trim().to_lowercase()).filter(|s|!s.is_empty()).collect();
        Ok(Self{plan,_meta:meta,log,history,line:Line::default(),paused:false,excluded,failed:false})
    }
    fn flush_line(&mut self,complete:bool,stamp:&str)->io::Result<()> {
        let (mut text,cmd)=self.line.classify(&self.excluded);
        if self.plan.ansi && text.as_bytes()==self.line.buf.as_slice() {
            text=String::from_utf8_lossy(&self.line.ansi).into_owned();
        }
        self.line.clear();
        if let Some(log)=&mut self.log {
            if self.plan.stamps {write!(log,"[{stamp}] ")?;}
            writeln!(log,"{text}")?;
        }
        if complete {
            if let (Some(history),Some(c))=(&mut self.history,cmd) {writeln!(history,"{stamp}\t{c}")?;}
        }
        Ok(())
    }
    pub fn output(&mut self,bytes:&[u8]) {
        if self.failed {return;}
        let pause=self.plan.file("pause").try_exists().unwrap_or(true);
        if pause!=self.paused {
            let private=self.line.private;
            self.line=Line{private,..Line::default()};self.paused=pause;
            if let Some(f)=&mut self.log {let _=writeln!(f,"[{}] Recording {}",now(),if pause {"paused"} else {"resumed"});}
        }
        if pause {
            if let Some(log)=&mut self.log {let _=log.flush();}
            return;
        }
        let stamp=if bytes.contains(&10) {now()} else {String::new()};
        for &b in bytes {
            if self.line.push(b) && self.flush_line(true,&stamp).is_err() {self.failed=true;self.plan.fail();break;}
        }
        for f in [&mut self.log,&mut self.history].into_iter().flatten() {
            if f.flush().is_err() {self.failed=true;self.plan.fail();}
        }
    }
}
impl Drop for Writer {
    fn drop(&mut self) {
        if !self.failed && !self.paused && !self.plan.paused() && !self.line.buf.is_empty() && self.flush_line(false,&now()).is_err() {self.plan.fail();}
        if let Some(log)=&mut self.log {if log.flush().is_err() {self.plan.fail();}}
        let _=fs::remove_file(self.plan.file("pause"));
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn parse(raw:&[u8])->(String,Option<String>) {
        let mut line=Line::default();
        for &b in raw {line.push(b);}
        line.classify(&[])
    }
    #[test]
    fn charset_reset_never_becomes_command_text() {
        for seq in [b"\x1b(B".as_slice(), b"\x1b)0", b"\x1b$(B"] {
            let raw = [b"$ ".as_slice(), seq, b"\x1b[mls -la\r\n"].concat();
            assert_eq!(parse(&raw), ("$ ls -la".into(),Some("ls -la".into())));
        }
        assert_eq!(parse(b"$ \x1b(BBackup").1.as_deref(),Some("Backup"));
        assert_eq!(parse(b"custom \x1b]133;B\x07\x1b(Buptime").1.as_deref(),Some("uptime"));
    }

    #[test]
    fn split_reset_in_saved_files() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        for ansi in [false,true] {
            let plan = Plan {
                base:dir.path().join(if ansi {"colour"} else {"plain"}),
                title:"Test".into(),host:"lab".into(),logs:true,commands:true,
                ansi,stamps:false,exclude:String::new(),
            };
            let mut writer=Writer::new(plan.clone())?;
            for byte in b"$ \x1b(B\x1b[mls -la\r\n" {
                writer.output(&[*byte]);
            }
            drop(writer);
            let log=fs::read_to_string(plan.file("log"))?;
            assert_eq!(log,if ansi {"$ \x1b[mls -la\n"} else {"$ ls -la\n"});
            let history=fs::read_to_string(plan.file("cmd"))?;
            assert_eq!(history.split_once('\t').unwrap().1,"ls -la\n");
        }
        Ok(())
    }

    #[test]
    fn unfinished_key_ends_at_the_prompt() {
        let run=|text:&str|{
            let mut line=Line::default();
            let mut out=Vec::new();
            for row in text.lines() {
                for &b in row.as_bytes() {line.push(b);}
                out.push(line.classify(&[]));
                line.clear();
            }
            out
        };
        let shown=|text:&str|run(text).into_iter().map(|r|r.0).collect::<Vec<_>>();
        let hidden="[private key omitted]";
        for prompt in ["$ uptime","[me@lab ~]$ uptime","root@lab:~# uptime","lab% uptime","x \u{1b}]133;B\u{7}uptime"] {
            let rows=run(&format!("$ head key\n-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\n\nAAAABBBB\n{prompt}\nup 3 days"));
            assert!(rows[1..5].iter().all(|r|r.0==hidden),"{rows:?}");
            assert_eq!((rows[5].1.as_deref(),rows[6].0.as_str()),(Some("uptime"),"up 3 days"),"{prompt}");
        }
        // Quoted and commented keys stay hidden to the end.
        for mark in ["> ","# ","  ","+","12  "] {
            let key:String=["-----BEGIN PRIVATE KEY-----","AAAABBBBCCCC","Zz==","-----END PRIVATE KEY-----"].iter().map(|l|format!("{mark}{l}\n")).collect();
            assert_eq!(shown(&(key+"after")),[hidden,hidden,hidden,hidden,"after"]);
        }
        // A new key at a prompt line starts again. No key is longer than the limit.
        assert_eq!(shown("-----BEGIN PRIVATE KEY-----\n$ echo -----BEGIN PRIVATE KEY-----\nAAAA")[2],hidden);
        let long=shown(&format!("-----BEGIN PRIVATE KEY-----\n{}","text\n".repeat(KEY_LINES as usize+5)));
        assert!(long[KEY_LINES as usize]==hidden && long[KEY_LINES as usize+1]=="text");
    }

    #[test]
    fn history_uses_visible_prompts() {
        assert_eq!(parse(b"\x1b[32m[demo@lab ~]$ \x1b[0mdf -h\r\n").1.as_deref(),Some("df -h"));
        assert_eq!(parse(b"custom \x1b]133;B\x07uptime").1.as_deref(),Some("uptime"));
        assert!(parse(b"ordinary output").1.is_none());
        assert_eq!(parse(b"$ curl --token hidden").0,"[sensitive line omitted]");
        assert_eq!(parse(b"\x1b[?1049hhidden\x1b[?1049lvisible").0,"visible");
    }
}
