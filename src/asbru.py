"""Embedded local importer. Only allow-listed metadata crosses the preview boundary."""
import json
import hashlib
import shlex
import ipaddress
import os
from pathlib import Path
import re
import sqlite3
import sys
import tempfile

class Invalid(Exception):
    pass

LIMIT = 32 * 1024 * 1024
ROOT = {"", "__PAC__ROOT__", "__ASBRU__ROOT__", "__ROOT__"}
NO = {"~", "null", "undef"}

def clean(value):
    if not isinstance(value, str) or value.strip().lower() in NO:
        return ""
    return " ".join(value.split()).replace("\x00", "")

def field(row, *names):
    return next((clean(row.get(k)) for k in names if clean(row.get(k))), "")

def flag(row,*names):
    return field(row,*names).lower() in {"1","yes","true","on"}

def normal(path):
    return tuple(s.casefold() for s in path)

# The most hosts of one SSH config, and the text for a config that OpenSSH refuses.
HOSTS=2000
REFUSED="OpenSSH reports: "

def ssh_login(value):
    # Same as session.rs and tunnel.py: an account, DOMAIN\account or account@domain.
    # Host validation stays separate.
    return re.fullmatch(r"[a-zA-Z0-9_.][a-zA-Z0-9_.-]*(?:[@\\][a-zA-Z0-9_.][a-zA-Z0-9_.-]*)?",value)

def connection(r):
    host=field(r,"ip","host","hostname","address")
    key_auth=field(r,"auth type","auth_type").lower() in {"publickey","public key","key"}
    user=field(r,"passphrase user","user","username") if key_auth else field(r,"user","username")
    if "@" in host:
        login,host=host.rsplit("@",1)
        if user and login!=user:
            raise ValueError()
        user=login
    if host.startswith("[") and host.endswith("]"):
        host=host[1:-1]
    def literal(s):
        return not s.startswith("-") and re.fullmatch(r"[a-zA-Z0-9._-]+",s)
    if user and (not ssh_login(user) or len(user)>128):
        raise ValueError("Check SSH username or substitution")
    if not literal(host):
        try:
            if "%" in host:
                raise ValueError()
            ipaddress.IPv6Address(host)
        except ValueError:
            raise ValueError("Check hostname, address or substitution")
    raw=field(r,"port")
    if raw and not re.fullmatch("[0-9]{1,5}",raw):
        raise ValueError("Check port or substitution")
    port=int(raw) if raw else None
    if port is not None and not 1<=port<=65535:
        raise ValueError("Port outside 1–65535")
    if len(host)>255:
        raise ValueError()
    target=(user+"@" if user else "")+host
    return target,port

def website(value):
    from urllib.parse import urlsplit
    if not isinstance(value,str) or not value or len(value)>8192 or any(c.isspace() or ord(c)<32 or c==chr(92) for c in value):
        raise ValueError("Check website address")
    if "://" not in value:
        value="https://"+value
    try:
        parts=urlsplit(value)
        if parts.scheme not in ("http","https") or not parts.hostname or parts.username is not None or parts.port==0:
            raise ValueError()
    except ValueError:
        raise ValueError("Enter an HTTP or HTTPS address without credentials")
    return "web:"+value

def protocol(row):
    method=field(row,"method","protocol").lower()
    if method in {"ssh","ssh2","secure shell"}:
        return "SSH"
    if method in {"openssh","ssh (openssh)","ssh (ssh)"}:
        return "SSH"
    if re.match(r"^(?:rdp|freerdp|xfreerdp|wlfreerdp|sdl-freerdp|rdesktop|remote desktop|windows remote desktop)(?:$|[ (/-])",method):
        return "RDP"
    return ""

def route(row, defaults=None):
    defaults=defaults or {}
    mode=field(row,"use proxy").lower()
    if mode=="0":
        inherited=field(defaults,"proxy").lower()
        if inherited in ("","no","none","direct","0","off","false"):
            return ""
        if inherited!="jump":
            raise ValueError("Global proxy needs manual configuration")
        if flag(row,"pseudo jump"):
            raise ValueError("Pseudo jump requires a separate SSH configuration")
        row=defaults
    elif mode=="2":
        return ""
    elif mode=="1":
        raise ValueError("SOCKS proxy needs manual configuration")
    elif mode not in ("","3","jump","jump host","jumphost"):
        raise ValueError("Unknown network mode")
    if flag(row,"pseudo jump"):
        raise ValueError("Pseudo jump requires a separate SSH configuration")
    if mode in ("0","3","jump","jump host","jumphost") and field(row,"jump ip","jump host").lower() in {"","none","no","off","false","0"}:
        raise ValueError("Missing jump host")

    # Parse literal jump fields only. Never copy a ProxyCommand into a launch command.
    maps=[row]+[row.get(k) for k in ("connection options","network settings","network")
                if isinstance(row.get(k),dict)]
    def val(*names):
        for obj in maps:
            normalized={re.sub(r"[^a-z0-9]","",str(k).lower()):clean(v) for k,v in obj.items()}
            for name in names:
                if normalized.get(name):
                    return normalized[name]
        return ""
    off={"0","off","false","no","none"}
    enabled=val("usejumphost","usejump","jumpenabled","jumphostenabled").lower()
    dedicated=val("jumphostip","jumphostname","jumpip","jumpserver","proxyjump")
    jump=val("jumphost")
    if enabled in off or (not enabled and jump.lower() in off):
        return ""
    if jump.lower() in {"1","yes","true","on"}:
        enabled=jump
        jump=""
    jump=dedicated or jump
    options=val("otheroptions","sshoptions","proxycommand")
    if not jump:
        if enabled or val("useproxy").lower() in {"jump","jump host","jumphost"} or re.search(
            r"(?i)(proxyjump|proxycommand|(?:^|\s)-J)",options) or val("proxycommand"):
            raise ValueError("Jump or proxy needs manual configuration")
        return ""
    if jump.lower() in off:
        return ""
    user=val("jumpuser","jumphostuser","jumpusername","jumphostusername")
    port=val("jumpport","jumphostport")
    if "@" in jump:
        user,jump=jump.rsplit("@",1)
    if ":" in jump:
        jump,port=jump.split(":",1)
        if not port:
            raise ValueError("Invalid jump port")
    if not re.fullmatch(r"[a-zA-Z0-9_.][a-zA-Z0-9_.-]*",jump) or jump.lower()=="none":
        raise ValueError("Jump host needs manual configuration")
    if user and not ssh_login(user):
        raise ValueError("Invalid jump username")
    if port and (not re.fullmatch("[0-9]{1,5}",port) or not 1<=int(port)<=65535):
        raise ValueError("Invalid jump port")
    return (user+"@" if user else "")+jump+(":"+port if port else "")

