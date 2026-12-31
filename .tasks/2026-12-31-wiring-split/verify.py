import collections
import difflib
import pathlib
import re
import subprocess
import sys

from generate import use_names
from rustitems import code, items, lex, split_tests

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[1]
SRC = ROOT / "rust/bin/dl-bot/src"
AREAS = {"brain", "voice", "steam", "activity", "community", "moderation", "modules"}
PATHS = {"crate", "super", "modglue", "wiring"} | AREAS
CLOSERS = {"(": ")", "[": "]", "{": "}"}
FAILED = []


def check(ok, text):
    print(("OK    " if ok else "FAIL  ") + text)
    if not ok:
        FAILED.append(text)


def old_source(rev, name):
    path = f"{rev}:rust/bin/dl-bot/src/{name}"
    return subprocess.check_output(["git", "-C", str(ROOT), "show", path], text=True)


def norm(text, names):
    toks = [t.text for t in code(lex(text))]
    out, i = [], 0
    while i < len(toks):
        t = toks[i]
        if t == "pub":
            i += 1
            if toks[i] == "(" and toks[i + 1] in ("crate", "super", "in"):
                i = toks.index(")", i) + 1
            continue
        if t in PATHS and toks[i + 1 : i + 2] == ["::"] and (not out or out[-1] != "::"):
            j = i
            while toks[j] in PATHS and toks[j + 1] == "::":
                j += 2
            if toks[j] in names:
                i = j
                continue
        if t == "," and toks[i + 1 : i + 2] and toks[i + 1] in ")]}":
            i += 1
            continue
        out.append(t)
        i += 1
    return out


def depth_step(t):
    return (t in ("(", "[", "{")) - (t in (")", "]", "}"))


def close(toks, i):
    depth = 0
    for k in range(i, len(toks)):
        depth += depth_step(toks[k])
        if depth == 0:
            return k
    raise ValueError("unbalanced")


def split_list(toks, angle=False):
    out, cur, depth = [], [], 0
    for t in toks:
        depth += depth_step(t)
        if angle:
            depth += (t == "<") - (t == ">")
        if t == "," and depth == 0:
            out.append(cur)
            cur = []
        else:
            cur.append(t)
    return out + [cur] if cur else out


def is_ident(t):
    return re.fullmatch(r"[A-Za-z_]\w*", t) is not None


def statement_starts(body):
    starts, depth = [0], 0
    for k, t in enumerate(body[:-1]):
        depth += depth_step(t)
        if depth:
            continue
        nxt = body[k + 1]
        block = t == "}" and (is_ident(nxt) or nxt == "#") and nxt != "else"
        if t == ";" or block:
            starts.append(k + 1)
    return starts


