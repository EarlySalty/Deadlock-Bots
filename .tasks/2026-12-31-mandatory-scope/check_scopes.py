#!/usr/bin/env python3
import collections
import pathlib
import re
import sys

HERE = pathlib.Path(__file__).resolve().parent
ARGUMENTS = [argument for argument in sys.argv[1:] if argument != "--ids"]
ROOT = pathlib.Path(ARGUMENTS[0]).resolve() if ARGUMENTS else HERE.parent.parent / "rust"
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


CONSTANT = re.compile(r"\bconst\s+([A-Z][A-Z0-9_]*)\s*:\s*(?:\[[^\]]*\]|[^=;\[])+=")
STRING = re.compile(r'"((?:[^"\\]|\\.)*)"\Z')
PATH = re.compile(r"((?:\w+::)*)([A-Z][A-Z0-9_]*)\Z")
UFCS = re.compile(r"\b(?:InteractionRouter|Dispatcher)\s*>?\s*::\s*(on_\w+|" + SUBSCRIBE + r")\b")
KINDS = {"on_custom_id": "custom_id", "on_prefix": "prefix"}


class Unresolved(Exception):
    pass


def sources():
    for path in sorted(ROOT.rglob("*.rs")):
        rel = path.relative_to(ROOT).as_posix()
        if rel in DEFINITIONS or "target/" in rel or "/tests/" in rel or rel.endswith("tests.rs"):
            continue
        yield rel, without_tests(path.read_text())


TOKEN = re.compile(r'r(#*)"(?:.|\n)*?"\1|"(?:\\(?:.|\n)|[^"\\])*"|\'(?:\\.|[^\'\\])\'|//[^\n]*|[\[\](){};]')


def expression_end(text, start):
    depth = 0
    for match in TOKEN.finditer(text, start):
        token = match.group(0)
        if token in "([{":
            depth += 1
        elif token in ")]}":
            depth -= 1
        elif token == ";" and depth <= 0:
            return match.start()
    return len(text)


def constant_table():
    found = collections.defaultdict(list)
    for path in sorted(ROOT.rglob("*.rs")):
        rel = path.relative_to(ROOT).as_posix()
        if "target/" in rel or "/tests/" in rel or rel.endswith("tests.rs"):
            continue
        text = without_tests(path.read_text())
        for match in CONSTANT.finditer(text):
            expression = text[match.end() : expression_end(text, match.end())]
            found[match.group(1)].append((rel, " ".join(expression.split())))
    return found


def module_names(rel):
    parts = rel.removesuffix(".rs").split("/")
    return set(parts) | {parts[1].replace("-", "_")}


class Resolver:
    def __init__(self):
        self.constants = constant_table()

    def constant(self, qualifier, name, rel, text):
        candidates = self.constants.get(name, [])
        if not qualifier:
            local = [c for c in candidates if c[0] == rel]
            if local:
                candidates = local
            else:
                imports = re.findall(r"\buse\s+([^;]*\b" + name + r"\b[^;]*);", text)
                qualifier = "::".join(re.findall(r"\w+", imports[0])) if imports else ""
        modules = [m for m in qualifier.split("::") if m not in ("", "crate", "super", "self")]
        for module in reversed(modules):
            narrowed = [c for c in candidates if module in module_names(c[0])]
            if narrowed:
                candidates = narrowed
        if len({c[1] for c in candidates}) != 1:
            raise Unresolved(f"constant {name} has {len(candidates)} definitions")
        return candidates[0]

    def values(self, expression, rel, text, position, seen=()):
        expression = expression.strip()
        expression = re.sub(r"^(?:[&*]\s*)+", "", expression)
        expression = re.sub(r"(?:\.(?:iter|into_iter|copied|cloned|into|to_string|to_owned)\(\))+$", "", expression)
        literal = STRING.match(expression)
        if literal:
            return [literal.group(1)]
        if expression.startswith("[") and expression.endswith("]"):
            items, _ = scan(expression, 1)
            return [v for item in items for v in self.values(item, rel, text, position, seen)]
        formatted = re.match(r'format!\(\s*"([^"]*)"\s*\)\Z', expression)
        if formatted:
            results = [""]
            for index, piece in enumerate(re.split(r"\{(\w+)\}", formatted.group(1))):
                options = self.values(piece, rel, text, position, seen) if index % 2 else [piece]
                if index % 2 == 0 and ("{" in piece or "}" in piece):
                    raise Unresolved(f"format {expression}")
                results = [head + tail for head in results for tail in options]
            return results
        path = PATH.match(expression)
        if path:
            name = path.group(2)
            where, value = self.constant(path.group(1).rstrip(":"), name, rel, text)
            if (where, name) in seen:
                raise Unresolved(f"constant cycle at {name}")
            source = text if where == rel else without_tests((ROOT / where).read_text())
            return self.values(value, where, source, position, seen + ((where, name),))
        if re.match(r"[a-z_]\w*\Z", expression):
            return self.loop_values(expression, rel, text, position)
        raise Unresolved(f"expression {expression}")

    def loop_values(self, variable, rel, text, position):
        for header in reversed(list(re.finditer(r"\bfor\s+", text[:position]))):
            pattern_end = re.compile(r"\s+in\s+").search(text, header.end())
            if not pattern_end:
                continue
            pattern = text[header.end() : pattern_end.start()]
            names = re.findall(r"\w+", pattern)
            if variable not in names:
                continue
            depth, i = 0, pattern_end.end()
            while i < len(text) and not (text[i] == "{" and depth == 0):
                depth += text[i] in "(["
                depth -= text[i] in ")]"
                i += 1
            iterable = text[pattern_end.end() : i].strip()
            _, body_end = scan(text, i + 1)
            if not i < position < body_end:
                continue
            if re.search(r"\blet\s+(?:mut\s+)?" + variable + r"\b", text[i:position]):
                raise Unresolved(f"{variable} is rebound inside its loop")
            if not pattern.startswith("("):
                return self.values(iterable, rel, text, header.start())
            column = names.index(variable)
            array = re.sub(r"^&\s*", "", iterable)
            if not (array.startswith("[") and array.endswith("]")):
                raise Unresolved(f"tuple loop over {iterable}")
            rows, _ = scan(array, 1)
            results = []
            for row in rows:
                cells, _ = scan(row.strip(), 1)
                results += self.values(cells[column], rel, text, header.start())
            return results
        raise Unresolved(f"{variable} is not bound by an enclosing for loop")