def destination(row,proto,defaults=None):
    jump=route(row,defaults)
    row=dict(row)
    host=field(row,"ip","host","hostname","address")
    if not host:
        raise ValueError("Missing address")
    # Resolve only the two literal, non-executable profile labels.
    for attr in ("name","title"):
        host=re.sub("<"+attr+">",lambda _:field(row,attr),host,flags=re.I)
    if "<" in host or "$" in host or "{" in host:
        raise ValueError("Dynamic address requires manual setup")
    if "://" in host:
        if not host.lower().startswith(proto.lower()+"://"):
            raise ValueError("Address scheme does not match protocol")
        host=host.split("://",1)[1].removesuffix("/")
    inline=re.fullmatch(r"((?:[a-zA-Z0-9._-]+@){0,2}(?:[a-zA-Z0-9._-]+|\[[0-9a-fA-F:]+\])):([0-9]{1,5})",host)
    if inline:
        host,port=inline.groups()
        if field(row,"port") and field(row,"port")!=port:
            raise ValueError("Conflicting inline and separate ports")
        row["port"]=port
    if not host:
        raise ValueError("Missing substitution value")
    row["ip"]=host
    if proto=="SSH":
        target,port=connection(row)
        return target,port,None,jump
    host=field(row,"ip","host","hostname","address")
    if "@" in host:
        raise ValueError("Check RDP hostname")
    target,port=connection({"ip":host,"port":field(row,"port")})
    user=field(row,"user","username")
    opts=row.get("connection options")
    domain=field(row,"domain","rdp domain") or (field(opts,"domain","Domain") if isinstance(opts,dict) else "")
    if domain and user and "\\" not in user and "@" not in user:
        user=domain+"\\"+user
    if len(user)>255 or re.search(r"[/,;:<>]",user):
        raise ValueError("Check Windows login or unresolved variable")
    return target,port or 3389,user,jump

def desktop_options(row):
    # PACMethod_xfreerdp::get_cfg serializes switches in "options".
    # Never execute the line or forward arbitrary tokens to FreeRDP.
    raw=field(row,"options")
    method=field(row,"method","protocol").lower()
    if not raw or ("freerdp" not in method and not (method=="rdp" and re.search(r"(?i)(?:^|\s)/bpp:",raw))):
        return {},[], ""
    if len(raw)>16384:
        raise ValueError("RDP options too long")
    opts={"compress":False,"fonts":False,"explicit_clipboard":True}
    profile={"rdp_options":opts,"display":8}
    tags=[]; extras=[]; domain=""; modes=set()
    switches={"+compression":"compress","-compression":"compress","+fonts":"fonts","-fonts":"fonts",
        "/cert-ignore":"ignore_cert","/cert:ignore":"ignore_cert","-authentication":"no_auth",
        "-fast-path":"slow","/rfx":"rfx","/nsc":"nsc","/nscodec":"nsc",
        "/dynamic-resolution":"dynamic","+dynamic-resolution":"dynamic",
        "-sec-rdp":"no_rdp","-sec-tls":"no_tls","-sec-nla":"no_nla",
        "/sec:rdp:off":"no_rdp","/sec:tls:off":"no_tls","/sec:nla:off":"no_nla","-grab-keyboard":"no_grab"}
    allowed={"/sec:tls","/sec:nla","/sec:rdp","/gfx","/gdi:sw","/gdi:hw","/network:auto","/network:lan",
             "/network:wan","/network:broadband","+auto-reconnect","+wallpaper","-wallpaper","+themes",
             "-themes","+window-drag","-window-drag","+menu-anims","-menu-anims","/smart-sizing","/span","/floatbar"}
    skip=False
    # Keep Windows backslashes. Split at switch boundaries so shell and share paths may contain spaces.
    for original in re.split(r"\s+(?=[/+\-])",raw):
        token=original.lower()
        value=original.partition(":")[2].strip().strip('"')
        if token in switches:
            opts[switches[token]]=token not in ("-compression","-fonts")
        elif token in ("/admin","/console"): profile["admin"]=True
        elif token in ("+clipboard","/clipboard","-clipboard"): profile["clipboard"]=token!="-clipboard"
        elif token in ("/sound","/sound:sys:alsa","/sound:sys:pulse"): profile["sound"]=True
        elif token in ("/f","/multimon"): modes.add(2 if token=="/f" else 5)
        elif re.fullmatch(r"/size:\d{1,3}(?:\.0+)?%",token) and 10<=float(value[:-1])<=100:
            opts["percent"]=int(float(value[:-1]));modes.add(7)
        elif re.fullmatch(r"/size:\d{3,4}x\d{3,4}",token):
            w,h=map(int,value.lower().split("x"))
            if 200<=w<=8192 and 200<=h<=8192:
                opts.update(width=w,height=h);modes.add(6)
            else: skip=True
        elif re.fullmatch(r"/bpp:(8|15|16|24|32)",token): opts["bpp"]=int(value)
        elif re.fullmatch(r"/tls(?:-|:)seclevel:[0-5]",token): opts["tls"]=int(token[-1])
        elif token.startswith("/kbd:") and re.fullmatch(r"[\w .()-]{1,100}",value.removeprefix("layout:")):
            opts["layout"]=value.removeprefix("layout:")
        elif token.startswith("/d:") and re.fullmatch(r"[\w.-]{1,128}",value):
            if domain and domain.casefold()!=value.casefold(): raise ValueError("Conflicting Windows domains")
            domain=value
        elif token.startswith("/drive:"):
            from urllib.parse import unquote
            name,_,path=value.partition(",")
            path=unquote(path.strip('"'))
            if re.fullmatch(r"[\w.-]{1,64}",name,re.ASCII) and path.startswith("/") and "," not in path and path.isprintable():
                opts.setdefault("drives",[]).append([name,path])
            else: skip=True
        elif token.startswith("/shell:") and re.fullmatch(r"[\w .:\\/-]{1,1024}",value):
            opts["shell"]=value
        elif token in allowed: extras.append(token)
        else: skip=True
    if len(modes)==1: profile["display"]=modes.pop()
    elif modes: skip=True; profile["display"]=0
    if extras: opts["extra"]=" ".join(extras)
    mode=profile["display"]
    tags.append({0:"client default",2:"fullscreen",5:"multiple monitors",6:f"{opts.get('width')}×{opts.get('height')}",
                 7:f"{opts.get('percent')}%",8:"embedded desktop"}[mode])
    if "bpp" in opts: tags.append(f"{opts['bpp']} bpp")
    if "tls" in opts: tags.append(f"TLS level {opts['tls']}")
    if opts.get("dynamic"): tags.append("dynamic resolution")
    if profile.get("clipboard"): tags.append("clipboard")
    if opts.get("drives"): tags.append(f"{len(opts['drives'])} shared folders")
    if skip: tags.append("unsupported options omitted")
    if skip or "tls" in opts or any(opts.get(k) for k in ("drives","shell","extra","ignore_cert","no_auth","no_rdp","no_tls","no_nla")):
        opts["review"]=True
        tags.append("review in F2 before connecting")
    return profile,tags,domain

