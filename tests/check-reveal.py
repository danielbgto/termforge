"""Static checks only. Never interact with a desktop or a wallet."""
from pathlib import Path
from xml.etree import ElementTree
root = Path(__file__).resolve().parents[1]
policy = root / 'packaging/io.github.danielbgto.termforge.policy'
action, = ElementTree.parse(policy).findall('action')
assert {e.tag:e.text for e in action.find('defaults')} == dict(
    allow_active='auth_self', allow_any='no', allow_inactive='no')
for name in ('stage.sh','termforge.spec'):
    assert '/polkit-1/actions/' + policy.name in (policy.parent/name).read_text()
src = (root/'src/passwords/reveal.rs').read_text()
assert action.attrib['id'] in src
assert 'set_selectable(false)' in src and 'Duration::from_secs(15)' in src
assert 'connect_unmap' in src and 'is-active' in src
assert not any(v in src.lower() for v in ['println!', 'dbg!', 'set_markup(', 'set_selectable(true)'])
assert src.index('files::worker(authorize') < src.index('move || read_one(key)') < src.index('value.set_text(std::str')
assert src.count('::clipboard(')==1
assert 'copy.connect_clicked' in src and '::clipboard(button).set_text(visible.as_str())' in src
assert src.index('copy.set_sensitive(true)') > src.index('value.set_text(std::str')
assert 'if visible.is_empty()' in src and 'copy.set_sensitive(false)' in src
print('Reveal policy, packaging and static UI checks passed.')