class Flow:
    def __init__(self, fns, structs, names):
        self.fns, self.structs, self.names = fns, structs, names
        self.used, self.args, self.binds = [], 0, 0

    def parse(self, name):
        toks = norm(self.fns[name], self.names)
        at = toks.index("(", toks.index("fn"))
        end = close(toks, at)
        params = [[t for t in arg if t != "mut"][0] for arg in split_list(toks[at + 1 : end], angle=True)]
        body = end
        while toks[body] != "{" or close(toks, body) != len(toks) - 1:
            body += 1
        return params, toks[body + 1 : -1]

    def strip_binds(self, body, params):
        while body[:1] == ["let"]:
            if body[1] in self.structs and body[2] == "{":
                end = close(body, 2)
                fields = [t for t in body[3:end] if t not in (",", "..", "mut")]
                known = set(fields) <= set(self.structs[body[1]])
                if not known or body[end + 1] != "=" or body[end + 2] not in params or body[end + 3] != ";":
                    return body
                body = body[end + 4 :]
            elif body[2] == "=" and body[3] in params and body[4:7] == [".", body[1], ";"]:
                body = body[7:]
            else:
                return body
            self.binds += 1
        return body

    def flat(self, toks):
        toks = list(toks)
        if toks[:2] == ["Ok", "("] and close(toks, 1) == len(toks) - 1:
            toks = toks[2:-1]
        parts = split_list(toks[1:-1]) if toks[:1] == ["("] else [toks]
        out = []
        for part in parts:
            part = [t for t in part if t != "mut"]
            if len(part) == 1 and is_ident(part[0]):
                out.append((part[0],))
            elif len(part) > 1 and part[0] in self.structs and part[1] == "{":
                fields = [t for t in part[2:-1] if t != ","]
                if fields != self.structs[part[0]]:
                    return None
                out.append(tuple(fields))
            else:
                return None
        return out

    def expand(self, toks):
        out, i = [], 0
        while i < len(toks):
            hit = self.call(toks, i)
            if hit is None:
                out.append(toks[i])
                i += 1
                continue
            name, args, i = hit
            pattern = []
            if out[-1:] == ["="]:
                k = len(out) - 1 - out[::-1].index("let")
                pattern = out[k + 1 : -1]
                out = out[:k]
            params, body = self.parse(name)
            self.compare_args(name, params, args)
            body = self.strip_binds(body, params)
            at = statement_starts(body)[-1]
            tail = body[at:]
            if tail == ["Ok", "(", "(", ")", ")"]:
                body = body[:at]
            elif pattern and tail and tail[-1] != ";":
                flat = self.flat(tail)
                if flat is None:
                    body = body[:at] + ["let", *pattern, "=", *tail, ";"]
                else:
                    self.compare_returns(name, flat, self.flat(pattern))
                    body = body[:at]
            self.used.append(name)
            out += body
            if toks[i : i + 1] == [";"]:
                i += 1
        return out

    def compare_returns(self, name, got, want):
        if want is None or len(got) != len(want):
            check(False, f"{name}: returns {got} into {want}")
            return
        for a, b in zip(got, want):
            if len(a) == 1 and a != b:
                check(False, f"{name}: returns {a} into {b}")

    def compare_args(self, name, params, args):
        if len(params) != len(args):
            raise SystemExit(f"{name}: {params} {args}")
        for param, arg in zip(params, args):
            clean = [t for t in arg if t not in ("&", "mut")]
            fine = clean == [param] or (len(clean) == 3 and clean[1:] == [".", param])
            if not fine:
                check(False, f"{name}: parameter {param} gets {' '.join(arg)}")
            self.args += 1

    def call(self, toks, i):
        if toks[i] not in self.fns or toks[i + 1] != "(" or toks[i - 1] in (".", "::", "fn"):
            return None
        end = close(toks, i + 1)
        k = end + 1
        while toks[k] == "?" or toks[k : k + 2] == [".", "await"]:
            k += 1 if toks[k] == "?" else 2
        return toks[i], split_list(toks[i + 2 : end]), k


def drop_glue(toks, structs):
    out, i = [], 0
    while i < len(toks):
        if toks[i] == "let":
            j = i + 1
            if toks[j] in structs and toks[j + 1] == "{":
                end = close(toks, j + 1)
                fields = [t for t in toks[j + 2 : end] if t != ","]
                if fields == structs[toks[j]] and toks[end + 1] == "=" and toks[end + 3] == ";":
                    i = end + 4
                    continue
            if toks[j + 1] == "=" and toks[j + 2] in structs and toks[j + 3] == "{":
                end = close(toks, j + 3)
                fields = [t for t in toks[j + 4 : end] if t != ","]
                if fields == structs[toks[j + 2]] and toks[end + 1] == ";":
                    i = end + 2
                    continue
        out.append(toks[i])
        i += 1
    return out


EFFECT = re.compile(
    r"register|subscribe|spawn|on_|bind|serve|install|initialize|init_|link|connect|start|set_|merge|abort"
    r"|shutdown|ensure|prepare|publish|refresh|backfill|sync|sweep|cleanup|recover|reset|build|acquire|load"
)
LOOKUP = re.compile(r"env\w*|operating_value|secret_value|value|\w*from_lookup|\w*from_env|snapshot|\w*token_chain")


def effects(toks):
    rows = []
    for i, t in enumerate(toks):
        nxt = toks[i + 1] if i + 1 < len(toks) else ""
        kind = None
        if t == "await":
            kind = "await"
        elif t == "?":
            kind = "early return ?"
        elif t in ("return", "bail"):
            kind = "early return"
        elif t == "select":
            kind = "select"
        elif t in ("env", "operating_value", "broker_token_chain") and nxt in (")", ","):
            kind = "lookup passed on"
        elif nxt == "(" and LOOKUP.fullmatch(t):
            kind = "lookup"
        elif nxt == "(" and EFFECT.search(t):
            kind = "call"
        if kind:
            text = " ".join(toks[max(0, i - 6) : i + 4])
            rows.append(f"{kind}: {text}")
    return rows


STRUCT_VALUES = ("shared", "scrim_recording", "serversync_services", "tempvoice_services")


def without_refs(toks):
    out, i = [], 0
    while i < len(toks):
        if toks[i] == "&" or toks[i] == "mut":
            i += 1
        elif toks[i] in STRUCT_VALUES and toks[i + 1] == ".":
            i += 2
        else:
            out.append("clone" if toks[i] == "to_owned" else toks[i])
            i += 1
    return out