def command_fields(row,proto):
    # Extract literals only. Never invoke a shell or keep the source command.
    generic="generic" in field(row,"method","protocol").lower()
    raw=field(row,"ip","host","hostname","address")
    if not generic and (proto!="SSH" or not re.search(r"\s",raw)):
        return row,proto
    if re.search(r"[;$|&<>`{}()]",raw):
        raise ValueError("Dynamic or compound command")
    try:
        lexer=shlex.shlex(raw,posix=True)
        lexer.whitespace_split=True
        lexer.commenters=""
        lexer.escape=""
        parts=list(lexer)
    except ValueError:
        raise ValueError("Check command quoting") from None
    if not parts:
        raise ValueError("Empty command")
    exe=parts[0].removeprefix("/usr/bin/").removeprefix("/bin/")
    clients={"xfreerdp","xfreerdp3","wlfreerdp","wlfreerdp3","sdl-freerdp","sdl-freerdp3","rdesktop"}
    if generic:
        if exe not in clients|{"ssh"}:
            raise ValueError("Unrecognized Generic Command")
        parts.pop(0)
        proto="SSH" if exe=="ssh" else "RDP"
        row={k:v for k,v in row.items() if k in ("use proxy","jump ip","jump user","jump port","pseudo jump")}
    else:
        row=dict(row)
        row.pop("jump",None)
        row.pop("ip",None)
        if exe=="ssh":
            parts.pop(0)
    values={}
    def put(key,value):
        if not value or key in values:
            raise ValueError("Missing or repeated command argument")
        values[key]=value
    tokens=iter(parts)
    for token in tokens:
        if proto=="SSH":
            if token in ("-t","-tt","-v","-q","-4","-6","-X","-Y","-A","-a","-C"):
                continue
            if token.startswith(("-p","-l","-J","-i","-o")):
                arg=token[2:] or next(tokens,"")
                if token[:2]=="-o":
                    opt,_,arg=arg.partition("=")
                    if opt.lower() in ("serveraliveinterval","connecttimeout","serveralivecountmax") and arg.isdigit():
                        continue
                    if opt.lower() not in ("proxyjump","port","user","identityfile"):
                        raise ValueError("Custom SSH option needs review")
                    put({"proxyjump":"jump","port":"port","user":"user","identityfile":"public key"}[opt.lower()],arg)
                else:
                    put({"-J":"jump","-p":"port","-l":"user","-i":"public key"}[token[:2]],arg)
            elif token.startswith("-"):
                raise ValueError("Unsupported SSH argument")
            else:
                put("ip",token)
        elif exe=="rdesktop":
            if token in ("-u","-d","-p","-g","-k","-T","-r","-a"):
                value=next(tokens,"")
                if token in ("-u","-d"):
                    put("user" if token=="-u" else "domain",value)
            elif token in ("-f","-z","-P","-K"):
                continue
            elif token.startswith("-"):
                raise ValueError("Unsupported rdesktop option")
            else:
                put("ip",token)
        else:
            opt,_,arg=token.partition(":")
            opt=opt.lower()
            if opt in ("/v","/u","/d"):
                put({"/v":"ip","/u":"user","/d":"domain"}[opt],arg)
            elif opt not in ("/p","/f","/cert","/cert-ignore","/size","/w","/h","/t","/bpp","/network",
                              "/clipboard","+clipboard","/dynamic-resolution","+dynamic-resolution","/sound",
                              "/drive","/multimon","/admin","/sec","/kbd","/scale","/smart-sizing","/audio-mode"):
                raise ValueError("Custom FreeRDP option or gateway needs review")
    if "ip" not in values:
        raise ValueError("Missing command destination")
    for key in ("user","port"):
        prior=field(row,"passphrase user","user") if key=="user" and field(row,"auth type")=="publickey" else field(row,key)
        if key in values and prior and prior!=values[key]:
            raise ValueError("Conflicting command and profile settings")
    row.update(values)
    return row,proto

def resolve(row,defaults):
    proto=protocol(row)
    if proto=="SSH":
        # Discard only a literal legacy display filter, never execute a YAML path.
        match=re.fullmatch(r"([A-Za-z0-9._@:\[\]-]+)\s*\|\s*(?:ct|/usr/(?:local/)?bin/ct|/home/[A-Za-z0-9_.-]+/\.local/bin/ct)",field(row,"ip"))
        if match:
            row=dict(row,ip=match[1])
    if not proto and "generic" not in field(row,"method","protocol").lower():
        raise ValueError("Unsupported method")
    # Walk nested options once even when YAML aliases refer back to a mapping.
    pending=[row.get(k) for k in ("options","connection options","ssh options")]
    seen=set()
    literals=[]
    while pending:
        obj=pending.pop()
        if id(obj) in seen:
            continue
        seen.add(id(obj))
        if isinstance(obj,dict):
            pending.extend(obj.keys())
            pending.extend(obj.values())
        elif isinstance(obj,list):
            pending.extend(obj)
        elif isinstance(obj,str):
            literals.append(obj)
    options=" ".join(literals)
    if field(row,"proxycommand","proxy command"):
        raise ValueError("Custom proxy options need manual configuration")
    if re.search(r"(?i)proxycommand|proxyjump|(?:^|\s|['\"])-J",options):
        raise ValueError("Custom proxy options need manual configuration")
    parsed,proto=command_fields(row,proto)
    target,port,login,jump=destination(parsed,proto,defaults)
    if parsed.get("jump") and parsed is not row:
        explicit=route({"jump host":parsed["jump"]})
        if not explicit or (jump and explicit!=jump):
            raise ValueError("Conflicting jump settings")
        jump=explicit
    return (target,port,login,jump),parsed

