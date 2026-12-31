import re
import sys
from collections import Counter


def names(path):
    found = set()
    for line in open(path, encoding="utf-8", errors="replace"):
        hit = re.match(r"^(?:test )?(\S+?)(?:: test$| \.\.\. |$)", line.strip())
        if hit and "::" in hit.group(1) and (line.startswith("test ") or line.rstrip().endswith(": test") or line.strip() == hit.group(1)):
            found.add(hit.group(1))
    return sorted(found)


def main():
    before, after = names(sys.argv[1]), names(sys.argv[2])
    if len(sys.argv) > 3:
        open(sys.argv[3], "w").write("\n".join(before) + "\n")
        open(sys.argv[4], "w").write("\n".join(after) + "\n")
    last = lambda paths: Counter(p.split("::")[-1] for p in paths)
    lost, added = last(before) - last(after), last(after) - last(before)
    print(f"before {len(before)}, after {len(after)}, lost {dict(lost)}, added {dict(added)}")
    sys.exit(bool(lost or added))


main()
