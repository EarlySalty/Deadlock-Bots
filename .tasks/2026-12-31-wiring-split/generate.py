import pathlib
import re
import subprocess
import sys

from assign import impl_type, target_of
from rustitems import body_range, code, lex, next_code, skip_group, split_tests

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[1]
SRC = ROOT / "rust/bin/dl-bot/src"
OLD = ("main.rs", "modglue.rs")
AREAS = ("activity", "brain", "community", "moderation", "modules", "steam", "voice")
PARTS = ("conversation", "direct", "handler", "reply")
FILES = ["mod"] + [a for a in AREAS if a != "brain"] + ["brain/mod"] + [f"brain/{p}" for p in PARTS]
SPLIT_TESTS = ("mod", "brain/mod")
COPY = {"bool", "u64", "Option<u64>", "std::time::Duration", "asker_scope::AskerScopeLimits"}
VALUE_FNS = {"env", "parse_brain_channel_allowlist", "broker_token_chain", "operating_value"}

EXTRA_NAMES = {
    "DiscordAdapter": "dl_discord::DiscordAdapter",
    "BotConfig": "dl_core::bot_config::BotConfig",
    "DevAccess": "crate::dev_access::DevAccess",
    "TwitchInvites": "crate::twitch_invites::TwitchInvites",
}

BLOCK_EDITS = {
    "broker": [("let mut broker_app", "let broker_app")],
    "gateway_clients": [
        ("let mut client", "let client"),
        ("let mut voice_worker_client", "let voice_worker_client"),
    ],
    "serversync": [("discord_token.clone()", "discord_token.to_owned()")],
    "home_control": [("startup_text.clone()", "startup_text.to_owned()")],
    "module_routes": [("broker_token.clone()", "broker_token.to_owned()")],
    "main_router": [("central_pool.clone()", "shared.central_pool.clone()")],
    "main_retired": [("central_pool.clone()", "shared.central_pool.clone()")],
    "main_serversync_server": [
        ("serversync_service.clone()", "serversync_services.serversync_service.clone()")
    ],
    "main_end": [("scrim_recorder.shutdown()", "scrim_recording.scrim_recorder.shutdown()")],
}

ITEM_EDITS = {}
WIDEN = {}
IMPORT_ADD = {}
TEST_HELPERS = {}
IMPORT_DROP = {}
exec((HERE / "adjust.py").read_text())


def read_old(rev):
    out = {}
    for name in OLD:
        out[name] = subprocess.check_output(
            ["git", "-C", str(ROOT), "show", f"{rev}:rust/bin/dl-bot/src/{name}"], text=True
        )
    return out


def use_names(text):
    toks = [t.text for t in code(lex(text))]
    out = {}

    def tree(k, prefix):
        path = list(prefix)
        while True:
            t = toks[k]
            if t == "{":
                k += 1
                while toks[k] != "}":
                    k = tree(k, path)
                    if toks[k] == ",":
                        k += 1
                return k + 1
            if t == "*":
                return k + 1
            path.append(t)
            k += 1
            if toks[k] == "::":
                k += 1
                continue
            name = path[-1]
            full = "::".join(path)
            if name == "self":
                name, full = path[-2], "::".join(path[:-1])
            if toks[k] == "as":
                name = toks[k + 1]
                full += f" as {name}"
                k += 2
            out[name] = full
            return k

    tree(toks.index("use") + 1, [])
    return out