def without_arm_braces(toks):
    out = list(toks)
    i = 0
    while i < len(out) - 1:
        if out[i] == "=>" and out[i + 1] == "{":
            end = close(out, i + 1)
            inner = out[i + 2 : end]
            if inner[:1] == ["match"] and len(statement_starts(inner)) == 1 and inner[-1] == "}":
                out[i + 1 : end + 1] = inner
        i += 1
    return out


def bound_twice(toks):
    names = collections.Counter()
    for i, t in enumerate(toks):
        if t == "let" and "=" in toks[i:]:
            names.update(p for p in toks[i + 1 : toks.index("=", i)] if is_ident(p) and p != "mut")
    return {n for n, c in names.items() if c > 1}


def comments(text):
    return [t.text.strip() for t in lex(text) if t.kind == "comment"]


def table(files, whole_tests):
    prod, tests, imports = [], [], {}
    for name, text in files.items():
        if name in whole_tests:
            p, t = [], items(text)
        elif re.search(r"^mod tests \{", text, re.M):
            p, t = split_tests(text)[:2]
        else:
            p, t = items(text), []
        for tag, group in (("", p), ("#tests", t)):
            imports[name + tag] = {}
            for it in group:
                if it.kind == "use":
                    imports[name + tag].update(use_names(it.text))
        prod += [(name, i) for i in p if i.kind not in ("use", "mod")]
        tests += [(name, i) for i in t if i.kind not in ("use", "mod")]
    return prod, tests, imports


def show_change(key, before, after):
    print("      " + key)
    for op, i1, i2, j1, j2 in difflib.SequenceMatcher(None, before, after, autojunk=False).get_opcodes():
        if op != "equal":
            print(f"        {op}: {' '.join(before[i1:i2])!r} to {' '.join(after[j1:j2])!r}")


def formatted(text, names):
    out = subprocess.check_output(["rustfmt", "--edition", "2021", "--emit", "stdout"], input=text, text=True)
    return norm(out, names)


def only_layout(key, texts, names):
    pair = [formatted(texts[side, key], names) for side in ("old", "new")]
    if pair[0] != pair[1]:
        return False
    print(f"      layout only, equal after rustfmt at the same indent: {key}")
    return True


def compare_items(label, before, after, names, edited):
    a = collections.Counter((i.key, tuple(norm(i.text, names))) for _, i in before if i.key != "fn main")
    b = collections.Counter((i.key, tuple(norm(i.text, names))) for _, i in after if i.key != "fn main")
    lost, added = a - b, b - a
    lost_keys, added_keys = {k for k, _ in lost}, {k for k, _ in added}
    print(f"{label} items before {sum(a.values())}, after {sum(b.values())}, identical {sum((a & b).values())}")
    check(lost_keys <= added_keys, f"{label}: nothing lost {sorted(lost_keys - added_keys)}")
    texts = {("old", i.key): i.text for _, i in before} | {("new", i.key): i.text for _, i in after}
    changed = [k for k in sorted(lost_keys & added_keys) if not only_layout(k, texts, names)]
    check(set(changed) <= edited, f"{label}: changed only what adjust.py lists: {changed}")
    for key in changed:
        show_change(key, next(t for k, t in lost if k == key), next(t for k, t in added if k == key))
    return added_keys - lost_keys


def explain(op, x, y, want, got, i1, i2, j2):
    if op == "delete" and x in (["&"], ["&", "mut"]) and is_ident(want[i2]):
        return f"{' '.join(x)} dropped before a name that is a reference now"
    if op == "delete" and x == ["mut"]:
        return f"mut dropped: {want[i2]}"
    if x == ["clone"] and y == ["to_owned"]:
        return f"{want[i1 - 2]}.clone() is {want[i1 - 2]}.to_owned(), String became &str"
    if op == "insert" and len(y) == 2 and y[0] in STRUCT_VALUES and y[1] == ".":
        return f"{y[0]}.{got[j2]} instead of {got[j2]}"
    return None


def compare_main(want, got):
    want, got = without_arm_braces(want), without_arm_braces(got)
    print(f"main() tokens before {len(want)}, after inlining {len(got)}")
    kinds = collections.Counter()
    for op, i1, i2, j1, j2 in difflib.SequenceMatcher(None, want, got, autojunk=False).get_opcodes():
        if op == "equal":
            continue
        kind = explain(op, want[i1:i2], got[j1:j2], want, got, i1, i2, j2)
        if kind:
            kinds[kind] += 1
        else:
            around = " ".join(want[max(0, i1 - 6) : i1]), " ".join(want[i2 : i2 + 6])
            check(False, f"{around[0]} [{' '.join(want[i1:i2])}] to [{' '.join(got[j1:j2])}] {around[1]}")
    check(without_refs(want) == without_refs(got), "main() is token for token the old one apart from these (braces around a lone match arm are layout):")
    for kind, count in sorted(kinds.items()):
        print(f"      {count} x {kind}")
    before, after = effects(without_refs(want)), effects(without_refs(got))
    for name, rows in (("before", before), ("after", after)):
        text = "\n".join(f"{n:4} {row}" for n, row in enumerate(rows, 1)) + "\n"
        (HERE / f"side-effects-{name}.txt").write_text(text)
    check(before == after, f"side effects of main() in order: {len(before)} before, {len(after)} after")
    print(f"      {dict(collections.Counter(row.split(':')[0] for row in before))}")