def parse(source):
    try:
        import yaml
    except ImportError:
        raise Invalid("Install python3-pyyaml, then try again.")
    if not source.is_file():
        raise Invalid("Choose a local YAML file.")
    with source.open("rb") as fh:
        data=fh.read(LIMIT+1)
    if len(data)>LIMIT:
        raise Invalid("Export exceeds 32 MiB. Choose a smaller YAML export.")
    try:
        # BaseLoader constructs only mappings, sequences and strings. No object constructors.
        doc=yaml.load(data,Loader=getattr(yaml,"CBaseLoader",yaml.BaseLoader))
    except (yaml.YAMLError,ValueError,RecursionError):
        raise Invalid("Cannot parse YAML. Use Ásbrú Preferences → Export config → Settings as yml.")
    if not isinstance(doc,dict):
        raise Invalid("Expected an Ásbrú YAML mapping.")
    env=doc.get("environments",doc)
    if not isinstance(env,dict) or not any(isinstance(v,dict) and
        ("_is_group" in v or "method" in v) for v in env.values()):
        raise Invalid("No Ásbrú environments found. Export Settings as yml.")
    if len(env)>10000:
        raise Invalid("More than 10,000 entries. Choose a smaller export.")
    return hashlib.sha256(data).hexdigest(),env,doc.get("defaults") if isinstance(doc.get("defaults"),dict) else {}

ALIAS = re.compile(r"[A-Za-z0-9_.][A-Za-z0-9_.-]*")

def ssh_config(source):
    """Concrete Host aliases from an OpenSSH client config and its Include files.
    Connections keep the alias, so OpenSSH applies the file when they open. OpenSSH
    itself reports the values shown in the preview."""
    import glob, pwd, subprocess
    default=str(source)=="~/.ssh/config"
    # Like OpenSSH: the config comes from the account's home folder, and relative
    # Include paths from ~/.ssh with ~ taken from $HOME.
    folder=Path(os.path.expanduser("~/.ssh")) if default else source.parent
    main=Path(pwd.getpwuid(os.getuid()).pw_dir)/".ssh"/"config" if default else source
    if not main.is_file():
        raise Invalid("There is no file "+str(main)+".\n\nThis import copies the hosts from the OpenSSH config of your account. You do not need that file for connections that you create in TermForge.")
    aliases={}
    more=set()
    bad=[]
    seen=[]
    texts=[]
    def words(text):
        try: return shlex.split(text,comments=True)
        except ValueError: return []
    def read(path,depth):
        if depth>16 or path in seen or len(seen)>256: return
        seen.append(path)
        try:
            with path.open("rb") as fh: data=fh.read(LIMIT)
        except OSError:
            bad.append((str(path),"Cannot read this file")); return
        texts.append(str(path).encode()+b"\0"+data)
        group=None if depth==0 else (path.parent.name if path.stem=="config" else path.stem) or None
        for line in data.decode("utf-8","replace").splitlines():
            m=re.match(r"\s*([A-Za-z]+)(?:\s*=\s*|\s+)(.*)",line)
            if not m: continue
            key,rest=m.group(1).lower(),m.group(2)
            if key=="include":
                for pattern in words(rest):
                    pattern=os.path.expanduser(pattern)
                    if not os.path.isabs(pattern): pattern=str(folder/pattern)
                    for name in sorted(glob.glob(pattern)):
                        if os.path.isfile(name): read(Path(name),depth+1)
            elif key=="host":
                for name in words(rest):
                    # Patterns are rules for many hosts, not hosts to open.
                    if any(c in name for c in "*?!"): continue
                    if not ALIAS.fullmatch(name) or len(name)>255:
                        bad.append((name,"TermForge cannot open this alias")); continue
                    if name in aliases: continue
                    if len(aliases)<HOSTS: aliases[name]=group
                    else: more.add(name)
    read(main,0)
    if more:
        bad.append((f"{len(more)} more hosts",f"TermForge lists the first {HOSTS}. Import the rest from a smaller file"))
    if not aliases and not bad:
        raise Invalid("No Host entries found in "+str(main)+". Patterns such as Host * are not listed.")
    def resolve(alias):
        cmd=["ssh","-G"]+([] if default else ["-F",str(source)])+["--",alias]
        try:
            out=subprocess.run(cmd,capture_output=True,text=True,timeout=15,stdin=subprocess.DEVNULL)
        except FileNotFoundError:
            raise Invalid("Install openssh-clients, then try again.")
        except subprocess.TimeoutExpired:
            return ""
        if out.returncode:
            # OpenSSH refuses the whole file, so connecting would fail as well.
            line=next((l.strip() for l in out.stderr.splitlines() if l.strip()),"")
            return (REFUSED+line)[:200] if line else ""
        v={}
        for line in out.stdout.splitlines():
            k,_,val=line.partition(" ")
            v.setdefault(k,val)
        text=f"{v.get('user','')}@{v.get('hostname',alias)}:{v.get('port','22')}"
        if v.get("proxyjump","none")!="none": text+=" via "+v["proxyjump"]
        elif v.get("proxycommand","none")!="none": text+=" via ProxyCommand"
        return text
    env={"sshcfg":{"_is_group":"1","name":"SSH config","parent":""}}
    for group in sorted({g for g in aliases.values() if g}):
        env["sshcfg/"+group]={"_is_group":"1","name":group[:256],"parent":"sshcfg"}
    details=[]
    for n,(alias,group) in enumerate(aliases.items()):
        detail=resolve(alias)
        details.append(alias+"\0"+detail)
        env[f"sshcfg#{n}"]={"method":"SSH","name":alias,"parent":"sshcfg/"+group if group else "sshcfg","alias":alias,"detail":detail}
    digest=hashlib.sha256(b"\0".join(texts)+"\n".join(details).encode()).hexdigest()
    return digest,env,bad

