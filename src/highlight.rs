// Output-only terminal decoration. The relay never interprets typed input.
//
// Rules come from the ChromaTerm configuration file, or from a built-in copy of
// ChromaTerm's defaults. Where matches overlap, the one that starts last wins.
use pcre2::bytes::{CaptureLocations,Regex,RegexBuilder};
use std::{path::{Path,PathBuf},time::SystemTime};
use yaml_rust2::{Yaml,YamlLoader};

pub const DEFAULTS:&str=include_str!("highlight.yml");
const LIMIT:u64=1024*1024;

// Terminal attributes other than colours, with the codes to set and to end them.
const STYLES:[(&str,u8,u8);6]=[("blink",5,25),("bold",1,22),("invert",7,27),("italic",3,23),("strike",9,29),("underline",4,24)];

// Colours are RGB plus one high bit. Zero means no colour.
#[derive(Clone,Copy,Default,PartialEq,Debug)]
struct Paint {fg:u32,bg:u32,flags:u8}
const SET:u32=1<<24;

impl Paint {
    fn parse(text:&str,palette:&[(String,u32)])->Result<Self,String> {
        let mut paint=Self::default();
        let text=text.to_lowercase();
        if text.trim().is_empty() {return Err("the color is empty".into());}
        for word in text.split_whitespace() {
            if let Some(bit)=STYLES.iter().position(|s|s.0==word) {paint.flags|=1<<bit;continue;}
            let value=match word.split_at_checked(2) {
                Some(("f#"|"b#",code))=>hex(code),
                Some(("f."|"b.",name))=>Some(palette.iter().find(|p|p.0==name).ok_or(format!("color “{name}” is not in the palette"))?.1),
                _=>None,
            }.ok_or(format!("color “{word}” is not valid"))?;
            let slot=if word.starts_with('f') {&mut paint.fg} else {&mut paint.bg};
            if *slot!=0 {return Err("a rule takes one foreground and one background color".into());}
            *slot=value|SET;
        }
        Ok(paint)
    }
    // Write only what changes between two neighbouring characters.
    fn change(self,to:Self,out:&mut Vec<u8>) {
        use std::io::Write;
        for (a,b,set,end) in [(self.fg,to.fg,38,39),(self.bg,to.bg,48,49)] {
            if a==b {continue;}
            let _=if b==0 {write!(out,"\x1b[{end}m")} else {write!(out,"\x1b[{set};2;{};{};{}m",b>>16&255,b>>8&255,b&255)};
        }
        for (i,&(_,set,end)) in STYLES.iter().enumerate() {
            let (a,b)=(self.flags>>i&1,to.flags>>i&1);
            if a!=b {let _=write!(out,"\x1b[{}m",if b==1 {set} else {end});}
        }
    }
}
fn hex(code:&str)->Option<u32> {
    (code.len()==6 && code.bytes().all(|b|b.is_ascii_hexdigit())).then(||u32::from_str_radix(code,16).ok()).flatten()
}

struct Rule {regex:Regex,exclusive:bool,colours:Vec<(usize,Paint)>}

#[derive(Default)]
pub struct Rules {
    list:Vec<Rule>,
    pub notes:Vec<String>,
    file:Option<(PathBuf,SystemTime,u64)>,
    // The file could not be used at all, so these are the built-in rules.
    fallback:bool,
}

// The places that ChromaTerm uses, in its order.
fn candidates()->Vec<PathBuf> {
    let home=std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let config=std::env::var_os("XDG_CONFIG_HOME").filter(|s|!s.is_empty()).map(PathBuf::from).unwrap_or_else(||home.join(".config"));
    [home.join(".chromaterm"),config.join("chromaterm/chromaterm"),"/etc/chromaterm/chromaterm".into()].iter()
        .flat_map(|base|["yml","yaml"].map(|end|PathBuf::from(format!("{}.{end}",base.display())))).collect()
}
fn locate()->Option<(PathBuf,SystemTime,u64)> {
    candidates().into_iter().find_map(|path|{
        let meta=std::fs::metadata(&path).ok().filter(|m|m.is_file())?;
        Some((path,meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),meta.len()))
    })
}
fn short(path:&Path)->String {
    std::env::var_os("HOME").filter(|h|h.len()>1).and_then(|h|path.strip_prefix(h).ok().map(|p|format!("~/{}",p.display())))
        .unwrap_or_else(||path.display().to_string())
}