class Source:
    def __init__(self, old):
        self.prod, self.tests, self.imports, self.test_imports = {}, {}, {}, {}
        self.crate_mods = []
        for name in OLD:
            prod, tests, _ = split_tests(old[name])
            self.imports[name], self.test_imports[name] = {}, {}
            for it in prod:
                if it.kind == "use":
                    self.imports[name].update(use_names(it.text))
            for it in tests:
                if it.kind == "use":
                    self.test_imports[name].update(use_names(it.text))
            if name == "main.rs":
                self.crate_mods = [i.name for i in prod if i.kind == "mod" and i.name != "modglue"]
                self.main = next(i for i in prod if i.key == "fn main")
            self.prod[name] = [i for i in prod if i.kind not in ("use", "mod") and i.key != "fn main"]
            self.tests[name] = [i for i in tests if i.kind != "use"]
        self.top_doc = re.match(r"(?://![^\n]*\n)*", old["main.rs"]).group(0)
        self.glue_doc = re.match(r"(?://![^\n]*\n)*", old["modglue.rs"]).group(0)
        self.names = {i.name for n in OLD for i in self.prod[n] if i.kind != "impl" and i.name != "_"}

    def blocks(self):
        a, b = body_range(self.main.text)
        lines = self.main.text[a:b].split("\n")
        starts, pos = [], 0
        for row in (HERE / "blocks.tsv").read_text().splitlines():
            name, anchor = row.split("\t")
            while pos < len(lines) and lines[pos].strip() != anchor:
                pos += 1
            if pos == len(lines):
                raise SystemExit(f"blocks.tsv: anchor of {name} not found in order: {anchor}")
            starts.append((name, pos))
            pos += 1
        if any(line.strip() for line in lines[: starts[0][1]]):
            raise SystemExit("blocks.tsv: code before the first block")
        out = {}
        for k, (name, at) in enumerate(starts):
            end = starts[k + 1][1] if k + 1 < len(starts) else len(lines)
            out[name] = "\n".join(lines[at:end]).strip("\n")
        return out


PREFIXES = (["crate", "::", "modglue", "::"], ["modglue", "::"], ["crate", "::"], ["super", "::"])


def strip_prefixes(text, names):
    toks = lex(text)
    keep, i = [], 0
    while i < len(toks):
        prev = toks[i - 1].text if i else ""
        cut = 0
        if toks[i].kind == "ident" and prev != "::":
            for p in PREFIXES:
                n = len(p)
                if [x.text for x in toks[i : i + n]] == p and i + n < len(toks) and toks[i + n].text in names:
                    cut = n
                    break
        if cut:
            i += cut
            continue
        keep.append(toks[i].text)
        i += 1
    return "".join(keep)


def drop_refs(text, refs, muts):
    for name in muts:
        text = re.sub(rf"&mut {name}\b(?!\s*\.)", name, text)
    for name in refs:
        text = re.sub(rf"(?<!&)&{name}\b(?!\s*[.(:])", name, text)
    return text


def tail(text):
    m = list(re.finditer(r"^    let (?:mut )?[A-Za-z_0-9]+ =\s*(?=\S)", text, re.M))[-1]
    rest = text[m.end() :].rstrip()
    assert rest.endswith(";")
    return text[: m.start()] + rest[:-1]


def used_idents(text):
    toks = code(lex(text))
    out = set()
    for i, t in enumerate(toks):
        if t.kind in ("str", "raw"):
            out.update(re.findall(r"\{([A-Za-z_][A-Za-z0-9_]*)[:}]", t.text))
        if t.kind != "ident":
            continue
        prev = toks[i - 1].text if i else ""
        nxt = toks[i + 1].text if i + 1 < len(toks) else ""
        if prev not in (".", "::") and nxt not in (":", "::"):
            out.add(t.text)
    return out


def structs_of(templates):
    out = {}
    for file, text in templates.items():
        for m in re.finditer(r"pub\(crate\) struct (\w+)(?:<[^>]*>)? \{\n(.*?)\n\}", text, re.S):
            fields = re.findall(r"^    (?:pub\(crate\) )?(\w+): (.*),$", m.group(2), re.M)
            out[m.group(1)] = (file, fields)
    return out


def edited(name, block):
    for a, b in BLOCK_EDITS.get(name, []):
        assert a in block, (name, a)
        block = block.replace(a, b)
    return block