def generic_args(raw):
    # One program with literal, quoted arguments. No implicit shell.
    import unicodedata
    if not isinstance(raw,str) or not raw.strip() or len(raw.encode())>16384:
        raise ValueError("Enter one command (up to 16 KiB)")
    if any(unicodedata.category(c).startswith("C") or c in "\u2028\u2029" for c in raw):
        raise ValueError("Control characters require review")
    if any(c in raw for c in ";|&<>$"+chr(96)):
        raise ValueError("Shell expressions or substitutions need manual setup")
    try:
        args=shlex.split(raw)
    except ValueError:
        raise ValueError("Check command quoting") from None
    if not args or not re.fullmatch(r"(?:/(?:[\w.+-]+/)*)?[\w+][\w.+-]*",args[0]) or ("/" in args[0] and not args[0].startswith("/")):
        raise ValueError("Use a program name or absolute path")
    exe=Path(args[0]).name.lower()
    if exe in {"sshpass","sudo","su","env","sh","bash","zsh","fish","dash","doas"}:
        raise ValueError("Wrapper commands require manual setup")
    for arg in args[1:]:
        if (re.search(r"(?i)(?:^|[,/=-])(?:p|gp|pth|g-p|gateway-password|password|pass|passwd|passphrase|secret|token|access-token|auth-token|apikey|api-key)(?:[:=]|$)",arg)
            and not (exe=="ssh" and arg=="-p")) or re.search(r"://[^/]*:[^/]*@",arg):
            raise ValueError("Use a prompt instead of an inline credential")
        if (exe=="rdesktop" and arg.startswith("-p")) or re.search(r"(?i)(?:^|,)(?:password|pass|token|secret):",arg):
            raise ValueError("Use a prompt instead of an inline credential")
    return args

def standalone_command(row,defaults):
    if any(flag(row,k) for k in ("use sudo","startup script")) or any(field(row,k) for k in ("prepend command","postpend command")):
        raise ValueError("Extra startup commands need manual setup")
    if route(row,defaults):
        raise ValueError("Check gateway before using a generic command")
    raw=row.get("ip","")
    if not isinstance(raw,str):
        raise ValueError("Missing command")
    try:
        parts=shlex.split(raw)
    except ValueError:
        raise ValueError("Check command quoting") from None
    if not parts:
        raise ValueError("Missing command")
    exe=Path(parts[0]).name.lower()
    if exe in {"sdl-freerdp","sdl-freerdp3","xfreerdp","xfreerdp3","wlfreerdp","wlfreerdp3"}:
        # Keep the client and its flags. Never persist recognized password switches.
        kept=[parts[0]]
        for arg in parts[1:]:
            if arg.lower().startswith(("/p:","/gp:","/gateway-password:")):
                continue
            if arg.lower().startswith(("/cert:ignore","/cert-ignore")):
                continue
            kept.append(arg)
        if len(kept)!=len(parts):
            if not any(t.lower().startswith("/v:") and len(t)>3 for t in kept):
                raise ValueError("FreeRDP needs a destination")
            raw=shlex.join(kept)
    elif exe=="rdesktop" and "-p" in parts:
        i=parts.index("-p")
        if i+1>=len(parts):
            raise ValueError("Check rdesktop arguments")
        raw=shlex.join(parts[:i]+parts[i+2:])
    generic_args(raw)
    return "cmd:"+raw

def ssh_arguments(row,defaults):
    # Preserve conventional OpenSSH options without translating them to a shell script.
    raw=field(row,"ip")
    if not raw or not re.search(r"\s",raw):
        return None
    if re.search(r"[;$|&<>"+chr(96)+r"{}()]",raw):
        raise ValueError("Dynamic or compound command")
    try:
        parts=shlex.split(raw)
    except ValueError:
        raise ValueError("Check SSH quoting") from None
    if parts and parts[0] in ("ssh","/usr/bin/ssh"):
        parts.pop(0)
    args=["/usr/bin/ssh"]
    options={"serveraliveinterval","serveralivecountmax","connecttimeout","ipqos","preferredauthentications",
        "pubkeyacceptedalgorithms","pubkeyacceptedkeytypes","hostkeyalgorithms","kexalgorithms",
        "ciphers","macs","identitiesonly","compression","addressfamily","loglevel","sendenv","tcpkeepalive"}
    tokens=iter(parts)
    host=""
    for token in tokens:
        if token in ("-t","-tt","-v","-q","-4","-6","-X","-Y","-A","-a","-C"):
            args.append(token)
        elif token.startswith(("-o","-c","-m")):
            value=token[2:] or next(tokens,"")
            if token.startswith("-o") and value.partition("=")[0].lower() not in options:
                raise ValueError("Custom SSH option needs review")
            if not re.fullmatch(r"[a-zA-Z0-9_.,@+=*/:-]+",value):
                raise ValueError("Check SSH option value")
            args.extend([token[:2],value])
        elif not token.startswith("-") and not host:
            host=token
        else:
            raise ValueError("Extra SSH arguments need review")
    if not host or len(args)==1:
        raise ValueError("Missing SSH destination or options")
    target,port,_,jump=destination(dict(row,ip=host),"SSH",defaults)
    if port: args.extend(["-p",str(port)])
    if "\\" in target or "\\" in jump:
        raise ValueError("Use a native SSH profile for domain logins")
    if jump: args.extend(["-J",jump])
    args.extend(["--",target])
    raw=shlex.join(args)
    generic_args(raw)
    return "cmd:"+raw

def standalone(row,defaults):
    if "generic" in field(row,"method","protocol").lower():
        return standalone_command(row,defaults)
    if protocol(row)=="SSH":
        try:
            resolve(row,defaults)
        except ValueError as exc:
            if str(exc) in ("Custom SSH option needs review","Unsupported SSH argument"):
                return ssh_arguments(row,defaults)
            raise
    return None

def moba_route(hosts,ports="",users=""):
    chain=hosts.split("__PIPE__")
    def column(value):
        if not value:
            return [""]*len(chain)
        fields=value.split("__PIPE__")
        if len(fields)!=len(chain):
            raise ValueError("Gateway counts differ. Check the host, port and user for each hop.")
        return fields
    hops=[]
    for i,(host,port,user) in enumerate(zip(chain,column(ports),column(users)),1):
        if user.lower() in ("<default>","<none>"):
            user=""
        if not re.fullmatch(r"[a-zA-Z0-9_.][a-zA-Z0-9_.-]*",host) or host.lower() in ("none","off","false","no","0"):
            raise ValueError(f"Check hostname for gateway {i}")
        try:
            hop=route({"use proxy":"3","jump ip":host,"jump port":port,"jump user":user})
        except ValueError as exc:
            raise ValueError(f"Gateway {i} · {exc}")
        if not hop or hop in hops:
            raise ValueError(f"Missing or repeated gateway {i}")
        hops.append(hop)
    return ",".join(hops)

