# TermForge

A connection manager for Linux. SSH, SFTP, RDP, web pages and more in tabs, with a folder
tree for many servers. Written in Rust with GTK 4 and VTE, made for KDE Plasma on Wayland.

Do not judge me for my taste: I 'build' it to serve me, in my environment and by my
personal preferences. It is heavily inspired by Ásbrú Connection Manager and MobaXterm.

![Main window](docs/images/main.png)

**Status: public beta.** TermForge is in daily use on Fedora 45 with Plasma. It was also
tested on Ubuntu 26.04 with KWin and Xfce. Other distributions and desktops, such as
GNOME, are not tested yet. Please [report](https://github.com/danielbgto/termforge/issues) what you find.

## Features

- **SSH** in tabs and split panes, with jump hosts, tunnels, free OpenSSH options and
  a live strip for CPU, memory, network and disk. It uses your installed OpenSSH, so
  `~/.ssh/config`, keys and the agent work as usual.
- **SFTP** with two panes, columns to sort, drag and drop, a transfer queue and clear
  questions before anything is replaced or deleted. Fast with many small files, also over
  slow lines.
- **RDP** inside a tab or in its own window, with shared clipboard for text and
  pictures, dynamic resolution, the full keyboard and SSH jump hosts.
- **Web pages** open in tabs next to your terminals, for example the web interface of a
  router, firewall or server. Each saved page keeps its own login. Private mode, search
  in the page and zoom are built in. If a certificate is not trusted, TermForge shows
  the reason before you decide. One button opens the page in your normal browser.
- **More types:** VNC, SMB shares, local shells and commands.
- **Folder tree** with search, favourites and history. It handles thousands of hosts.
- **Import** from Ásbrú Connection Manager, MobaXterm and `~/.ssh/config`.
- **Clusters:** type once and send it to several servers.
- **Highlighting** of terminal output with ChromaTerm rules, built in and fast.
- **Passwords** stay in the desktop wallet, never in files.
- **Session logs** and a searchable command history.
- Tabs can move to their own window. Tray icon, themes and your own shortcuts.

| SFTP | Tunnels |
| --- | --- |
| ![SFTP](docs/images/sftp.png) | ![Tunnels](docs/images/tunnels.png) |

## Install

There are no ready packages in the repository. The scripts below build TermForge, run
all tests and create a package. They work as a normal user. Only the installation
needs `sudo`. Your connections stay in your home folder if you remove the package.

### Fedora

```bash
sudo dnf install git rust cargo gcc pkgconf-pkg-config gtk4-devel vte291-gtk4-devel \
  webkitgtk6.0-devel freerdp-devel libwinpr-devel openssh-clients fuse-sshfs fuse3 \
  ksshaskpass libsecret python3-pyyaml rpm-build desktop-file-utils tar gzip
git clone https://github.com/danielbgto/termforge.git
cd termforge
bash build-rpm.sh
sudo dnf install ./dist/termforge-*.x86_64.rpm
```

### Ubuntu and Debian

```bash
sudo apt install git rustc cargo gcc pkg-config libgtk-4-dev libvte-2.91-gtk4-dev \
  libwebkitgtk-6.0-dev freerdp3-dev libwinpr3-dev openssh-client sshfs fuse3 \
  ksshaskpass libsecret-tools python3-yaml dpkg-dev desktop-file-utils
git clone https://github.com/danielbgto/termforge.git
cd termforge
bash build-deb.sh
sudo apt install ./dist/termforge_*_amd64.deb
```

Ubuntu 26.04 has all that is needed. Ubuntu 24.04 needs a newer Rust from
[rustup.rs](https://rustup.rs). TermForge is developed on Fedora with Plasma, so please
report what does not work here.

### Without a package

```bash
bash build.sh
./target/debug/termforge
```

TermForge needs GTK 4.12, VTE 0.72, FreeRDP 3.15, WebKitGTK 6.0 and Rust 1.89, or newer.
These optional programs add features:

| Program | For |
| --- | --- |
| `freerdp`, on Ubuntu `freerdp3-x11` | RDP in its own window |
| `virt-viewer` | VNC |
| `dolphin`, `kio-extras` | SMB shares |
| `chromaterm` | ChromaTerm itself instead of the built-in highlighting |

## First steps

1. **New** creates a connection. Leave the port empty to use your OpenSSH settings.
2. **File** menu: import what you already have. A preview shows everything first.
3. Double-click a connection to open it. Right-click it for SFTP and more.
4. **Edit → Preferences** has the look, the terminal, logging and all shortcuts.

Session logs and command history are on by default and are not encrypted. Turn them off
under Preferences → Session Logging if your terminals show sensitive data.

The [user guide](docs/guide.md) explains the rest.

## Known problems

- An embedded RDP connection to an **xrdp** server can end right after the login if a
  session is still open there. Press R to connect again. This was not seen with Windows.
- RDP cannot copy files through the clipboard. Use a shared folder.
- Microsoft RD Gateway is not supported.
- Web pages in tabs do not download files or open new windows. Use the button for your
  normal browser.
- Only x86_64 Linux is built and tested.

## Help and contributions

- Bugs and ideas: [Issues](https://github.com/danielbgto/termforge/issues). Please remove
  host names, addresses and passwords from texts and pictures.
- Security problems: report them privately, see [SECURITY.md](SECURITY.md).
- Changes: [CHANGELOG.md](CHANGELOG.md).
- Pull requests are welcome. Run `bash build.sh` first. It runs all tests. Your
  contribution is then under the license of the project.

## License

Copyright © 2026 TermForge contributors

TermForge is free software under the GNU General Public License, version 3 only
([LICENSE](LICENSE)). It comes without any warranty.

The default highlighting rules in `src/highlight.yml` come from
[ChromaTerm](https://github.com/hSaria/ChromaTerm) and are under the MIT license in that
file. The libraries that TermForge uses keep their own licenses.

TermForge is not connected with Ásbrú Connection Manager, MobaXterm, ChromaTerm,
FreeRDP, KDE or Microsoft. Their names belong to their owners.
