# Security

## Report a problem

Please do not open a public issue for a security problem.

Use GitHub's private form instead:
**[Report a vulnerability](https://github.com/danielbgto/termforge/security/advisories/new)**
(on the project page: Security → Report a vulnerability). Only the maintainers
can read it, and you can discuss the problem there.

Helpful details are the TermForge version, your Linux distribution and desktop, the
steps, and what an attacker could do. Never send real passwords, private keys, host
names or a copy of your connection database. Use invented names.

## Supported versions

Only the latest release gets security fixes.

## How TermForge handles secrets

- Passwords are stored in the desktop wallet (Secret Service, such as KWallet or
  GNOME Keyring), never in the TermForge database, in command lines or in
  environment variables.
- Connections, notes, login commands and settings are stored **unencrypted** in
  `~/.local/share/termforge/connections.sqlite3`. Backups and exports are unencrypted too.
- Session logs and command history are **on by default** and unencrypted. They can
  contain anything that a terminal shows. Turn them off, or set redactions, under
  Preferences → Session Logging.
- SSH connections use the installed OpenSSH and its host key rules. TermForge never
  removes a host key.