def vnc(host,port):
    if "@" in host:
        raise ValueError("Enter a VNC hostname without a login")
    # A VNC display suffix can coexist with MobaXterm's default port.
    # An unbracketed IPv6 address is always a single host.
    inline=None
    if host.startswith("["):
        bracketed=re.fullmatch(r"\[([0-9a-fA-F:]+)\](?::([0-9]{1,5}))?",host)
        if not bracketed:
            raise ValueError("Check bracketed VNC address")
        host,inline=bracketed.groups()
        ipaddress.IPv6Address(host)
    elif host.count(":")==1:
        host,inline=host.split(":")
    if not host:
        raise ValueError("Missing VNC host")
    host,port=connection({"ip":host,"port":port})
    if inline is not None:
        if not re.fullmatch(r"[0-9]{1,5}",inline) or int(inline)>65535:
            raise ValueError("Check VNC display or port")
        n=int(inline)
        resolved=5900+n if n<100 else n
        if port not in (None,5900,resolved):
            raise ValueError(f"VNC address implies port {resolved} but the port field is {port}. Enter host and port separately.")
        port=resolved
    return "vnc:"+host,port or 5900

def configure_moba(env,options):
    labels=options.get("labels",{})
    approved=set(options.get("commands",[]))
    ssh,rdp,jump=(options.get(k,"").strip() for k in ("ssh","rdp","jump"))
    for name in (ssh,jump):
        if name and (not ssh_login(name) or len(name)>128):
            raise Invalid("Check the default SSH or jump account.")
    for name in [rdp,*labels.values()]:
        if name and (len(name)>255 or re.search(r"[\x00-\x1f\[\]/,;:<>]",name)):
            raise Invalid("Enter an RDP account without brackets or a password.")
    for uid,row in env.items():
        proto=row.get("method")
        if proto not in ("SSH","RDP") or row.get("moba issue"):
            continue
        tags=row["_changes"]=[]
        login=row.get("user","")
        if proto=="RDP" and login.startswith("[") and login.endswith("]"):
            row["user"]=labels.get(login,"").strip()
            tags.append("label mapped" if row["user"] else "label left for manual login")
        elif not login and (ssh if proto=="SSH" else rdp) and not (proto=="SSH" and "@" in row.get("ip","")):
            row["user"]=ssh if proto=="SSH" else rdp
            tags.append("default login")
        if jump and row.get("jump ip"):
            count=len(row["jump ip"].split("__PIPE__"))
            names=row.get("jump user","")
            parts=names.split("__PIPE__") if names else [""]*count
            if len(parts)==count:
                for j,name in enumerate(parts):
                    if name.lower() in ("","<default>","<none>"):
                        parts[j]=jump
                        tags.append("default jump "+str(j+1))
                row["jump user"]="__PIPE__".join(parts)
        cmd=row.pop("remote command","")
        if proto=="SSH" and cmd:
            if uid in approved:
                if len(cmd.encode())>4096 or any(not c.isprintable() for c in cmd):
                    raise Invalid("Startup command must be a single printable line of at most 4096 bytes.")
                row["_approved"]=cmd
                tags.append("startup command saved")
            else:
                tags.append("startup command excluded")

def plan(env, db, defaults,mode="convert",meta=None):
    old={}
    endpoints=set()
    for ident,parent,name,target,port,login,jump in db.execute(
        "SELECT id,parent,name,target,port,rdp_login,COALESCE(jump,'') FROM items LEFT JOIN routes ON routes.item=items.id ORDER BY id"):
        old.setdefault((parent,name.casefold()),[]).append((ident,target))
        if target:
            endpoints.add((target,port,login,jump))
    groups={}
    bad=[]
    hosts=[]
    originals={}
    desktops={}
    for uid,row in env.items():
        if uid in ROOT or uid=="__PAC_SHELL__" or not isinstance(row,dict):
            continue
        name=field(row,"name","title")[:256]
        if not name:
            continue
        parent=field(row,"parent")

        if flag(row,"_is_group","is_group"):
            groups[uid]=(name,parent)
        elif "method" in row or "protocol" in row:
            originals.setdefault((parent,name),uid)
            fav=flag(row,"favorite","favourite","_is_favourite","_is_favorite")
            try:
                if mode=="moba" and row.get("moba issue"):
                    raise ValueError(row["moba issue"])
                if mode=="moba" and row.get("method")=="SMB":
                    url=row.get("url","")
                    if not re.fullmatch(r"smb://[a-zA-Z0-9._-]+/[^?#\s]+",url):
                        raise ValueError("Check Windows share path")
                    hosts.append((parent,name,url,None,fav,"","",None,"",""))
                    continue
                if mode=="moba" and row.get("method")=="VNC":
                    target,port=vnc(field(row,"ip"),field(row,"port"))
                    hosts.append((parent,name,target,port,fav,"","",None,"",""))
                    continue
                if mode=="moba" and row.get("method")=="WEB":
                    hosts.append((parent,name,website(row.get("url")),None,fav,"","",None,"",""))
                    continue
                if mode=="sshconfig":
                    hosts.append((parent,name,row["alias"],None,False,"","",None,"",""))
                    continue
                custom=standalone(row,defaults) if mode=="native" else None
                if custom:
                    hosts.append((parent,name,custom,None,fav,"","",None,"",""))
                    continue
                if mode=="moba" and row.get("jump ip"):
                    jump=moba_route(row["jump ip"],row.get("jump port",""),row.get("jump user",""))
                    direct={k:v for k,v in row.items() if k not in ("jump ip","jump port","jump user","use proxy")}
                    (target,port,login,_),_=resolve(direct,defaults)
                    parsed=row
                else:
                    (target,port,login,jump),parsed=resolve(row,defaults)
                    if mode!="moba" and login is not None:
                        settings,tags,domain=desktop_options(row)
                        if domain:
                            if not login: raise ValueError("Windows domain needs a username")
                            if "\\" in login or "@" in login:
                                if not login.lower().startswith(domain.lower()+"\\") and not login.lower().endswith("@"+domain.lower()):
                                    raise ValueError("Conflicting Windows domain and login")
                            else:
                                login=domain+"\\"+login
                                if len(login)>255: raise ValueError("Windows login too long")
                        if settings: desktops[uid]=(tags,settings)
            except ValueError as exc:
                if mode=="moba" and row.get("method")=="WEB":
                    hosts.append((parent,name,None,None,fav,"","",None,"","Web · "+str(exc)))
                    continue
                if mode=="moba" and row.get("method")=="VNC":
                    hosts.append((parent,name,None,None,fav,"","",None,"","VNC · "+str(exc)))
                    continue
                why=str(exc) if type(exc)==ValueError and str(exc) else "Invalid host, login or port"
                hosts.append((parent,name,None,None,fav,"","",None,"",(protocol(row) or ("Generic" if "generic" in field(row,"method").lower() else "Other"))+" · "+why))
                continue
            keyfile=field(parsed,"public key","identity file","identityfile")
            if not keyfile.startswith(("/","~/")):
                keyfile=""
            desc=field(row,"description")[:4096] if parsed is row else ""
            hosts.append((parent,name,target,port,fav,desc,keyfile[:4096],login,jump,
                          "Check extracted destination" if parsed is not row else ""))
    def chain(uid):
        names=[]
        seen=set()
        while uid not in ROOT:
            if uid in seen or uid not in groups or len(names)>=64:
                raise ValueError()
            seen.add(uid)
            name,uid=groups[uid]
            names.append(name)
        return tuple(reversed(names))
    folders={}
    for uid,(name,_) in groups.items():
        try:
            path=chain(uid)
            folders.setdefault(normal(path),path)
        except ValueError:
            bad.append((name,"Missing or circular parent"))
    nodes=[]
    used=set()
    blocked=set()
    parent_ids={():None}
    for path in sorted(folders):
        prefix=path[:-1]
        if prefix in blocked:
            blocked.add(path)
            continue
        matches=old.get((parent_ids[prefix],path[-1]),[])
        if len(matches)>1 or (matches and matches[0][1] is not None):
            blocked.add(path)
            bad.append((" / ".join(folders[path]),"Folder name conflict"))
            continue
        existing=matches[0][0] if matches else -len(nodes)-1
        parent_ids[path]=existing
        nodes.append((path,"folder",existing,folders[path][-1]))
    for parent,name,target,port,fav,desc,key,login,jump,reason in hosts:
        try:
            prefix=normal(chain(parent))
        except ValueError:
            bad.append((name,"Missing or circular parent"))
            continue
        path=prefix+(name.casefold(),)
        matches=old.get((parent_ids.get(prefix),path[-1]),[])
        replace=None
        if mode=="native" and len(matches)==1 and matches[0][1]=="asbru:"+str(originals[parent,name]):
            replace=matches[0][0]
        if prefix in blocked:
            bad.append((name,"Parent folder conflict"))
        elif matches and replace is None:
            bad.append((" / ".join(folders.get(prefix,())+(name,)),"Existing name in TermForge"))
        elif path in used or path in folders:
            bad.append((" / ".join(folders.get(prefix,())+(name,)),"Name already used in folder"))
        else:
            used.add(path)
            if target is None:
                nodes.append((path,"fix",replace,name,reason,fav))
                continue
            if login is not None and meta is not None and originals[parent,name] in desktops:
                meta[path]=desktops[originals[parent,name]]
            broken=False
            if mode=="sshconfig" and meta is not None and env[originals[parent,name]]["detail"]:
                detail=env[originals[parent,name]]["detail"]
                broken=detail.startswith(REFUSED)
                meta[path]=([detail],"")
            if mode=="moba" and meta is not None:
                source=env[originals[parent,name]]
                meta[path]=(source.get("_changes",[]),source.get("_approved",""))
            kind="extracted" if reason else "review" if broken or (target,port,login,jump) in endpoints else "host"
            if target.startswith("cmd:"): kind="command"
            endpoints.add((target,port,login,jump))
            nodes.append((path,kind,replace,name,target,port,fav,desc,key,login,jump))
    nodes.sort(key=lambda n:n[0])
    return nodes,bad

