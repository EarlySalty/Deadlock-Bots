#!/usr/bin/env python3
import collections
import pathlib
import re
import sys

HERE = pathlib.Path(__file__).resolve().parent
ROOT = pathlib.Path(sys.argv[1]).resolve() if len(sys.argv) > 1 else HERE.parent.parent / "rust"
TABLE = HERE / "SCOPES.md"
DEFINITIONS = {"crates/dl-discord/src/interactions.rs", "crates/dl-discord/src/dispatcher.rs"}
SUBSCRIBE = (
    "subscribe_(?:voice|messages|message_edits|message_revisions|message_deletes|members"
    "|roles|channels|interactions|gateway|presence)"
)
CALL = re.compile(r"\.\s*(" + SUBSCRIBE + r"|on_custom_id|on_prefix|on_command_with_defer|on_command)\s*\(")
FUNCTION = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+(\w+)", re.M)
TEST_BLOCK = re.compile(
    r"#\[cfg\((?:test|all\(test[^\]]*)\)\]\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*\{"
)


def scan(text, start, closer_depth=1):
    depth = closer_depth
    args, buf, i = [], "", start
    while i < len(text):
        c = text[i]
        if c == '"':
            end = i + 1
            while end < len(text) and text[end] != '"':
                end += 2 if text[end] == "\\" else 1
            buf += text[i : end + 1]
            i = end + 1
            continue
        if c in "([{":
            depth += 1
        elif c in ")]}":
            depth -= 1
            if depth == 0:
                break
        elif c == "," and depth == 1:
            args.append(buf)
            buf = ""
            i += 1
            continue
        buf += c
        i += 1
    if buf.strip():
        args.append(buf)
    return [" ".join(a.split()) for a in args], i + 1


def without_tests(text):
    while True:
        found = TEST_BLOCK.search(text)
        if not found:
            return text
        _, end = scan(text, found.end())
        blank = "\n" * text.count("\n", found.start(), end)
        text = text[: found.start()] + blank + text[end:]


def scope_name(expression):
    match = re.fullmatch(r"(?:[\w]+::)*Scope::(HomeOnly|AlwaysOn|BotOwner)", expression)
    if match:
        return match.group(1)
    match = re.fullmatch(r"(?:\w+::)*Scope::Feature\(\s*(?:\w+::)*FeatureKey::(\w+)\s*\)", expression)
    if match:
        return f"Feature({match.group(1)})"
    return None


def calls():
    for path in sorted(ROOT.rglob("*.rs")):
        rel = path.relative_to(ROOT).as_posix()
        if rel in DEFINITIONS or "target/" in rel or "/tests/" in rel or rel.endswith("tests.rs"):
            continue
        text = without_tests(path.read_text())
        for match in CALL.finditer(text):
            names = FUNCTION.findall(text[: match.start()])
            args, end = scan(text, match.end())
            call = match.group(1)
            line = text.count("\n", 0, match.start()) + 1
            if call.startswith("subscribe_"):
                identifier = call.removeprefix("subscribe_")
                scope = args[0] if args else ""
                direct = bool(re.match(r"\s*\.\s*with_direct_messages\(\)", text[end:]))
            else:
                identifier = args[0] if args else ""
                scope = args[1] if len(args) > 1 else ""
                direct = False
            yield {
                "key": (rel, names[-1] if names else "-", call, identifier),
                "scope": scope_name(scope),
                "direct": direct,
                "line": line,
            }


def table():
    for line in TABLE.read_text().splitlines():
        if not line.startswith("| `"):
            continue
        cells = [cell.strip().replace("\\|", "|") for cell in re.split(r"(?<!\\)\|", line)[1:-1]]
        rel, function, call, identifier, scope, direct = (cell.strip("`") for cell in cells[:6])
        yield (rel, function, call, identifier), scope, direct == "yes"


def main():
    expected = collections.defaultdict(list)
    for key, scope, direct in table():
        expected[key].append((scope, direct))
    failures = []
    found = collections.Counter()
    total = 0
    for call in calls():
        total += 1
        key, scope, direct = call["key"], call["scope"], call["direct"]
        where = f"{key[0]}:{call['line']} {key[1]} {key[2]} {key[3]}"
        if scope is None:
            failures.append(f"no scope: {where}")
            continue
        rows = expected.get(key)
        if not rows:
            failures.append(f"missing in table: {where} [{scope}]")
            continue
        if (scope, direct) not in rows:
            failures.append(f"differs from table: {where} code={scope},dm={direct} table={rows}")
            continue
        rows.remove((scope, direct))
        found[scope] += 1
    for key, rows in expected.items():
        for scope, direct in rows:
            failures.append(f"in table but not in code: {' '.join(key)} [{scope}]")
    for failure in failures:
        print(failure)
    for scope, count in sorted(found.items()):
        print(f"{scope}: {count}")
    print(f"calls: {total}, matched: {sum(found.values())}, failures: {len(failures)}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
