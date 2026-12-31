# Changelog

Each release lists what changed for users. Versions before 0.31.0 were private test
versions and were not published.

## 0.32.0 · 2026-12-31

Files (SFTP)
- Columns for size, date, permissions and owner. Click a title to sort. Right-click a
  title to choose the columns.
- Folders with many thousands of files open at once. Refresh keeps your place and your
  selection.
- Many small files upload and download much faster, most of all over a slow line. Large
  downloads are faster too.
- Links show where they lead. A link to a folder opens it.
- A failed login shows the reason from SSH. Closing the tab also ends a login that still
  waits for a password.
- The SFTP button offers the selected connection if the tab on screen has no server.
- The question about an existing file names the exact folder.
- Symbols of text, audio and video files are easy to see with a dark Breeze theme.

Less work for the processor, which saves battery
- Tabs without new output need no processor time. Monitoring needs much less.
- RDP transfers and draws only the parts of the picture that changed.
- Monitoring starts far fewer programs on the server. Users and disks refresh every ten
  seconds.

Other
- Endless colour codes in the output no longer fill the memory.
- A row no longer stays coloured after a right click or a drag.
- TermForge needs GTK 4.12 or newer.

## 0.31.9 · 2026-12-30

Logins
- `DOMAIN\user` works with host names in capital letters. OpenSSH used your local account
  name instead. A password saved for such a connection has to be saved once more.
- Monitoring uses the login of the terminal, also with a saved password. Before, each
  connection logged in twice, and a wrong password counted twice.
- SFTP works with a key file that has spaces in its path.

Sessions
- New tabs and reconnects still work after an update while TermForge is open. The window
  title says that a restart is due.
- A lost RDP connection reconnects, or ends with a message, also while you move the mouse
  or type. Before, the session often just closed.
- RDP through a jump host asks about a certificate once and reports a changed one. Expect
  one more question for each desktop after this update.

Files, web and logs
- Closing a tab or quitting asks first while files are being copied. Incomplete files are
  removed.
- Web pages in tabs can no longer save files by themselves. A message says so.
- Downloaded files respect your permission mask (umask).
- The session log continues at the next prompt after a private key without an END line.

Other
- The Connect button has an icon on GNOME and Ubuntu.
- Updated the libraries for the tray icon (zbus 5.19.2, zvariant 5.15.2), which had
  security notices (RUSTSEC-2026-0740 and RUSTSEC-2026-0741).

## 0.31.8 · 2026-12-29

- Merging a backup links a cluster to the right connection when several have the same
  name, address and login but different settings. If it is not clear which one is meant,
  the cluster member is left out and the result says so.
- Recordings that reported a write error are marked in the list and in the export. The
  ZIP then contains INCOMPLETE.txt. An empty compressed recording stops the export.
- The Ásbrú and MobaXterm import accepts logins of the form account@domain for SSH and
  jump hosts, like the rest of the app.
- The SSH config import says how many hosts it left out above 2,000. Hosts of a config
  that OpenSSH refuses are not selected at first.
- The disk display shows mount names with spaces in full.
- The arrows for more lines of tabs appear at once when you lower the number of lines.

## 0.31.7 · 2026-12-28

- Tabs can take several lines: up to two, up to three, or as many as needed. Dragging,
  closing, the menu and separate windows work as with one line.
- The list of open tabs is easy to read again. Themes such as Breeze made its text grey.

## 0.31.6 · 2026-12-28

- Tabs can be as wide as their title.
- Connections and tabs can show the protocol as text, such as SSH or RDP, in one colour
  or colourful.
- The protocol in tab titles can stand before the name, after it, or be hidden. Titles
  that you wrote yourself do not change.
- The pop-up of a connection is wide enough for long lines and can show fewer or more
  details. The list of open tabs fits the longest title, and its number of rows can be set.
- The details below the connection list always take one line. The list no longer moves
  when you select a connection.