impl Rules {
    pub fn builtin()->Self {
        Self::parse(DEFAULTS).expect("built-in highlighting rules")
    }
    pub fn load()->Self {
        let Some(file)=locate() else {return Self::builtin();};
        let name=short(&file.0);
        let text=if file.2>LIMIT {Err("the file is larger than 1 MiB".to_owned())}
            else {std::fs::read_to_string(&file.0).map_err(|e|e.to_string())};
        let mut rules=match text.and_then(|text|Self::parse(&text)) {
            Ok(mut rules)=>{
                for note in &mut rules.notes {*note=format!("{name} · {note}");}
                rules
            }
            Err(e)=>{
                let mut rules=Self::builtin();
                rules.notes.push(format!("{name} · {e}. The built-in rules are used."));
                rules.fallback=true;
                rules
            }
        };
        rules.file=Some(file);
        rules
    }
    // The new rules after the file changed, the same as a new tab gets. A rule
    // with a mistake is skipped. A file that cannot be used leaves the old rules.
    pub fn changed(&mut self)->Option<Self> {
        let now=locate();
        if now==self.file {return None;}
        let mut new=Self::load();
        if !new.fallback {return Some(new);}
        self.file=new.file.take();
        None
    }
    pub fn summary(&self)->String {
        let count=self.list.len();
        let source=self.file.as_ref().map_or_else(||"built-in rules".to_owned(),|f|short(&f.0));
        match self.notes.as_slice() {
            []=>format!("{count} highlighting rules · {source}"),
            [one]=>one.clone(),
            [one,rest @ ..]=>format!("{one} · {} more problems",rest.len()),
        }
    }
    fn parse(text:&str)->Result<Self,String> {
        let docs=YamlLoader::load_from_str(text).map_err(|e|format!("the file is not valid YAML: {e}"))?;
        let root=docs.into_iter().next().unwrap_or(Yaml::BadValue);
        let mut palette=Vec::new();
        match &root["palette"] {
            Yaml::Hash(map)=>for (name,value) in map {
                let (Some(name),Some(value))=(name.as_str(),value.as_str()) else {return Err("a palette color is not text such as '#12abef'".into());};
                let code=value.trim().strip_prefix('#').and_then(hex).ok_or(format!("palette color “{name}” must look like '#12abef'"))?;
                palette.push((name.trim().to_lowercase(),code));
            },
            Yaml::BadValue|Yaml::Null=>(),
            _=>return Err("“palette” must be a list of names and colors".into()),
        }
        let Yaml::Array(items)=&root["rules"] else {return Err("the “rules” list is missing".into());};
        let mut rules=Self::default();
        for (i,item) in items.iter().enumerate() {
            match Rule::parse(item,&palette) {
                Ok(rule)=>rules.list.push(rule),
                Err(e)=>{
                    let name=item["description"].as_str().map_or_else(||format!("rule {}",i+1),|s|format!("rule “{s}”"));
                    rules.notes.push(format!("{name} is skipped: {e}"));
                }
            }
        }
        rules.list.sort_by_key(|rule|!rule.exclusive);
        Ok(rules)
    }
    // Matches as start, end and colour, in the order of the rules.
    fn find(&self,text:&[u8],work:&mut Work) {
        work.found.clear();
        let mut masked=false;
        for (rule,place) in self.list.iter().zip(&mut work.places) {
            let (mut at,first)=(0,work.found.len());
            while at<=text.len() {
                // An error means that the pattern needs too many steps here.
                let Ok(Some(whole))=rule.regex.captures_read_at(place,if masked {&work.masked} else {text},at) else {break};
                at=if whole.end()>whole.start() {whole.end()} else {whole.end().max(at)+1};
                for &(group,paint) in &rule.colours {
                    let Some((start,end))=place.get(group).filter(|(s,e)|s<e) else {continue};
                    // Only an exclusive rule puts a newline here.
                    if masked && work.masked[start..end].contains(&b'\n') {continue;}
                    work.found.push((start,end,paint));
                }
            }
            if rule.exclusive && work.found.len()>first {
                if !masked {work.masked.clear();work.masked.extend_from_slice(text);masked=true;}
                for &(start,end,_) in &work.found[first..] {work.masked[start..end].fill(b'\n');}
            }
        }
    }
}