def show(nodes,bad,signature,meta=None):
    print("preview",signature,sep="\t")
    for idx,node in enumerate(nodes):
        path,kind,old,name,*details=node
        hint=""
        if kind=="folder":
            hint="Existing folder" if old>0 else "Folder"
        elif kind=="command":
            hint="Generic Command · "+Path(generic_args(details[0][4:])[0]).name+" · review before launch"
        elif kind=="fix":
            hint=details[0]
        else:
            target,port,fav,desc,key,login,jump=details
            hint=target+(" · "+str(port) if port else "")+(" · ★" if fav else "")
            if target.startswith("smb://"):
                hint="SMB · Dolphin · "+target
            elif target.startswith("web:"):
                hint="Web · "+target[4:]
            elif target.startswith("vnc:"):
                hint="VNC · "+target[4:]+" · "+str(port)+" · direct"
            elif login is not None:
                hint="RDP · "+hint+(" · "+login if login else "")+(" via "+jump if jump else "")
            else:
                hint="SSH · "+hint+(" via "+jump if jump else "")
            if meta and path in meta:
                for change in meta[path][0]:
                    hint+=" · "+change
            if kind=="extracted": hint+=" · verify extracted fields"
            if key: hint+=" · key path"
            if REFUSED in hint: hint+=" · cannot connect until this is fixed"
            elif kind=="review": hint+=" · repeated destination · tick to keep this name too"
        if kind!="folder" and old: hint+=" · replaces disabled shortcut"
        print(kind,idx,len(path)-1,name,hint,sep="\t")
    for name,why in bad:
        print("skip",0,0,name,why,sep="\t")