- The Connections panel can also be resized while it hides automatically. Drag its edge.
- Updated the library for the tray icon (zbus 5.19.1), which had a security notice
  (RUSTSEC-2026-0724).

## 0.31.5 · 2026-12-26

- Progress lines, such as those of dnf, no longer flicker or disappear with
  highlighting. Both ChromaTerm and the built-in highlighting were affected.
- README and user guide describe web pages in tabs.

## 0.31.4 · 2026-12-23

- With GTK 4.22 and themes such as Yaru or Arc, the window could become transparent
  after a change of the settings. This is fixed.
- View → Dark works with these themes and with Greybird, the theme of Xubuntu.
- System stays dark if the desktop uses a dark theme that GTK 4 does not have.

## 0.31.3 · 2026-12-23

- The window is no longer transparent and squeezed if the desktop theme is not complete
  for GTK 4. TermForge then uses the look of GTK itself.

## 0.31.2 · 2026-12-23

- The build shows no compiler warning any more.
- Packages no longer contain the home folder and the name of the computer that built them.
- README: where TermForge comes from, and which systems were tested.

## 0.31.1 · 2026-12-23

- `build-deb.sh` builds a package for Ubuntu and Debian.

## 0.31.0 · 2026-12-23

First public release.

- New README, user guide, security policy and this changelog.
- The application ID is now `io.github.danielbgto.TermForge`. Connections, settings and
  saved passwords stay. Pin TermForge to the task bar again if it was pinned.
- TermForge does not start while a version before 0.31.0 is still running.
- About shows the copyright and a link to the project.

## Private test versions

### 0.30.9

- Search keeps the folder tree.
- SSH tunnels: local, remote and SOCKS proxy.
- Free OpenSSH options for each connection.
- Imports show their errors in a message.

### 0.30.8

- An embedded RDP desktop gets the whole keyboard, also Alt+Tab and the Super key. The
  right Ctrl key releases it.

### 0.30.7

- SFTP Refresh shows changes on the server within 2 seconds.
- Hide toolbar and connections on terminal open stay in effect while other options change.
- Every menu action can get a shortcut.
- Retry once after failure answers lost connections only, and works more than once.
- Timeout and keepalive of a connection also apply to SFTP.
- The editor marks RDP clients that are not installed.

### 0.30.6

- Import hosts from `~/.ssh/config`.

### 0.30.5

- Zoom with Ctrl and the mouse wheel.

### 0.30.4

- Safer SFTP deletion and log export.
- RDP through a jump host accepts logins such as `user@domain@gateway`.
- Fixes for the RDP clipboard, the menu bar, restore and command history.

### 0.30.3

- A clear Highlighting button. Changing it never ends a session.

### 0.30.2

- The menu bar can be hidden.

### 0.30.1

- SFTP deletes folders with content after a separate confirmation.
- Menu items without an effect are greyed out.

### 0.30.0

- The built-in highlighter uses the rules of ChromaTerm and your own rule file.

### 0.29.x

- Embedded RDP on FreeRDP 3, without an extra X server, with shared clipboard for text
  and pictures.
- Tabs move to their own window and back.
- Tab names show new output. The connections panel can hide by itself.
- Reconnect or close with one key after a session ends.
- Function keys and Ctrl or Alt with a letter go to the program in the terminal.
- Light and dark interface on Plasma.

### 0.27.x and 0.28.0

- SFTP works with servers that restrict permissions, links or renaming.
- Fast search with thousands of connections, and safe database updates with a backup.

### 0.26.x

- SSH clusters with broadcast input.
- Folders remember if they are open.

### 0.25.x

- Websites, VNC and SMB. MobaXterm import with jump hosts.
- Full RDP options. Fedora package. Questions before a running session is closed.

### 0.20 to 0.24

- Session logs and command history. Export and backup.
- SFTP follows the active pane and SSH sessions in local terminals.

### Before 0.20

- SSH tabs and splits, SFTP, RDP through jump hosts, Ásbrú import, monitoring, tray icon
  and passwords in the desktop wallet.