impl Rule {
    fn parse(item:&Yaml,palette:&[(String,u32)])->Result<Self,String> {
        let pattern=item["regex"].as_str().ok_or("“regex” is missing or is not text")?;
        let regex=RegexBuilder::new().jit_if_available(true).build(pattern).map_err(|e|e.to_string())?;
        let exclusive=match &item["exclusive"] {
            Yaml::BadValue=>false,
            Yaml::Boolean(b)=>*b,
            Yaml::String(s) if matches!(s.to_lowercase().as_str(),"yes"|"on")=>true,
            Yaml::String(s) if matches!(s.to_lowercase().as_str(),"no"|"off")=>false,
            _=>return Err("“exclusive” must be true or false".into()),
        };
        let mut colours=Vec::new();
        match &item["color"] {
            Yaml::String(text)=>colours.push((0,Paint::parse(text,palette)?)),
            Yaml::Hash(map)=>for (group,value) in map {
                let index=match group {
                    Yaml::Integer(n)=>usize::try_from(*n).ok().filter(|&n|n<regex.captures_len()),
                    Yaml::String(name)=>regex.capture_names().iter().position(|n|n.as_deref()==Some(name)),
                    _=>None,
                }.ok_or("“color” names a group that the pattern does not have")?;
                colours.push((index,Paint::parse(value.as_str().ok_or("a color is not text")?,palette)?));
            },
            _=>return Err("“color” is missing or is not text".into()),
        }
        colours.sort_by_key(|c|c.0);
        Ok(Self{regex,exclusive,colours})
    }
}

// Buffers that are used again for each line.
#[derive(Default)]
struct Work {places:Vec<CaptureLocations>,found:Vec<(usize,usize,Paint)>,masked:Vec<u8>,cells:Vec<Paint>}

// What the program itself has switched on. Its own colours always stay.
#[derive(Default,Clone,Copy)]
struct Own {fg:bool,bg:bool,other:u16}
impl Own {
    fn any(self)->bool {self.fg || self.bg || self.other!=0}
    fn read(&mut self,csi:&[u8]) {
        // Private sequences such as ESC [ > 4 m set keyboard modes.
        if csi.first().is_some_and(|b|(b'<'..=b'?').contains(b)) || csi.iter().any(|b|(32..=47).contains(b)) {return;}
        let mut parts=csi.split(|&b|b==b';');
        while let Some(part)=parts.next() {
            let mut sub=part.split(|&b|b==b':').map(|s|std::str::from_utf8(s).ok().and_then(|s|s.parse::<u16>().ok()).unwrap_or(0));
            let (code,detail)=(sub.next().unwrap_or(0),sub.next());
            match code {
                0=>*self=Self::default(),
                1|2=>self.other|=1,
                22=>self.other&=!1,
                4 if detail==Some(0)=>self.other&=!8,
                21=>self.other|=8,
                3|4|5|7|8|9=>self.other|=1<<(code-1),
                6=>self.other|=1<<4,
                23|24|25|27|28|29=>self.other&=!(1<<(code-21)),
                30..=37|90..=97=>self.fg=true,
                39=>self.fg=false,
                40..=47|100..=107=>self.bg=true,
                49=>self.bg=false,
                38|48|58=>{
                    match code {38=>self.fg=true,48=>self.bg=true,_=>self.other|=1<<10}
                    // The colour follows as 5;n or 2;r;g;b.
                    if detail.is_none() {match parts.next() {Some(b"5")=>{parts.next();},Some(b"2")=>{for _ in 0..3 {parts.next();}},_=>()}}
                }
                53=>self.other|=1<<11,
                55=>self.other&=!(1<<11),
                59=>self.other&=!(1<<10),
                _=>(),
            }
        }
    }
}

