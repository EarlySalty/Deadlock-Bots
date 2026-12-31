import pathlib
import re
import sys

from assign import target_of
from generate import FILES, HERE, OLD, Source, read_old


def path(target, tests):
    if target == "main.rs":
        return "main.rs"
    if tests and target in ("mod", "brain/mod"):
        return "wiring/" + target.replace("mod", "tests") + ".rs"
    return f"wiring/{target}.rs" + (" (mod tests)" if tests else "")


def block_homes():
    homes = {}
    for file in FILES + ["main.rs"]:
        name = "main.rs" if file == "main.rs" else f"{file}.rs"
        text = (HERE / "templates" / name).read_text()
        where = "main()"
        for line in text.splitlines():
            fn = re.match(r"pub\(crate\) (?:async )?fn (\w+)", line)
            if fn:
                where = fn.group(1) + "()"
            hit = re.match(r"//@(?:block|tail) (\w+)", line)
            if hit:
                homes[hit.group(1)] = (path(file, False), where)
    return homes


def main():
    src = Source(read_old(sys.argv[1]))
    print("### Blocks of main()\n")
    print("| No | Block | First line | Target | Function |\n|---|---|---|---|---|")
    homes = block_homes()
    for no, row in enumerate((HERE / "blocks.tsv").read_text().splitlines(), 1):
        name, anchor = row.split("\t")
        file, where = homes[name]
        print(f"| {no} | {name} | `{anchor.replace('|', chr(92) + '|')}` | {file} | {where} |")
    for name in OLD:
        for tests, group in ((False, src.prod[name]), (True, src.tests[name])):
            print(f"\n### {name}, {'test module' if tests else 'production items'}\n")
            print("| Item | Target |\n|---|---|")
            for it in group:
                key = " ".join(it.key.split()).replace("|", "\\|")
                print(f"| `{key}` | {path(target_of(it, name, tests), tests)} |")


if __name__ == "__main__":
    main()