def expand_fn(text, structs, blocks, log):
    head, body = re.match(r"(.*? \{\n)(.*)", text, re.S).groups()
    refs = re.findall(r"(\w+): &(?!mut)", head)
    muts = re.findall(r"(\w+): &mut", head)
    out, binds = [], []
    for line in body.split("\n"):
        m = re.match(r"//@(\w+) (.*)", line)
        if not m:
            out.append(line)
        elif m.group(1) == "bind":
            path, param = m.group(2).split()
            name = path.split("::")[-1]
            fields = structs[name][1]
            refs += [n for n, t in fields if t not in COPY]
            binds.append((name, param, fields, len(out)))
            out.append("")
        elif m.group(1) == "move":
            name, param, fields = m.group(2).split()
            fields = [("mut " if name == "GatewayClients" else "") + f for f in fields.split(",")]
            out.append(f"    let {name} {{ {', '.join(fields)} }} = {param};")
        else:
            name = m.group(2)
            log.append(name)
            block = edited(name, blocks[name])
            if m.group(1) == "tail":
                block = tail(block)
            out.append(drop_refs(block, refs, muts))
    used = used_idents("\n".join(out))
    for name, param, fields, at in binds:
        wanted = [(n, t) for n, t in fields if n in used]
        plain = [n for n, t in wanted if t not in COPY]
        rows = []
        if plain:
            rest = "" if len(plain) == len(fields) else ", .."
            rows.append(f"    let {name} {{ {', '.join(plain)}{rest} }} = {param};")
        rows += [f"    let {n} = {param}.{n};" for n, t in wanted if t in COPY]
        if not rows:
            raise SystemExit(f"unused parameter {param} in {head[:80]}")
        out[at] = "\n".join(rows)
    return head + "\n".join(out)


def expand_flow(text, structs, blocks, log):
    chunks = re.split(r"(?m)^(?=pub\(crate\) (?:async )?fn )", text)
    return chunks[0] + "".join(expand_fn(c, structs, blocks, log) for c in chunks[1:])


def code_start(text):
    toks = lex(text)
    i = next_code(toks, 0)
    while toks[i].text == "#":
        i = next_code(toks, skip_group(toks, next_code(toks, i + 1)))
    return toks[i].start


def set_vis(text, vis):
    at = code_start(text)
    rest = re.sub(r"^pub(?:\([^)]*\))?\s+", "", text[at:])
    return text[:at] + (vis + " " if vis else "") + rest


def current_vis(text):
    m = re.match(r"pub(?:\(([^)]*)\))?\s", text[code_start(text) :])
    if not m:
        return None
    return "pub" if m.group(1) is None else m.group(1)


def parent(file):
    if file == "main.rs":
        return "crate"
    if file.endswith("#tests"):
        return file[:-6]
    if file.startswith("brain/") and file != "brain/mod":
        return "brain/mod"
    return "main.rs" if file == "mod" else "mod"


def inside(file, scope):
    while file != "crate":
        if file == scope:
            return True
        file = parent(file)
    return False


def level(definition, users):
    if all(inside(u, definition) for u in users):
        return None
    if definition == "mod":
        return "pub(crate)"
    if all(inside(u, parent(definition)) for u in users):
        return "pub(super)"
    return "pub(in crate::wiring)" if all(inside(u, "mod") for u in users) else "pub(crate)"


RANK = {None: 0, "pub(super)": 1, "pub(in crate::wiring)": 2, "pub(crate)": 3, "pub": 4}


def mod_path(file):
    if file == "main.rs":
        return "crate"
    if file.endswith("#tests"):
        return mod_path(file[:-6]) + "::tests"
    if file == "mod":
        return "crate::wiring"
    return "crate::wiring::" + file.replace("/mod", "").replace("/", "::")


def shorten(user, path):
    if user == "main.rs":
        return path.replace("crate::", "", 1)
    if user == "mod":
        return path.replace("crate::wiring::", "", 1)
    own, up = mod_path(user), mod_path(parent(user))
    if path.startswith(own + "::"):
        return path[len(own) + 2 :]
    if path.startswith(up + "::"):
        return "super::" + path[len(up) + 2 :]
    return path