#[derive(Default,Clone,Copy,PartialEq)]
enum Mode { #[default] Text, Escape, Intermediate, Csi, String(bool), End(bool) }

#[derive(Default)]
pub struct Filter {
    rules:Rules,
    work:Work,
    mode:Mode,
    own:Own,
    alternate:bool,
    // Text that still waits for the rest of its line, with the program's own
    // colour codes in it: position, code and the state after it.
    text:Vec<u8>,
    before:Own,
    marks:Vec<(usize,Vec<u8>,Own)>,
    // An unfinished escape sequence, and whether its start is already printed.
    held:Vec<u8>,
    direct:bool,
    csi:Vec<u8>,
    backspaces:usize,
    off:bool,
}

impl Filter {
    pub fn new(rules:Rules)->Self {
        let mut filter=Self::default();
        filter.set(rules);
        filter
    }
    fn set(&mut self,rules:Rules) {
        self.work.places=rules.list.iter().map(|r|r.regex.capture_locations()).collect();
        self.rules=rules;
    }
    // Use a saved change of the rules file in terminals that are already open.
    pub fn refresh(&mut self) {
        if let Some(rules)=self.rules.changed() {self.set(rules);}
    }
    // Off prints the text unchanged, and still follows colours and full-screen
    // programs so that it can go on at any time.
    pub fn enable(&mut self,on:bool) {self.off=!on;}
    pub fn waiting(&self)->bool {!self.text.is_empty() || !self.marks.is_empty() || !self.held.is_empty()}
    // One character is most likely the echo of a key. Print it without delay.
    pub fn typing(&self)->bool {self.text.len()<2+self.backspaces}

    // No more output for a moment. A prompt has no newline, so print it now.
    pub fn idle(&mut self,out:&mut Vec<u8>) {
        let plain=self.typing();
        self.print(out,plain);
        if !self.held.is_empty() {out.append(&mut self.held);self.direct=true;}
        self.backspaces=0;
    }
    pub fn finish(&mut self,out:&mut Vec<u8>) {self.release(out);}

    fn print(&mut self,out:&mut Vec<u8>,plain:bool) {
        if self.text.is_empty() && self.marks.is_empty() {self.before=self.own;return;}
        let free=!self.before.any() || self.marks.iter().any(|m|!m.2.any());
        if plain || self.off || !free || self.text.is_empty() {
            let mut from=0;
            for (at,code,_) in &self.marks {out.extend_from_slice(&self.text[from..*at]);out.extend_from_slice(code);from=*at;}
            out.extend_from_slice(&self.text[from..]);
        } else {self.paint(out);}
        self.text.clear();
        self.marks.clear();
        self.before=self.own;
    }

    fn paint(&mut self,out:&mut Vec<u8>) {
        let Self{rules,work,text,marks,before,..}=self;
        rules.find(text,work);
        // Leave out a match that touches text which the program has coloured.
        let mut busy=Vec::new();
        let (mut from,mut state)=(0,*before);
        for (at,_,next) in marks.iter() {
            if state.any() && from<*at {busy.push((from,*at));}
            (from,state)=(*at,*next);
        }
        if state.any() && from<text.len() {busy.push((from,text.len()));}
        if !busy.is_empty() {work.found.retain(|&(s,e,_)|!busy.iter().any(|&(a,b)|s<b && a<e));}
        // A stable sort keeps later rules on top at the same start.
        work.found.sort_by_key(|m|m.0);
        work.cells.clear();
        work.cells.resize(text.len(),Paint::default());
        for &(start,end,paint) in &work.found {
            for cell in &mut work.cells[start..end] {
                if paint.fg!=0 {cell.fg=paint.fg;}
                if paint.bg!=0 {cell.bg=paint.bg;}
                cell.flags|=paint.flags;
            }
        }
        let mut now=Paint::default();
        let mut codes=marks.iter().peekable();
        let mut at=0;
        while at<=text.len() {
            while let Some((_,code,_))=codes.next_if(|m|m.0==at) {
                now.change(Paint::default(),out);
                now=Paint::default();
                out.extend_from_slice(code);
            }
            if at==text.len() {break;}
            let cell=work.cells[at];
            now.change(cell,out);
            now=cell;
            let stop=codes.peek().map_or(text.len(),|m|m.0);
            let end=at+work.cells[at..stop].iter().take_while(|c|**c==cell).count();
            out.extend_from_slice(&text[at..end]);
            at=end;
        }
        now.change(Paint::default(),out);
    }

