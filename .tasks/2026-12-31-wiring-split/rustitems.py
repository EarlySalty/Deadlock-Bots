import re
from dataclasses import dataclass

TOKEN = re.compile(
    r"""
    (?P<ws>\s+)
  | (?P<comment>//[^\n]*|/\*.*?\*/)
  | (?P<raw>b?r(?P<h>\#*)".*?"(?P=h))
  | (?P<str>b?"(?:\\.|[^"\\])*")
  | (?P<char>b?'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}|.)|[^'\\])')
  | (?P<life>'[A-Za-z_][A-Za-z0-9_]*)
  | (?P<num>[0-9][0-9A-Za-z_]*(?:\.[0-9][0-9A-Za-z_]*)?)
  | (?P<ident>[A-Za-z_][A-Za-z0-9_]*)
  | (?P<punct>::|->|=>|\.\.=|\.\.|==|!=|<=|>=|&&|\|\||.)
    """,
    re.X | re.S,
)


@dataclass
class Tok:
    kind: str
    text: str
    start: int
    end: int


def lex(src):
    out = []
    pos = 0
    while pos < len(src):
        m = TOKEN.match(src, pos)
        if not m:
            raise ValueError(f"lexer stopped at {pos}")
        kind = m.lastgroup if m.lastgroup != "h" else "raw"
        out.append(Tok(kind, m.group(0), m.start(), m.end()))
        pos = m.end()
    return out


def code(toks):
    return [t for t in toks if t.kind not in ("ws", "comment")]


OPEN = {"(": ")", "[": "]", "{": "}"}
KINDS = ("use", "mod", "const", "static", "type", "struct", "enum", "trait", "impl", "fn")


@dataclass
class Item:
    key: str
    kind: str
    name: str
    text: str
    start: int
    end: int
    line: int
    test: bool


def items(src, base=0, stop=None):
    toks = lex(src)
    stop = len(src) if stop is None else stop
    i = 0
    result = []
    seen = {}
    while i < len(toks) and toks[i].start < base:
        i += 1
    lead = None
    while i < len(toks) and toks[i].start < stop:
        t = toks[i]
        if t.kind == "ws":
            i += 1
            continue
        if t.kind == "comment" and (t.text.startswith("//!") or t.text.startswith("/*!")):
            i += 1
            continue
        if lead is None:
            lead = t.start
        if t.kind == "comment":
            i += 1
            continue
        if t.text == "#":
            i = skip_group(toks, next_code(toks, i + 1))
            continue
        first = i
        kind, name, j = head(toks, i)
        end = finish(toks, j, kind)
        text = src[lead:toks[end].end]
        header = " ".join(x.text for x in code(toks[first:j])) if kind == "impl" else f"{kind} {name}"
        if kind == "impl":
            header = impl_header(toks, first)
        elif kind == "use":
            header = "use " + "".join(x.text for x in code(toks[first + 1 : end]))
        seen[header] = seen.get(header, 0) + 1
        key = header if seen[header] == 1 else f"{header} #{seen[header]}"
        attrs = src[lead : toks[first].start]
        result.append(
            Item(key, kind, name, text, lead, toks[end].end, src.count("\n", 0, toks[first].start) + 1,
                 "#[cfg(test)]" in attrs)
        )
        lead = None
        i = end + 1
    return result


def next_code(toks, i):
    while toks[i].kind in ("ws", "comment"):
        i += 1
    return i


def skip_group(toks, i):
    depth = 0
    while True:
        t = toks[i]
        if t.kind == "punct":
            if t.text in OPEN:
                depth += 1
            elif t.text in ")]}":
                depth -= 1
                if depth == 0:
                    return i + 1
        i += 1


def head(toks, i):
    while True:
        i = next_code(toks, i)
        t = toks[i]
        if t.kind == "ident" and t.text in KINDS:
            if t.text == "const" and toks[next_code(toks, i + 1)].text in ("fn", "unsafe", "async"):
                i += 1
                continue
            n = toks[next_code(toks, i + 1)]
            return t.text, n.text, i
        if t.kind == "ident" and t.text == "pub":
            n = next_code(toks, i + 1)
            i = skip_group(toks, n) if toks[n].text == "(" else n
            continue
        if t.kind in ("ident", "str"):
            i += 1
            continue
        raise ValueError(f"unexpected token {t.text!r} at {t.start}")


def impl_header(toks, first):
    parts = []
    depth = 0
    for t in toks[first:]:
        if t.kind == "punct" and t.text == "{":
            break
        if t.kind == "ws":
            parts.append(" ")
        elif t.kind != "comment":
            parts.append(t.text)
    return re.sub(r"\s+", " ", "".join(parts)).strip()


def finish(toks, i, kind):
    depth = 0
    brace_ends = kind not in ("use", "const", "static", "type")
    while True:
        t = toks[i]
        if t.kind == "punct":
            if t.text in OPEN:
                depth += 1
            elif t.text in ")]}":
                depth -= 1
                if depth == 0 and t.text == "}" and brace_ends:
                    return i
            elif t.text == ";" and depth == 0:
                return i
        i += 1


def body_range(item_src, offset=0):
    toks = lex(item_src)
    k = next(n for n, t in enumerate(toks) if t.kind == "punct" and t.text == "{")
    end = skip_group(toks, k) - 1
    return offset + toks[k].end, offset + toks[end].start


def split_tests(src):
    top = items(src)
    prod, tests, mod = [], [], None
    for it in top:
        if it.kind == "mod" and it.name == "tests" and it.test:
            mod = it
        else:
            prod.append(it)
    if mod:
        k = src.index("mod tests", mod.start)
        a, b = body_range(src[k : mod.end], k)
        tests = items(src, a, b)
    return prod, tests, mod
