# TermForge user guide

- [Connections and folders](#connections-and-folders)
- [Terminals, tabs and splits](#terminals-tabs-and-splits)
- [SSH](#ssh)
- [SFTP](#sftp)
- [RDP](#rdp)
- [Other connection types](#other-connection-types)
- [Passwords](#passwords)
- [Import, export and backup](#import-export-and-backup)
- [Highlighting](#highlighting)
- [Session logs and command history](#session-logs-and-command-history)
- [Monitoring](#monitoring)
- [Clusters](#clusters)
- [Look, tray and shortcuts](#look-tray-and-shortcuts)
- [Files on your computer](#files-on-your-computer)
- [Troubleshooting](#troubleshooting)

## Connections and folders

- **New** saves a connection, **New folder** makes a group. Select a folder first to
  create something inside it. **Quick** opens a connection without saving it.
- Double-click a connection to open it, or a folder to open and close it.
  Preferences → Main Options can change this to a single click.
- Edit (F2) changes a connection. Its folder can be changed there too. The protocol is
  fixed after the first save.
- Deleting a folder deletes everything in it, after a question.
- **Search** shows each match below its folders, also if those are closed. If the name
  of a folder matches, you see all it contains.
- The star keeps favourites. The clock lists the connections opened since the start of
  the program.

## Terminals, tabs and splits

- **Split right** and **Split below** start the same session again next to the current
  one. To open another server there, right-click it in the tree and choose Open in
  right pane or Open in lower pane.
- Drag a tab out of the tab bar to move it to its own window. Drag it back, or use
  Attach back. The session keeps running.
- When a session ends, press Return or R to reconnect, or Esc to close it.
- New output in a tab that is not on screen turns its name blue. A tab with an ended
  session is red.
- Closing a tab with a running session asks first.
- In a terminal, F1 to F12, Ctrl+letter and Alt+letter go to the program. F11 stays full
  screen. Shortcuts that you choose yourself work in terminals too.
- Hold Ctrl and turn the mouse wheel to zoom.

## SSH

TermForge starts the installed OpenSSH. An alias from `~/.ssh/config` works as a host
name and brings its user, port, key and jump hosts. Host fields also take `host:port`.

**Jump hosts** are under Network Settings, one per row, in the order from your computer
to the server. Leave the list empty to use your OpenSSH settings.

**SSH Tunnels** opens ports together with the connection:

| Type | Meaning |
| --- | --- |
| Local | A port on this computer leads to a host that the server can reach. |
| Remote | A port on the server leads to a host that this computer can reach. |
| SOCKS proxy | Programs on this computer reach the network through the server. |

- Enter a port, such as `8080`. It is then open for the machine itself only. To open it
  for others, write the address first, such as `0.0.0.0:8080`. For a remote tunnel the
  server must allow this with `GatewayPorts`.
- **Tunnels only** opens no shell. The terminal stays empty after the login.
- Tunnels close with their terminal. A split or a duplicate of the session has none.

**Other options** under Protocol Options takes options of the `ssh` command. For an old
device this can be:

    -o KexAlgorithms=+diffie-hellman-group14-sha1 -o HostKeyAlgorithms=+ssh-rsa

OpenSSH checks them when you save. They also apply to SFTP and monitoring, but not to
jump hosts. Options that start a program on this computer, such as `ProxyCommand`, belong
in `~/.ssh/config`.

**On login** runs a command on the server after the login. You are asked each time.

**First connection:** OpenSSH shows the fingerprint of a new server. Compare it with a
trusted source before you accept. TermForge never removes a known key.

**Retry once after failure** (Advanced Parameters) tries again 5 seconds after a lost
connection, if you are still in that tab. After a retry, the session must last 5 minutes
to get another one.

## SFTP

Right-click a connection and choose SFTP files, or press SFTP to open the files of the
session on screen. If that tab has no server, TermForge offers the connection that is
selected in the list. Your computer is on the left and the server on the right.

- Click a column title to sort. Right-click a title to choose the columns. Columns without
  enough room are left out until the window is wider.
- Copy with drag and drop, Upload and Download, or Ctrl+C and Ctrl+V.
- Several copies wait in a queue. Expand **Transfers** to see it. If one stops with an
  error, the others wait until you press Resume queue.
- If a file exists, you can overwrite it, skip it or keep both. A replacement is written
  under a temporary name first, so an interrupted copy does not damage the old file.
- A link shows where it leads, and a link to a folder opens it. Copying skips links.
- **Delete is permanent.** There is no Trash. Folders with content need an extra tick,
  and TermForge shows how much is inside.
- Permissions takes numbers such as 640. The server decides if it accepts them.
- Files cannot be edited in place.

SFTP uses SSHFS and opens its own connection. It may ask for the password again. Lists
and small files use a second channel of this connection, which is faster. If the server
allows only one, all goes through SSHFS.

## RDP

Under Protocol Options, **Window size** decides where the desktop opens. *Embed in tab*
shows it in TermForge. Every other choice uses the window of FreeRDP.

In a tab:

- **Keyboard.** The desktop gets every key while it has the focus, also Alt+Tab and the
  Super key. Press the right Ctrl key alone to use your own shortcuts again. Click the
  desktop to give the keys back. *Do not grab keyboard* turns this off.
- **Clipboard.** Text and pictures copy both ways with *Enable shared clipboard*.
  **Send** and **Get** repeat it by hand. For files, share a folder instead.
- **Dynamic resolution** follows the size of the tab, if the server supports it.
- **Desktop** switches between the desktop and the text console with the login,
  certificate questions and errors.
- `+auto-reconnect` in Other options reconnects after a network failure.

**Login.** Enter the user and the Windows domain separately, or leave the domain empty
and enter `DOMAIN\user` or `user@domain`.

**Certificates.** Check the certificate of the server. Turning the check off means that
nobody verifies which computer you talk to.

**Jump hosts** work for RDP too. The last SSH host opens the way to the desktop.

**Shared folders** can be read and changed by programs on the remote side. Use a folder
only for this.

**Other options** accepts these switches:

    /sec:tls /sec:nla /sec:rdp /network:lan /network:wan /network:auto
    /network:broadband /gfx /gdi:sw /gdi:hw +auto-reconnect /smart-sizing
    /span /floatbar +wallpaper -wallpaper +themes -themes +window-drag
    -window-drag +menu-anims -menu-anims

## Other connection types

- **VNC** opens `remote-viewer` in its own window. Check if the connection is encrypted.
- **Web browser** opens a page in a tab, for example the web interface of a router. Choose
  *Web Browser (HTTP/HTTPS)* as the protocol and enter the address.
  - Each saved page has its own cookies, so two logins to the same site do not mix.
    *Private browsing* keeps nothing.
  - The bar has buttons to search in the page, to zoom and to open the page in your normal
    browser. TermForge remembers the zoom of each saved page.
  - If a certificate is not trusted, TermForge shows the reason and the details. After you
    check them, you can continue in a private tab. The exception ends with that tab.
  - Use your normal browser for downloads and for logins that open a new window. TermForge
    blocks downloads and says so.
- **SMB** opens a share in Dolphin.
- **Local shell** and **Generic command** run on your computer. A command is one program
  with its arguments, without pipes. You are asked before it runs.

## Passwords

- Saved passwords go to the desktop wallet. The database holds only a reference.
- An empty password field in the editor keeps the saved password. Tick *Forget* to remove
  it.
- Preferences → Password Management lists the saved entries. **Show** asks for your
  desktop login first. The installed package brings the rule for this. Without the
  package, install it once:

      sudo install -Dm644 packaging/io.github.danielbgto.termforge.policy \
        /usr/share/polkit-1/actions/io.github.danielbgto.termforge.policy

- Codes for a second factor are always typed by hand.
- `bash check-keyring.sh` tests if the wallet answers. It reads no passwords.

## Import, export and backup

All imports show a preview, make a backup of your database and never replace a
connection that you have. Passwords are never imported.

- **Ásbrú:** export there with Preferences → Export config → Settings as yml, then use
  File → Import Ásbrú YAML. *Convert Ásbrú to SSH and RDP* reads hosts out of generic
  commands. Check each row.
- **MobaXterm:** File → Import MobaXterm bookmarks reads `.mxtsessions` and
  `MobaXterm.ini`.
- **OpenSSH:** File → Import SSH config lists the hosts of `~/.ssh/config`. The
  connections keep using their alias, so later changes in that file still apply.
- **TermForge:** File → Export sessions and settings writes one file for another
  computer. File → Import TermForge backup reads it. *Merge* keeps what you have.
  *Replace* removes the current tree first.

Exports and backups are not encrypted and contain your hosts and user names. Generic
commands are exported only if you ask for it.

## Highlighting

The Highlighting button in the toolbar offers ChromaTerm, Rust (built in) and Off. A
change never ends a session. Where it cannot apply at once, it applies to new tabs.

The built-in engine uses the rules of ChromaTerm. It reads your `~/.chromaterm.yml`, or
its own rules if there is none. Preferences → Terminal Options → **Edit rules…** opens
the file. A rule looks like this:

    rules:
    - description: Production hosts
      regex: \bprod[-\w]*
      color: b#8b0000 f#ffffff bold

`f#` is the text and `b#` the background. Styles are bold, italic, underline, strike,
invert and blink. Add `exclusive: true` to keep other rules away from the match. A rule
with a mistake is skipped, and TermForge shows the reason.

## Session logs and command history

**Both are on by default and are not encrypted.** They hold what the terminal shows, so
printed secrets can end up there. Hidden password input is not recorded. Local shells and
SSH are recorded, RDP and SFTP are not.

- Ctrl+Shift+L opens the logs. Search by host, date and text, and export matches to a ZIP.
- Ctrl+Shift+H opens the command history. A double click pastes a command without running
  it. Commands are recognised from the screen, so some can be missing.
- The REC button below a terminal pauses recording.
- Preferences → Session Logging has the global switches, redactions, folder and age
  limit (90 days by default). F2 → Logging sets it for one connection.

## Monitoring

The strip below an SSH terminal shows CPU, memory, network, uptime, users and disks of a
Linux server. Nothing is installed there. It uses the open connection where possible.
If the server refuses that, press Separate login. F2 → Monitoring turns it off or changes
the values and the interval. Users and disks refresh every ten seconds.

## Clusters

Connections → Clusters groups SSH sessions. Tick the terminals, enable broadcast and
type into the box at the bottom. Ctrl+Enter sends it to all of them. Esc stops
broadcasting. Check every prompt first and never send passwords this way.

## Look, tray and shortcuts

- View → Dark, Light or System. Terminal colours and fonts are under Preferences →
  Terminal Options.
- The connections panel can be on either side and can hide by itself. Drag its edge to
  change the width. This also works while it is set to hide.
- Preferences → Look and Feel has more choices for connections and tabs:
  - Protocol icons: pictures, or text such as SSH and RDP, plain or colourful.
  - Protocol in tab titles: before the name, after it, or hidden.
  - Lines of tabs: one line that scrolls, up to two or three lines, or as many as needed.
    It applies to tabs at the top or bottom.
  - Tab width: fixed, or as wide as the title.
  - Connection pop-up: short, normal or all details.
  - The line below the connection list can be turned off.
- Preferences → Advanced sets the rows in the list of open tabs.
- Ctrl+Shift+M hides the menu bar and shows it again.
- The tray icon can keep TermForge running when you close the window. File → Quit ends it.

| Keys | Action |
| --- | --- |
| Ctrl+N | New connection |
| Ctrl+Shift+K | Quick connect |
| Ctrl+Shift+T | Local terminal |
| Ctrl+Shift+W / Ctrl+Alt+W | Close tab / pane |
| Ctrl+Shift+E / O | Split right / below |
| Ctrl+Shift+D | Duplicate the session in a new tab |
| Ctrl+Shift+N | Move the tab to a new window, or back |
| Ctrl+Shift+R | Reconnect an ended session |
| Ctrl+Shift+C / V | Copy / paste in a terminal |
| Ctrl+Shift+F | Find a connection |
| Ctrl+Shift+P | Find an open tab |
| Ctrl+Tab, Alt+1 … Alt+9 | Last tab, tab by number |
| Ctrl+Shift+L / H | Session logs / command history |
| Ctrl+Shift+M | Menu bar |
| Ctrl+Comma | Preferences |
| F2 / F9 | Edit / connections panel, outside a terminal |
| F11 | Full screen |
| Ctrl+plus, minus, 0 or wheel | Zoom |

Preferences → Keybindings can change them and add keys for every menu item.

## Files on your computer

| Path | Content |
| --- | --- |
| `~/.local/share/termforge/connections.sqlite3` | Connections and settings |
| `~/.local/share/termforge/before-*.sqlite3` | Backups before an import or update |
| `~/.local/share/termforge/logs/` | Session logs and command history |
| `~/.local/share/termforge/web/` | Cookies and data of saved websites |

Quit TermForge before you copy the database. If `XDG_DATA_HOME` is set, it replaces
`~/.local/share`.

To try something without touching your data:

    XDG_DATA_HOME="$(mktemp -d)" termforge

## Troubleshooting

- **SFTP does not open:** the line below the lists says why, and its tooltip has the full
  text from SSH. If that does not help, run `bash check-sftp.sh user@server`. It tests the
  same way in a terminal and changes nothing.
- **A folder stays mounted after a crash:** find it with `findmnt -t fuse.sshfs` and
  unmount that path with `fusermount3 -u`. Never delete a mounted folder.
- **Another RDP client window:** choose the client under Protocol Options, or start with
  `TERMFORGE_RDP_CLIENT=xfreerdp termforge`.
- **ChromaTerm in another place:** set `TERMFORGE_CT` to its full path.
- **Broken icons:** try `TERMFORGE_ICON_THEME=Adwaita termforge`.
- **The build stops without memory:** run `CARGO_BUILD_JOBS=1 bash build.sh`.
- **After an update, "An older version is still running":** quit the old one, also in the
  tray, and start again.
- **"restart to finish the update" in the window title:** TermForge was updated while it
  was open. Your sessions go on. Restart it when it suits you.