def compare_imports(old_imports, new_imports, names):
    meanings = collections.defaultdict(set)
    for uses in old_imports.values():
        for key, value in uses.items():
            if not value.startswith(("super::", "crate::", "modglue::")):
                meanings[key].add(value)
    for file, uses in new_imports.items():
        for key, value in uses.items():
            own = value.split(" as ")[0].split("::")[-1] in names
            if not own and value not in meanings[key] and value.split("::")[0] not in ("crate", "wiring"):
                print(f"import that the old headers did not have: {file}: {value}")
    unclear = {k: v for k, v in meanings.items() if len(v) > 1}
    print(f"names with two meanings in the old headers: {unclear}")
    for file, uses in new_imports.items():
        for key in unclear.keys() & uses.keys():
            print(f"      {file}: {uses[key]}")


def main():
    rev = sys.argv[1]
    old = {n: old_source(rev, n) for n in ("main.rs", "modglue.rs")}
    new = {"main.rs": (SRC / "main.rs").read_text()}
    for path in sorted((SRC / "wiring").rglob("*.rs")):
        new[str(path.relative_to(SRC))] = path.read_text()
    old_prod, old_tests, old_imports = table(old, ())
    new_prod, new_tests, new_imports = table(new, ("wiring/tests.rs", "wiring/brain/tests.rs"))
    names = {i.name for _, i in old_prod + old_tests + new_prod + new_tests if i.kind != "impl"}

    adjust = {}
    exec((HERE / "adjust.py").read_text(), adjust)
    edited = set(adjust["ITEM_EDITS"])
    helpers = {f"fn {n}" for n in re.findall(r"fn (\w+)", adjust["SOURCES_HELPER"])}

    extra = compare_items("production", old_prod, new_prod, names, edited)
    fns, structs = {}, {}
    cut = [it.key for _, it in new_prod if it.key in extra]
    check(len(cut) == len(set(cut)), "production: names of the added items are unique")
    for _, it in new_prod:
        if it.key in extra and it.kind == "fn":
            fns[it.name] = it.text
        if it.key in extra and it.kind == "struct":
            body = norm(it.text, names)
            body = body[body.index("{") + 1 : -1]
            structs[it.name] = [field[0] for field in split_list(body, angle=True)]
    check(len(extra) == len(fns) + len(structs), f"production: added {len(fns)} functions and {len(structs)} structs")
    extra = compare_items("test", old_tests, new_tests, names, edited)
    check(extra == helpers, f"test: added only {sorted(extra)}")

    before = collections.Counter(c for t in old.values() for c in comments(t))
    after = collections.Counter(c for t in new.values() for c in comments(t))
    lost, added = list((before - after).elements()), list((after - before).elements())
    check(before == after, f"comment lines are the same ({sum(before.values())}) {lost[:5]} {added[:5]}")
    doubles = collections.Counter(i.name for _, i in old_prod if i.kind != "impl" and i.name != "_")
    check(max(doubles.values()) == 1, f"no name defined twice {[n for n, c in doubles.items() if c > 1]}")
    compare_imports(old_imports, new_imports, names)

    want = norm(next(i for _, i in old_prod if i.key == "fn main").text, names)
    got = norm(next(i for _, i in new_prod if i.key == "fn main").text, names)
    if fns:
        flow = Flow(fns, structs, names)
        got = drop_glue(flow.expand(got), structs)
        check(sorted(flow.used) == sorted(fns), f"each cut function is called exactly once ({len(flow.used)})")
        print(f"      {flow.args} arguments have the name of their parameter, {flow.binds} struct bindings taken out")
        fields = {f for v in structs.values() for f in v}
        print(f"      struct fields whose name main() binds more than once: {sorted(bound_twice(want) & fields)}")
    compare_main(want, got)
    print("RESULT " + ("FAILED" if FAILED else "EQUAL"))
    raise SystemExit(bool(FAILED))


if __name__ == "__main__":
    main()
