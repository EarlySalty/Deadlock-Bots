import pathlib
import re

root = pathlib.Path(__file__).resolve().parents[2]
files = sorted((root / "rust/crates/dl-central-db/migrations").glob("*.sql"))
new = [f for f in files if f.name.startswith("20261231090")]
old = "\n".join(f.read_text() for f in files if f.name < new[0].name)
pattern = r"CREATE (?:UNIQUE INDEX|TRIGGER|FUNCTION) (?:core\.)?(\w+)"
names = {name for f in new for name in re.findall(pattern, f.read_text())}
hits = sorted(name for name in names if re.search(rf"\b{name}\b", old))
print(f"{len(names)} names, {len(hits)} hits", *hits)