def calls():
    resolver = Resolver()
    for rel, text in sources():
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
            ids, problem = [], None
            if not call.startswith("subscribe_"):
                try:
                    ids = resolver.values(identifier, rel, text, match.start())
                except Unresolved as error:
                    problem = str(error)
            yield {
                "kind": KINDS.get(call, "command"),
                "ids": ids,
                "problem": problem,
                "key": (rel, names[-1] if names else "-", call, identifier),
                "scope": scope_name(scope),
                "direct": direct,
                "line": line,
            }


def section(title):
    body = TABLE.read_text().split(f"\n## {title}\n", 1)
    return body[1].split("\n## ", 1)[0] if len(body) == 2 else ""


def cells_of(text):
    for line in text.splitlines():
        if line.startswith("| `"):
            yield [cell.strip().replace("\\|", "|") for cell in re.split(r"(?<!\\)\|", line)[1:-1]]


def table():
    for cells in cells_of(TABLE.read_text().split("\n## ", 1)[0]):
        rel, function, call, identifier, scope, direct = (cell.strip("`") for cell in cells[:6])
        yield (rel, function, call, identifier), scope, direct == "yes"


def overlaps(routes):
    matched = [(kind, identifier, scope) for kind, identifier, scope in routes if kind != "command"]
    for prefix_kind, prefix, prefix_scope in matched:
        if prefix_kind != "prefix":
            continue
        for _, identifier, scope in matched:
            if scope != prefix_scope and identifier.startswith(prefix):
                yield prefix, prefix_scope, identifier, scope


def check_ids(routes):
    listed = collections.Counter(
        tuple(cell.strip("`") for cell in cells[:3]) for cells in cells_of(section("Resolved ids"))
    )
    allowed = {
        tuple(cell.strip("`") for cell in cells[:4]) for cells in cells_of(section("Allowed overlaps"))
    }
    for route in sorted((routes - listed).elements()):
        yield f"resolved id missing in table: {' '.join(route)}"
    for route in sorted((listed - routes).elements()):
        yield f"resolved id in table but not registered: {' '.join(route)}"
    scopes = collections.defaultdict(set)
    for kind, identifier, scope in routes:
        scopes[(kind, identifier)].add(scope)
    for (kind, identifier), found in sorted(scopes.items()):
        if len(found) > 1:
            yield f"one {kind} under several scopes: {identifier} {sorted(found)}"
    seen = set(overlaps(routes))
    for overlap in sorted(seen - allowed):
        yield "undeclared overlap: prefix {} [{}] also matches {} [{}]".format(*overlap)
    for overlap in sorted(allowed - seen):
        yield "declared overlap does not exist: prefix {} [{}] and {} [{}]".format(*overlap)


def dump(routes):
    for kind, identifier, scope in sorted(routes.elements()):
        print(f"| `{kind}` | `{identifier}` | `{scope}` |")


def main():
    expected = collections.defaultdict(list)
    for key, scope, direct in table():
        expected[key].append((scope, direct))
    failures = []
    found = collections.Counter()
    total = 0
    routes = collections.Counter()
    for rel, text in sources():
        for match in UFCS.finditer(text):
            line = text.count("\n", 0, match.start()) + 1
            failures.append(f"call the method on a value, not by path: {rel}:{line} {match.group(1)}")
    for call in calls():
        total += 1
        key, scope, direct = call["key"], call["scope"], call["direct"]
        where = f"{key[0]}:{call['line']} {key[1]} {key[2]} {key[3]}"
        if scope is None:
            failures.append(f"no scope: {where}")
            continue
        if call["problem"]:
            failures.append(f"id not resolvable: {where} ({call['problem']})")
        routes.update((call["kind"], identifier, scope) for identifier in call["ids"])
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
    if "--ids" in sys.argv:
        dump(routes)
        return 0
    failures.extend(check_ids(routes))
    for failure in failures:
        print(failure)
    for scope, count in sorted(found.items()):
        print(f"{scope}: {count}")
    print(f"resolved ids: {sum(routes.values())}, overlaps between scopes: {len(set(overlaps(routes)))}")
    print(f"calls: {total}, matched: {sum(found.values())}, failures: {len(failures)}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
