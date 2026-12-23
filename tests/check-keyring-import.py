import io,runpy,sqlite3,tempfile
from pathlib import Path
root=Path(__file__).resolve().parents[1]
api=runpy.run_path(str(root/"import-ssh-passwords.py"))
schema=(root/"src/store.rs").read_text().split('execute_batch("')[1].split('")')[0]
db=sqlite3.connect(":memory:")
db.executescript(schema)
db.executemany("insert into items(name,target) values('demo',?)",[(f"me@{h}",) for h in ["one","two","dup","dup","jump","saved"]])
db.execute("insert into routes values(5,NULL,'gw')")
db.execute("insert into login_options values(6,'existing',0)")
db.commit()
csv="URL,User Name,Password\n"+"".join(f"ssh://{h},me,fake-example\n" for h in ["one","two","two","dup","jump","saved"])
found=api["matches"](db,io.StringIO(csv))
assert list(found)==[1]
try: api["save"](db,1,*found[1],tool="/usr/bin/false")
except RuntimeError: pass
else: raise AssertionError()
assert db.execute("select count(*) from login_options").fetchone()==(1,)
with tempfile.TemporaryDirectory() as folder:
    fake=Path(folder)/"fake"
    fake.write_text("#!/usr/bin/python3\nimport sys\nassert 'fake-example' not in str(sys.argv)\nassert sys.stdin.read()=='fake-example'\n")
    fake.chmod(0o700)
    api["save"](db,1,*found[1],tool=str(fake))
assert "fake-example" not in str(list(db.iterdump()))
assert not api["matches"](db,io.StringIO(csv))
print("SSH keyring import matching and rollback passed with a test double.")