    pub fn push(&mut self,data:&[u8],out:&mut Vec<u8>) {
        use Mode::*;
        for &b in data {
            if self.mode==Text && b!=27 {
                if self.alternate {out.push(b);continue;}
                if (b>=32 && b!=127) || b==b'\t' {
                    self.text.push(b);
                    if self.text.len()>=16384 {self.print(out,false);}
                    continue;
                }
                self.print(out,false);
                out.push(b);
                if b==8 {self.backspaces+=1;} else {self.backspaces=0;}
                continue;
            }
            let was=self.mode;
            self.mode=match (was,b) {
                (_,24|26)=>Text,
                (String(true)|End(true),7)|(End(_),b'\\')=>Text,
                (String(osc)|End(osc),27)=>End(osc),
                (String(osc)|End(osc),_)=>String(osc),
                (_,27)=>Escape,
                (Escape,b'[')=>Csi,
                (Escape,b']')=>String(true),
                (Escape,b'P'|b'X'|b'^'|b'_')=>String(false),
                (Escape|Intermediate,32..=47)=>Intermediate,
                (Csi,64..=126)=>Text,
                (Csi,_)=>Csi,
                _=>Text,
            };
            if self.mode==Escape {
                // A new escape character cuts off an unfinished sequence.
                if !self.held.is_empty() {self.release(out);}
                self.direct=false;
                self.csi.clear();
            }
            self.held.push(b);
            match (was,self.mode) {
                (Csi,Csi)=>if self.csi.len()<256 {self.csi.push(b);},
                (Csi,Text) if b==b'm'=>{
                    self.own.read(&self.csi);
                    // Colour codes stay within the text. All others end it.
                    if !self.direct && !self.alternate {
                        self.marks.push((self.text.len(),std::mem::take(&mut self.held),self.own));
                        // A stream of nothing but colour codes must not fill the memory.
                        if self.marks.len()>=4096 {self.print(out,false);}
                        continue;
                    }
                }
                (Csi,Text) if matches!(b,b'h'|b'l') && self.csi.starts_with(b"?")=>
                    if self.csi[1..].split(|&b|b==b';').any(|s|matches!(s,b"1049"|b"1047"|b"47")) {self.alternate=b==b'h';},
                (Escape,Text) if b==b'c'=>{self.own=Own::default();self.alternate=false;}
                _=>(),
            }
            if matches!(self.mode,Escape|Csi) && !self.direct && self.held.len()<256 {continue;}
            self.release(out);
            self.direct=self.mode!=Text;
        }
    }
    fn release(&mut self,out:&mut Vec<u8>) {
        self.print(out,false);
        out.append(&mut self.held);
    }
}

// The rules file, created from the built-in rules if there is none.
fn editable()->std::io::Result<PathBuf> {
    use std::{io::{ErrorKind,Write},os::unix::fs::OpenOptionsExt};
    if let Some((path,_,_))=locate() {return Ok(path);}
    let path=candidates().swap_remove(0);
    match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path) {
        Ok(mut file)=>file.write_all(DEFAULTS.as_bytes())?,
        Err(e) if e.kind()==ErrorKind::AlreadyExists=>(),
        Err(e)=>return Err(e),
    }
    Ok(path)
}