class Build:
    def __init__(self, rev, step):
        self.step = step
        self.src = Source(read_old(rev))
        self.templates = {f: (HERE / "templates" / f"{f}.rs").read_text() for f in FILES}
        self.templates["main.rs"] = (HERE / "templates/main.rs").read_text()
        self.structs = structs_of(self.templates) if step == 2 else {}
        self.log = []
        self.place()

    def place(self):
        self.items = {f: [] for f in FILES + ["main.rs"] + [f + "#tests" for f in FILES]}
        self.defs = {}
        for name in OLD:
            for tests, group in ((False, self.src.prod[name]), (True, self.src.tests[name])):
                for it in group:
                    target = target_of(it, name, tests) + ("#tests" if tests else "")
                    text = strip_prefixes(it.text, self.src.names)
                    for a, b in ITEM_EDITS.get(it.key, []):
                        assert a in text, (it.key, a)
                        text = text.replace(a, b)
                    it.source, it.out = name, text
                    self.items[target].append(it)
                    if it.kind != "impl" and it.name != "_":
                        self.defs.setdefault(it.name, []).append((target, it))
        self.flow = {f: "" for f in FILES}
        if self.step == 1:
            self.flow["main.rs"] = strip_prefixes(self.src.main.text, self.src.names)
            return
        blocks = {k: strip_prefixes(v, self.src.names) for k, v in self.src.blocks().items()}
        for f in FILES:
            m = re.search(r"//@step2\n(.*?)//@end\n", self.templates[f], re.S)
            if m:
                self.flow[f] = expand_flow(m.group(1), self.structs, blocks, self.log)

        def put(m):
            self.log.append(m.group(1))
            return edited(m.group(1), blocks[m.group(1)])

        self.flow["main.rs"] = re.sub(r"(?m)^//@block (\w+)$", put, self.templates["main.rs"].replace("//@head\n", ""))
        missing = set(blocks) - set(self.log)
        twice = [b for b in self.log if self.log.count(b) > 1]
        if missing or twice:
            raise SystemExit(f"blocks not placed {missing}, placed twice {twice}")

    def body(self, file, plain=False):
        group = [i for i in self.items[file] if not (plain and i.test)]
        return "\n\n".join(p for p in [self.flow.get(file, "")] + [i.out for i in group] if p)

    def resolve(self):
        self.users, self.reexport = {}, {}
        self.uses = {f: self.names_used(f, self.body(f)) for f in self.items}
        for file, names in self.uses.items():
            for name, (kind, target) in names.items():
                if kind == "item":
                    self.users.setdefault((target, name), set()).add(file)

    def names_used(self, file, text):
        toks = code(lex(text))
        own = {i.name for i in self.items[file] if i.kind != "impl"}
        own |= {n for n, (f, _) in self.structs.items() if f == file}
        local_fns = set(re.findall(r"\bfn (\w+)", text))
        sources = {i.source for i in self.items[file]} | ({"main.rs"} if self.flow.get(file) else set())
        out = {}

        def add(name, kind, target):
            if name in IMPORT_DROP.get(file, ()):
                return
            fixed = IMPORT_ADD.get(file, {}).get(name)
            if fixed:
                kind, target = ("item", fixed[1:]) if fixed.startswith("@") else ("use", fixed)
            if out.get(name, (kind, target)) != (kind, target):
                raise SystemExit(f"{file}: {name} has two meanings {out[name]} {(kind, target)}")
            out[name] = (kind, target)

        for i, t in enumerate(toks):
            if t.kind in ("str", "raw"):
                for name in re.findall(r"\{([A-Z][A-Z0-9_]+)[:}]", t.text):
                    self.lookup(file, name, "", own, local_fns, sources, add)
                continue
            prev = toks[i - 1].text if i else ""
            nxt = toks[i + 1].text if i + 1 < len(toks) else ""
            if t.kind == "ident" and prev not in (".", "::", "fn") and nxt != ":":
                self.lookup(file, t.text, nxt, own, local_fns, sources, add)
        flat = " ".join(t.text for t in toks)
        if ". context (" in flat or ". with_context (" in flat:
            add("Context", "use", "anyhow::Context")
        if "Permissions :: from_mode" in flat:
            add("PermissionsExt", "use", "std::os::unix::fs::PermissionsExt")
        for name, path in IMPORT_ADD.get(file, {}).items():
            add(name, *(("item", path[1:]) if path.startswith("@") else ("use", path)))
        return out

    def lookup(self, file, name, nxt, own, local_fns, sources, add):
        tests = file.endswith("#tests")
        if name in own:
            return None
        if name in AREAS and nxt == "::":
            return add(name, "use", f"crate::wiring::{name}") if file == "main.rs" else None
        if name == "brain_followup" and nxt == "::":
            return add(name, "use", "crate::wiring::brain::brain_followup") if file != "brain/mod" else None
        if name in self.src.crate_mods and nxt == "::":
            return add(name, "use", f"crate::{name}") if file != "main.rs" else None
        if name in self.structs:
            return add(name, "item", self.structs[name][0])
        if name in EXTRA_NAMES and self.flow.get(file) and file != "main.rs":
            return add(name, "use", EXTRA_NAMES[name])
        if name in self.defs and (name not in local_fns or nxt == "("):
            target, it = self.pick(file, name)
            if target:
                if it.kind == "fn" and nxt != "(" and not (name in VALUE_FNS and nxt not in ("!", "::")):
                    return None
                return add(name, "item", target)
        tables = []
        for source in sorted(sources, key=lambda s: -sum(i.source == s for i in self.items[file])):
            tables += [self.src.test_imports[source]] * tests + [self.src.imports[source]]
        for table in tables:
            path = table.get(name)
            if path is None or path.startswith("super::"):
                continue
            last = path.split(" as ")[0].split("::")[-1]
            if last[0].islower():
                value = name in VALUE_FNS and nxt != "!"
                shape = (last == "ranks" and nxt == "::") or (last == "json" and nxt == "!")
                if not (nxt == "(" or value or shape):
                    return None
            return add(name, "use", path)
        return None

    def pick(self, file, name):
        found = self.defs[name]
        for target, it in found:
            if not target.endswith("#tests"):
                return target, it
        if file.endswith("#tests"):
            return found[0]
        return None, None

    def widen(self):
        need = {key: level(key[0], files) for key, files in self.users.items()}
        for (target, name), vis in WIDEN.items():
            if "." not in name and RANK[vis] > RANK[need.get((target, name))]:
                need[(target, name)] = vis
        changed = True
        while changed:
            changed = False
            for (target, name), vis in list(need.items()):
                for t, it in self.defs.get(name, []):
                    if vis is None or t != target:
                        continue
                    for word in self.exposed(it):
                        for t2, _ in self.defs.get(word, []):
                            if t2 == target and RANK[need.get((t2, word))] < RANK[vis]:
                                need[(t2, word)] = vis
                                changed = True
        for f, group in self.items.items():
            for it in group:
                it.final = it.out
                if it.kind == "impl" or it.name == "_":
                    continue
                vis, have = need.get((f, it.name)), current_vis(it.out)
                if have == "super" and it.source == "modglue.rs" and not f.endswith("#tests"):
                    it.final = set_vis(it.out, vis or "")
                elif vis and (have is None or (have == "super" and RANK[vis] > 1)):
                    it.final = set_vis(it.out, vis)
        for f, group in self.items.items():
            for it in group:
                if it.kind == "struct":
                    self.widen_members(f, it, it.name, r"(?m)^\s*(\w+): ", r"\b{}\b")
                elif it.kind == "impl" and " for " not in it.key:
                    self.widen_members(f, it, impl_type(it.key), r"(?m)^ {4,8}((?:async )?fn \w+)\b", r"(?:\.|::)\s*{}\b")

    def exposed(self, it):
        if it.kind not in ("fn", "trait", "type", "enum"):
            return set()
        toks = code(lex(it.out))
        if it.kind == "fn":
            toks = toks[: next(i for i, t in enumerate(toks) if t.text == "{")]
        return {t.text for t in toks if t.kind == "ident"} - {it.name}

    def widen_members(self, file, it, struct, pattern, usage):
        outside = [u for u, names in self.uses.items() if not inside(u, file) and struct in names]
        for member in re.findall(pattern, it.final):
            name = member.split()[-1]
            users = [u for u in outside if re.search(usage.format(name), self.body(u))]
            vis = level(file, users) if users else None
            extra = WIDEN.get((file, f"{struct}.{name}"))
            vis = extra if RANK[extra] > RANK[vis] else vis
            if vis:
                end = ": " if it.kind == "struct" else r"\b"
                it.final = re.sub(rf"(?m)^(\s*)({re.escape(member)}){end}", rf"\1{vis} \2" + (": " if it.kind == "struct" else ""), it.final, count=1)

    def import_text(self, file):
        rows = []
        tests = file.endswith("#tests")
        plain = None if tests else self.names_used(file, self.body(file, plain=True))
        for name, (kind, target) in sorted(self.uses[file].items()):
            if kind == "item" and target == file:
                continue
            path = target if kind == "use" else f"{mod_path(target)}::{name}"
            if kind == "item" and target.startswith("brain/") and not inside(file, "brain/mod") and target != "brain/mod":
                path = f"crate::wiring::brain::{name}"
                self.reexport.setdefault((target, name), set()).add(file)
            attr = "#[cfg(test)]\n" if plain is not None and name not in plain else ""
            rows.append(f"{attr}use {shorten(file, path)};")
        return "\n".join(rows)

    def render(self):
        self.resolve()
        self.widen()
        for group in self.items.values():
            for it in group:
                it.out = it.final
        out = {}
        imports = {f: self.import_text(f) for f in self.items}
        for (target, name), users in sorted(self.reexport.items()):
            part = target.split("/")[1]
            line = f"{level('brain/mod', users)} use {part}::{name};"
            if all(u.endswith("#tests") for u in users):
                line = "#[cfg(test)]\n" + line
            else:
                imports["brain/mod"] = re.sub(rf"(?m)^use {part}::{name};\n?", "", imports["brain/mod"])
            imports["brain/mod"] += "\n" + line
        for file in FILES:
            text = re.sub(r"//@step2\n.*?//@end\n", lambda _: self.flow[file] + "\n", self.templates[file], flags=re.S)
            text = text.replace("//@modbrain\n", '#[path = "../../brain_followup.rs"]\nmod brain_followup;\n')
            text = text.replace("//@imports\n", imports[file] + "\n\n")
            text = text.replace("//@items\n", "\n\n".join(i.out for i in self.items[file]) + "\n\n")
            tests, block = self.items[file + "#tests"], ""
            if tests:
                inner = imports[file + "#tests"] + "\n\n" + "\n\n".join(i.out for i in tests) + "\n" + TEST_HELPERS.get(file, "")
                block = "#[cfg(test)]\nmod tests {\n" + inner + "}\n"
                if file in SPLIT_TESTS:
                    out[file.replace("mod", "tests")] = inner
                    block = "#[cfg(test)]\nmod tests;\n"
            text = text.replace("//@tests\n", block)
            out[file] = self.src.glue_doc + "\n" + text if file == "moderation" else text
        mods = sorted(self.src.crate_mods + ["wiring"])
        head = self.src.top_doc + "\n" + "".join(f"mod {m};\n" for m in mods) + "\n"
        out["main.rs"] = head + imports["main.rs"] + "\n\n" + self.flow["main.rs"].strip("\n") + "\n"
        return out


def rustfmt(text):
    return subprocess.check_output(["rustfmt", "--edition", "2021"], input=text, text=True)


def generate(rev, step=2):
    out = {}
    for name, text in Build(rev, step).render().items():
        out[name if name == "main.rs" else f"wiring/{name}.rs"] = rustfmt(text)
    return out


def main():
    rev = next(a for a in sys.argv[1:] if not a.startswith("--"))
    for name, text in generate(rev, 1 if "--step1" in sys.argv else 2).items():
        path = SRC / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
    (SRC / "modglue.rs").unlink(missing_ok=True)


if __name__ == "__main__":
    main()
