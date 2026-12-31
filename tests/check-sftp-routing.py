"""Static action wiring checks. The Rust unit test covers host selection."""
from pathlib import Path
root=Path(__file__).resolve().parents[1]/'src'
main,term,files=[(root/f'{name}.rs').read_text() for name in ('main','terminal','files')]
# The action works on the tabs of its own window, main or separate.
route=main.split('fn tab_action(',1)[1].split('"sftp"=>{',1)[1].split('"right"|"below"',1)[0]
assert 'book.nth_page(book.current_page())' in route and '"session.sftp"' in route and '"files.sftp"' in route
assert 'selected()' not in route and 'u.activate(' not in route
assert main.index('if u.tab_action(&w,&u.tabs,id) {return;}')<main.index('"sftp" => if !files::ask_selected(&w,&u.tabs) {u.editor("sftp-other");}')
# The selected connection counts only if the tab has no server, and only after a question.
ask=files.split('pub fn ask_selected(',1)[1].split('\n}\n',1)[0]
assert 'crate::detach::detached(tabs)' in ask and 'confirm_host(' in ask and 'open(' not in ask
assert term.index('sftp_target(p.state.get(),p.spec.remote.as_ref())')<term.index('crate::files::ask_selected(&win,&tabs)')
assert 'ssh(sftp_only)' in main
assert '("SFTP files","sftp-selected")' in main and '"sftp-selected" => u.activate(true)' in main
assert 'for id in ["sftp",' in term and 'sftp_target(p.state.get(),p.spec.remote.as_ref())' in term
assert 'self.current.borrow().upgrade()' in term and 'crate::files::confirm_host' in term
assert 'open(&tabs,&name,&remote)' in files
assert '"win.sftp-other"' in files and '"win.sftp-other"' in term
print('SFTP toolbar, active-pane, explicit tree and manual destination wiring checks passed.')
fg=(root/'foreground.rs').read_text()
assert 'p.local_pid.set(pid.0)' in term
assert 'p.detect_local()' in term and 'visible.as_ref()==Some(&remote)' in term
assert 'self.detected.take()' in term and 'self.local_pid.set(0)' in term
assert 'crate::foreground::caption' in term and 'SSH - {host}' in fg
assert 'client.foreground!=fg' in fg and 'client.tty!=shell.tty' in fg
assert 'detect(root)?!=(pid,before)' in fg and 'remote.set_jump(jump)' in fg
print('Local SSH tab and fresh SFTP destination wiring checks passed.')