// State of the rules and a button to edit them, for Preferences.
pub fn controls()->gtk::Box {
    use gtk::{gio,prelude::*};
    let row=gtk::Box::new(gtk::Orientation::Horizontal,12);
    let state=gtk::Label::new(None);
    state.set_xalign(0.);
    state.set_hexpand(true);
    state.set_wrap(true);
    state.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    state.set_max_width_chars(60);
    let edit=gtk::Button::with_label("Edit rules…");
    edit.set_valign(gtk::Align::Center);
    edit.set_tooltip_text(Some("Open the rules file in your text editor"));
    row.append(&state);
    row.append(&edit);
    let show=|state:&gtk::Label| {
        let rules=Rules::load();
        state.set_text(&rules.summary());
        if rules.notes.is_empty() {state.remove_css_class("error");} else {state.add_css_class("error");}
    };
    show(&state);
    let label=state.downgrade();
    edit.connect_clicked(move |_|{
        let Some(label)=label.upgrade() else {return};
        let result=editable().map_err(|e|e.to_string()).and_then(|path|{
            gio::AppInfo::launch_default_for_uri(&gio::File::for_path(&path).uri(),None::<&gio::AppLaunchContext>)
                .map_err(|e|format!("Open {} in a text editor. {}",short(&path),e.message()))
        });
        match result {Ok(())=>show(&label),Err(e)=>label.set_text(&e)}
    });
    // Check the file again on return from the editor.
    let label=state.downgrade();
    let once=std::cell::Cell::new(false);
    row.connect_map(move |row|{
        if once.replace(true) {return;}
        let Some(window)=row.root().and_downcast::<gtk::Window>() else {return};
        let label=label.clone();
        window.connect_is_active_notify(move |w|if let Some(label)=label.upgrade().filter(|_|w.is_active()) {show(&label);});
    });
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    fn paint(rules:Rules,raw:&[u8],step:usize)->String {
        let mut f=Filter::new(rules);
        let mut out=vec![];
        for part in raw.chunks(step) {f.push(part,&mut out);}
        f.finish(&mut out);
        String::from_utf8_lossy(&out).replace('\x1b',"^")
    }
    fn render(raw:&str)->String {
        let all=paint(Rules::builtin(),raw.as_bytes(),8192);
        // The result must not depend on how the output arrives.
        for step in [1,3,7] {assert_eq!(paint(Rules::builtin(),raw.as_bytes(),step),all,"{raw:?} in steps of {step}");}
        all
    }
    const BAD:&str="^[38;2;199;24;0m";
    const ADDRESS:&str="^[38;2;0;224;209m";
    const NUMBER:&str="^[38;2;220;137;104m";
    #[test]
    fn default_rules() {
        let rules=Rules::builtin();
        assert_eq!(rules.list.len(),13);
        assert!(rules.notes.is_empty(),"{:?}",rules.notes);
        assert_eq!(render("down 192.0.2.1/24 7\n"),format!("{BAD}down^[39m {ADDRESS}192.0.2.1/24^[39m {NUMBER}7^[39m\n"));
        assert_eq!(render("no match here\r\n").matches('^').count(),2);
        // A colour in a colour: the unit is bold inside the size.
        assert_eq!(render("12 GB"),"^[38;2;223;153;240m12 ^[1mGB^[39m^[22m");
        assert_eq!(render("2026-12-19"),"^[48;2;163;90;0m2026-12-19^[49m");
        assert_eq!(render("setup 999.1.2.3"),"setup 999.1.2.3");
    }
    #[test]
    fn own_colours_stay() {
        for s in ["\x1b[38;2;0;0;255mERROR\x1b[0m","\x1b]0;ERROR 192.0.2.1\x07","\x1bPERROR\x1b\\","\x1b[?1049hERROR 5\r\n\x1b[?1049l",
            "\x1b[1mERROR\x1b[22m","\x1b[7mfailed\x1b[27m","er\x1b[31mror\x1b[0m","\x1b[4:3mdown\x1b[4:0m","\x1b[48;5;0mdown\x1b[m"] {
            assert_eq!(render(s),s.replace('\x1b',"^"));
        }
        assert_eq!(render("\x1b[0mdown"),format!("^[0m{BAD}down^[39m"));
        assert_eq!(render("\x1b[32m$\x1b[0m down"),format!("^[32m$^[0m {BAD}down^[39m"));
        // A code that changes nothing does not split a word.
        assert_eq!(render("10.0.\x1b[m0.1"),format!("{ADDRESS}10.0.^[39m^[m{ADDRESS}0.1^[39m"));
        assert_eq!(render("\x1b[>4;1mdown"),format!("^[>4;1m{BAD}down^[39m"));
    }
    #[test]
    fn typing_is_plain_and_prompt() {
        let mut f=Filter::new(Rules::builtin());
        let mut out=vec![];
        for key in ["7","8","\x0889"] {f.push(key.as_bytes(),&mut out);assert!(f.waiting());f.idle(&mut out);}
        assert_eq!(out,b"78\x0889");
        out.clear();
        f.push(b"down> ",&mut out);
        f.idle(&mut out);
        assert!(String::from_utf8_lossy(&out).contains("down\x1b[39m> "));
        // Part of a sequence is printed once, and the rest still counts.
        out.clear();
        f.push(b"\x1b[3",&mut out);f.idle(&mut out);
        assert_eq!(out,b"\x1b[3");
        f.push(b"1mdown\x1b[0m",&mut out);f.finish(&mut out);
        assert_eq!(out,b"\x1b[31mdown\x1b[0m");
    }
    #[test]
    fn own_rules_file() {
        let text="palette:\n  Mine: '#010203'\nrules:\n- regex: prod\\w*\n  color: b.mine bold\n- regex: (a)(?P<tail>b+)\n  color:\n    1: f#ff0000\n    tail: underline\n\
            - regex: secret\n  color: f#00ff00\n  exclusive: yes\n- {regex: cre, color: f#0000ff}\n";
        let rules=||Rules::parse(text).unwrap();
        assert!(rules().notes.is_empty(),"{:?}",rules().notes);
        assert_eq!(paint(rules(),b"prod1",9),"^[48;2;1;2;3m^[1mprod1^[49m^[22m");
        assert_eq!(paint(rules(),b"abb",9),"^[38;2;255;0;0ma^[39m^[4mbb^[24m");
        assert_eq!(paint(rules(),b"secret cre",99),"^[38;2;0;255;0msecret^[39m ^[38;2;0;0;255mcre^[39m");
    }
    #[test]
    fn mistakes_are_reported() {
        let text="rules:\n- description: one\n  regex: '('\n  color: bold\n- {regex: x, color: f.none}\n- {regex: x, color: {3: bold}}\n- {regex: 5, color: bold}\n- {regex: x, color: pink}\n- {regex: ok, color: bold}\n";
        let rules=Rules::parse(text).unwrap();
        assert_eq!((rules.list.len(),rules.notes.len()),(1,5),"{:?}",rules.notes);
        assert!(rules.notes[0].starts_with("rule “one” is skipped") && rules.notes[1].starts_with("rule 2"));
        for bad in ["","hello","rules: 5","palette: 3\nrules: []","palette: {a: red}\nrules: []","rules: [\n","a: b: c"] {assert!(Rules::parse(bad).is_err(),"{bad:?}");}
    }
    #[test]
    fn off_is_exact_and_on_again() {
        let raw=b"ERROR 192.0.2.1\r\n\x1b[31mred ERROR\x1b[0m WARNING\r\n\x1b[?1049h\x1b[2;3HERROR\x1b[?1049l\xc3\xa1 ERROR\x1b]0;ERROR\x07\r\nERROR";
        for step in [1,2,3,7,raw.len()] {
            let mut filter=Filter::new(Rules::builtin());
            filter.enable(false);
            let mut out=Vec::new();
            for part in raw.chunks(step) {filter.push(part,&mut out);}
            filter.idle(&mut out);
            assert_eq!(out,raw,"{step}");
            // A change in the middle of a full-screen program waits for its end.
            filter.push(b"\r\n\x1b[?1049h",&mut out);
            filter.enable(true);
            out.clear();
            filter.push(b"ERROR\r\n",&mut out);
            assert_eq!(out,b"ERROR\r\n");
            filter.push(b"\x1b[?1049l",&mut out);
            out.clear();
            filter.push(b"ERROR here\r\n",&mut out);
            assert!(out.starts_with(b"\x1b[") && out.len()>12);
        }
    }
    #[test]
    fn endless_colour_codes() {
        let raw=b"\x1b[31m\x1b[0m".repeat(50_000);
        let mut filter=Filter::new(Rules::builtin());
        let mut out=vec![];
        for part in raw.chunks(8192) {
            filter.push(part,&mut out);
            assert!(filter.marks.len()<4096 && filter.held.len()<8);
        }
        filter.push(b"down\r\n",&mut out);
        assert!(out.starts_with(&raw) && String::from_utf8_lossy(&out[raw.len()..]).contains("down\x1b[39m"));
    }
    #[test]
    fn a_costly_pattern_ends() {
        let rules=Rules::parse("rules:\n- {regex: '(x+x+)+y', color: bold}\n- {regex: down, color: bold}\n").unwrap();
        let start=std::time::Instant::now();
        let text=[b"x".repeat(3000),b" down".to_vec()].concat();
        assert!(paint(rules,&text,9999).ends_with(" ^[1mdown^[22m"));
        assert!(start.elapsed().as_secs()<20);
    }
}
