import pathlib
import subprocess
import sys
import tempfile

from generate import ROOT, generate


def write(folder, files):
    for name, text in files.items():
        path = folder / "rust/bin/dl-bot/src" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)


def main():
    before, after = sys.argv[1:3]
    with tempfile.TemporaryDirectory() as tmp:
        for side, rev in (("a", before), ("b", after)):
            write(pathlib.Path(tmp) / side, generate(rev))
        done = subprocess.run(["diff", "-ruN", "a", "b"], cwd=tmp, text=True, capture_output=True)
        if done.returncode > 1:
            raise SystemExit(done.stderr)
        sys.stdout.write(done.stdout)


if __name__ == "__main__":
    main()