def commit(db,dbfile,nodes,selected,mode="convert",meta=None,total=None):
    if not selected or not selected.issubset(range(len(nodes))):
        raise Invalid("Select at least one entry.")
    needed=set()
    for idx in selected:
        path=nodes[idx][0]
        for n in range(1,len(path)+1):
            needed.add(path[:n])
    if not any(n[0] in needed and (n[1]!="folder" or n[2]<0) for n in nodes):
        raise Invalid("No new items selected.")
    fd,backup=tempfile.mkstemp(prefix={"moba":"before-moba-","sshconfig":"before-sshconfig-"}.get(mode,"before-asbru-"),suffix=".sqlite3",dir=dbfile.parent)
    os.close(fd)
    try:
        reader=sqlite3.connect(dbfile.as_uri()+"?mode=ro",uri=True)
        copy=sqlite3.connect(backup)
        try:
            reader.backup(copy)
            if copy.execute("PRAGMA quick_check").fetchone()!=("ok",):
                raise Invalid("Backup verification failed. Nothing imported.")
        finally:
            copy.close()
            reader.close()
    except Exception:
        Path(backup).unlink(missing_ok=True)
        raise
    ids={():None}
    folders=hosts=desktops=commands=websites=vncs=shares=0
    changes=[]; hops=0; routed=0
    for node in nodes:
        path,kind,existing,name,*details=node
        if path not in needed:
            continue
        if kind=="folder":
            if existing>0:
                ids[path]=existing
            else:
                ids[path]=db.execute("INSERT INTO items(parent,name) VALUES(?,?)",(ids[path[:-1]],name)).lastrowid
                folders+=1
        else:
            target,port,fav,desc,key,login,jump=details
            if existing:
                ident=existing
                db.execute("UPDATE items SET target=?,port=? WHERE id=?",(target,port,ident))
                db.execute("DELETE FROM routes WHERE item=?",(ident,))
            else:
                ident=db.execute("INSERT INTO items(parent,name,target,port,favorite) VALUES(?,?,?,?,?)",
                    (ids[path[:-1]],name,target,port,fav)).lastrowid
            db.execute("INSERT INTO routes(item,rdp_login,jump) VALUES(?,?,?)",(ident,login,jump))
            if meta and path in meta:
                tags,cmd=meta[path]
                changes.extend(tags)
                if isinstance(cmd,dict):
                    db.execute("INSERT OR REPLACE INTO profiles(item,settings) VALUES(?,?)",(ident,json.dumps(cmd)))
                elif cmd:
                    db.execute("INSERT INTO profiles(item,settings) VALUES(?,?)",(ident,json.dumps({"ssh_start":cmd})))
            elif mode=="moba":
                changes.append("corrected")
            if jump:
                routed+=1
                hops+=1+jump.count(",")
            if login is not None:
                desktops+=1
            if desc or key:
                db.execute("INSERT INTO asbru_info(item,description,key_path) VALUES(?,?,?)",(ident,desc,key))
            if target.startswith("smb://"): shares+=1
            elif target.startswith("web:"): websites+=1
            elif target.startswith("vnc:"): vncs+=1
            elif kind=="command": commands+=1
            else: hosts+=1
    db.commit()
    if mode=="moba" and total is not None:
        imported=hosts+commands+websites+vncs+shares
        print(f"{imported} of {total} sessions imported · {total-imported} skipped or unchecked")
        print(f"{hosts-desktops} SSH · {desktops} RDP · {websites} websites · {vncs} VNC · {shares} SMB · {commands} generic commands")
        print(f"{folders} new folders · {routed} routes with {hops} jump hosts")
        print(f"{changes.count('label mapped')} labels mapped · {changes.count('label left for manual login')} left for manual login")
        print(f"{changes.count('default login')} default destination logins · {sum(x.startswith('default jump') for x in changes)} default jump logins")
        print(f"{changes.count('startup command saved')} startup commands saved · {changes.count('startup command excluded')} excluded · {changes.count('corrected')} corrected manually")
        print(f"Backup saved at {backup}")
        return
    if mode=="sshconfig":
        print(f"Imported {hosts} SSH aliases and {folders} folders from your SSH config. Backup saved at {backup}")
        return
    print(f"Imported {hosts-desktops} SSH, {desktops} RDP and {folders} folders. {commands} commands, {websites} websites, {vncs} VNC. Backup saved at {backup}")

def run(action,dbfile,source,mode="convert"):
    dbfile=dbfile.resolve()
    if mode=="moba":
        import json
        records=sys.stdin.readline()
        env=json.loads(records)
        if not isinstance(env,dict) or not env or len(env)>10000:
            raise Invalid("Invalid bookmark data.")
        digest=hashlib.sha256(records.encode()).hexdigest()
        defaults={}
        options=env.pop("__tf_options",{})
        configure_moba(env,options)
    elif mode=="sshconfig":
        digest,env,unusable=ssh_config(source)
        defaults={}
    else:
        digest,env,defaults=parse(source)
    db=sqlite3.connect(dbfile.as_uri()+"?mode=rw",uri=True,timeout=4)
    try:
        db.execute("PRAGMA foreign_keys=ON")
        db.execute("BEGIN IMMEDIATE" if action=="import" else "BEGIN")
        meta={}
        total=sum("method" in r for r in env.values() if isinstance(r,dict)) if mode=="moba" else None
        nodes,bad=plan(env,db,defaults,mode,meta)
        if mode=="sshconfig": bad=unusable+bad
        signature=hashlib.sha256((digest+mode+repr(nodes)).encode()).hexdigest()
        if action=="preview":
            show(nodes,bad,signature,meta)
        elif action=="import":
            lines=sys.stdin.read().splitlines()
            values=lines[0].split() if lines else []
            if not values or values[0]!=signature:
                raise Invalid("Source or profiles changed. Reopen the preview.")
            selected={int(i) for i in values[1:]}
            for line in lines[1:]:
                idx,proto,host,port,user,jump=line.split("\t")
                i=int(idx)
                if i not in selected or nodes[i][1]!="fix" or proto not in ("SSH","RDP","CMD","WEB","VNC"):
                    raise Invalid("Invalid correction. Reopen preview.")
                path,_,replace,name,_,fav=nodes[i]
                if proto=="VNC":
                    try:
                        target,port=vnc(host,port)
                    except ValueError as exc:
                        raise Invalid(name+" · "+str(exc))
                    nodes[i]=(path,"host",replace,name,target,port,fav,"","",None,"")
                    continue
                if proto=="WEB":
                    try:
                        target=website(host)
                    except ValueError as exc:
                        raise Invalid(name+" · "+str(exc))
                    nodes[i]=(path,"host",replace,name,target,None,fav,"","",None,"")
                    continue
                if proto=="CMD":
                    try:
                        generic_args(host)
                    except ValueError as exc:
                        raise Invalid(name+" · "+str(exc))
                    nodes[i]=(path,"command",replace,name,"cmd:"+host,None,fav,"","",None,"")
                    continue
                try:
                    target,port,login,via=destination({"ip":host,"port":port,"user":user},proto)
                    if jump:
                        via=",".join(route({"jump host":part}) for part in jump.split(","))
                        if any(not hop for hop in via.split(",")) or len(set(via.split(",")))!=len(via.split(",")):
                            raise ValueError()
                        if not via or via!=jump:
                            raise ValueError()
                except ValueError:
                    raise Invalid("Check destination, login, port and jump for "+name)
                nodes[i]=(path,"host",replace,name,target,port,fav,"","",login,via)
            if any(nodes[i][1]=="fix" for i in selected):
                raise Invalid("Complete all selected corrections.")
            commit(db,dbfile,nodes,selected,mode,meta,total)
        else:
            raise Invalid("Unsupported action.")
    finally:
        db.close()

if __name__=="__main__":
    try:
        if sys.argv[1]=="argv":
            try:
                sys.stdout.buffer.write(b"\0".join(v.encode() for v in generic_args(sys.stdin.read())))
            except ValueError as exc:
                raise Invalid(str(exc))
        else:
            run(sys.argv[1],Path(sys.argv[2]),Path(sys.argv[3]),sys.argv[4] if len(sys.argv)>4 else "convert")
    except Invalid as exc:
        print(str(exc))
        sys.exit(1)
    except Exception:
        print("Import failed. Check file access, database availability and disk space.")
        sys.exit(1)
