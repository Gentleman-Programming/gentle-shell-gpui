#!/usr/bin/env python3
"""Tests the [Code] of packaging/windows/installer.iss without Windows or Inno
Setup (seconds, offline, standard library only):

    python3 -I packaging/windows/test-installer.py [installer.iss]

It runs the installer's own Pascal: a small interpreter for the subset the
[Code] section uses (functions, procedures, if/for/repeat/try, strings,
integers, booleans, records and arrays) translates every routine to Python,
and the routines run against a fake Inno runtime with an in-memory Windows
file system (folders, files, files a running program keeps locked, links and
junctions, a junction gone through to its target when it is not the last
component of a path, as Windows does; FindFirst lists `.` and `..` as
Windows does). Nothing touches the real disk.

- Name predicates: IsDigits, IsVersionedShellName and IsStagingName on a
  table of names (shell-1.2.3.4, shell-1..3, .shell-staging-,
  .shell-staging-12a, ...).
- StopShellProcesses: the PowerShell command it builds for several {app}
  folders (brackets, an apostrophe, typographic single quotes, `$`) is
  parsed back as Windows splits the command line and PowerShell reads its
  quoted root (any of its five single-quote characters ends it), and its filter
  (StartsWith the root plus a separator, then -match on the rest) is
  evaluated with Python's re against image paths: {app}\\shell\\node.exe and
  {app}\\shell-1.2.3\\x.exe match; {app}\\shellcheck.exe, {app}\\shell-tools\\x.exe
  and a sibling folder sharing the prefix don't.
- Install (PrepareToInstall, then CurStepChanged(ssInstall)) and uninstall
  (CurUninstallStepChanged(usUninstall)): which folders go, which stay
  (links, junctions, files, other names, user folders, a shell\\ whose only
  likeness is a node\\ or node_modules\\gentle-pi\\ folder, a staging
  folder whose shell\\ is not a payload, nor the start of one after both
  programs (foreign content under a payload's own names, such as a file of
  the user's in shell\\node\\ or a folder of theirs in shell\\node_modules\\
  without a package.json, included), or one it can't list), that an unpack cut short half way through
  a staging folder's shell\\ is still removed, that a removal cut short by a
  locked file leaves a folder the next run still recognizes and removes,
  that an install never goes on with an {app}\\shell it could not remove (so
  [Files] never merges into it), that a Setup cancelled after
  PrepareToInstall (on its in-use page) has deleted nothing, that a
  junction inside a shell-* folder is never gone through (a folder is no
  payload by what it reaches through one, and removing a payload never
  deletes the launcher of the installation one points to), and that every
  candidate it keeps, and every removal cut short, is logged with its reason.

Not covered (needs Windows): Inno's real DelTree/FindFirst/RemoveDir on NTFS
(junctions, read-only and locked files), PowerShell's Get-Process paths,
Stop-Process, the restart manager, and the wizard's message and Abort.
"""

import re
import sys
from pathlib import Path

# ---------------------------------------------------------------- tokenizer

KEYWORDS = {
    "and", "begin", "const", "div", "do", "downto", "else", "end", "except",
    "exit", "finally", "for", "function", "if", "mod", "not", "or",
    "procedure", "repeat", "then", "to", "try", "until", "var", "while",
    "xor", "break", "continue",
}


class Tok:
    def __init__(self, kind, value, line):
        self.kind, self.value, self.line = kind, value, line

    def __repr__(self):
        return f"{self.kind}:{self.value!r}@{self.line}"


def tokenize(src):
    toks, i, line, n = [], 0, 1, len(src)
    while i < n:
        c = src[i]
        if c == "\n":
            line += 1
            i += 1
        elif c.isspace():
            i += 1
        elif src.startswith("//", i):
            while i < n and src[i] != "\n":
                i += 1
        elif c == "{":
            j = src.index("}", i)
            line += src.count("\n", i, j)
            i = j + 1
        elif src.startswith("(*", i):
            j = src.index("*)", i)
            line += src.count("\n", i, j)
            i = j + 2
        elif c in "'#":
            text = ""
            while i < n and src[i] in "'#":
                if src[i] == "'":
                    i += 1
                    while True:
                        if src[i] == "'":
                            if i + 1 < n and src[i + 1] == "'":
                                text += "'"
                                i += 2
                                continue
                            i += 1
                            break
                        if src[i] == "\n":
                            raise SyntaxError(f"line {line}: unterminated string")
                        text += src[i]
                        i += 1
                else:
                    m = re.match(r"#(\d+)", src[i:])
                    text += chr(int(m.group(1)))
                    i += len(m.group(0))
            toks.append(Tok("str", text, line))
        elif c == "$" and i + 1 < n and src[i + 1] in "0123456789abcdefABCDEF":
            m = re.match(r"\$([0-9a-fA-F]+)", src[i:])
            toks.append(Tok("num", int(m.group(1), 16), line))
            i += len(m.group(0))
        elif c.isdigit():
            m = re.match(r"\d+", src[i:])
            toks.append(Tok("num", int(m.group(0)), line))
            i += len(m.group(0))
        elif c.isalpha() or c == "_":
            m = re.match(r"[A-Za-z_][A-Za-z0-9_]*", src[i:])
            word = m.group(0)
            low = word.lower()
            toks.append(Tok("kw" if low in KEYWORDS else "id", low if low in KEYWORDS else word, line))
            i += len(word)
        else:
            for sym in (":=", "<>", "<=", ">=", ".."):
                if src.startswith(sym, i):
                    toks.append(Tok("sym", sym, line))
                    i += len(sym)
                    break
            else:
                if c not in "()[],;:.=<>+-*/@^":
                    raise SyntaxError(f"line {line}: unexpected {c!r}")
                toks.append(Tok("sym", c, line))
                i += 1
    toks.append(Tok("eof", None, line))
    return toks


# ------------------------------------------------------------------ parser

# Inno support functions whose argument at these positions is a `var`
# parameter: the translation passes a reference to the variable.
VAR_PARAMS = {
    "stringchangeex": [0],
    "setarraylength": [0],
    "loadstringfromfile": [1],
    "regquerystringvalue": [3],
    "delete": [0],
    "exec": [5],
}

DEFAULTS = {
    "string": "''", "ansistring": "''", "integer": "0", "cardinal": "0",
    "boolean": "False", "tfindrec": "FindRec()", "tarrayofstring": "[]",
}


class Parser:
    def __init__(self, toks):
        self.toks, self.i = toks, 0
        self.consts = {}
        self.functions = {}  # lower name -> (python source)
        self.locals = set()
        self.out = []

    # -- token helpers
    def peek(self, k=0):
        return self.toks[self.i + k]

    def at(self, kind, value=None):
        t = self.peek()
        return t.kind == kind and (value is None or t.value == value)

    def take(self, kind=None, value=None):
        t = self.peek()
        if (kind and t.kind != kind) or (value is not None and t.value != value):
            raise SyntaxError(f"line {t.line}: expected {value or kind}, got {t}")
        self.i += 1
        return t

    def accept(self, kind, value):
        if self.at(kind, value):
            self.i += 1
            return True
        return False

    # -- top level
    def program(self):
        while not self.at("eof"):
            if self.accept("kw", "const"):
                while self.at("id"):
                    name = self.take("id").value.lower()
                    self.take("sym", "=")
                    self.consts[name] = self.expr_value()
                    self.take("sym", ";")
            elif self.at("kw", "function") or self.at("kw", "procedure"):
                self.routine()
            else:
                raise SyntaxError(f"line {self.peek().line}: unexpected {self.peek()}")

    def expr_value(self):
        self.locals = set()
        return eval(self.expr(), {"C": {}, "F": {}, "_and": _and, "_or": _or, "_not": _not})

    def routine(self):
        is_function = self.take("kw").value == "function"
        name = self.take("id").value.lower()
        params = []
        if self.accept("sym", "("):
            while not self.accept("sym", ")"):
                self.accept("kw", "var") or self.accept("kw", "const")
                names = [self.take("id").value.lower()]
                while self.accept("sym", ","):
                    names.append(self.take("id").value.lower())
                self.take("sym", ":")
                self.take("id")
                params += names
                self.accept("sym", ";")
        result = None
        if is_function:
            self.take("sym", ":")
            result = self.take("id").value.lower()
        self.take("sym", ";")
        decls = []
        if self.accept("kw", "var"):
            while self.at("id"):
                names = [self.take("id").value.lower()]
                while self.accept("sym", ","):
                    names.append(self.take("id").value.lower())
                self.take("sym", ":")
                kind = self.take("id").value.lower()
                self.take("sym", ";")
                decls += [(n, DEFAULTS[kind]) for n in names]
        self.locals = set(params) | {n for n, _ in decls} | {"result"}
        lines = [f"def {name}(*args):", "    L = {}"]
        for k, p in enumerate(params):
            lines.append(f"    L[{p!r}] = args[{k}]")
        for n, default in decls:
            lines.append(f"    L[{n!r}] = {default}")
        lines.append(f"    L['result'] = {DEFAULTS.get(result, 'None')}")
        self.take("kw", "begin")
        body = self.statements({"end"})
        self.take("kw", "end")
        self.take("sym", ";")
        lines += ["    " + l for l in body] or ["    pass"]
        lines.append("    return L['result']")
        self.functions[name] = "\n".join(lines)

    # -- statements: each returns a list of Python lines
    def statements(self, stop):
        lines = []
        while True:
            if self.at("kw") and self.peek().value in stop:
                return lines or ["pass"]
            if self.accept("sym", ";"):
                continue
            lines += self.statement()
            if not self.accept("sym", ";"):
                if self.at("kw") and self.peek().value in stop:
                    return lines or ["pass"]
                raise SyntaxError(f"line {self.peek().line}: expected ';', got {self.peek()}")

    def block(self):
        if self.at("sym", ";") or (self.at("kw") and self.peek().value in ("else", "end", "until")):
            return ["pass"]
        return [("    " + l) for l in self.statement()]

    def statement(self):
        t = self.peek()
        if self.accept("kw", "begin"):
            body = self.statements({"end"})
            self.take("kw", "end")
            return body
        if self.accept("kw", "if"):
            cond = self.expr()
            self.take("kw", "then")
            lines = [f"if {cond}:"] + self.block()
            if self.accept("kw", "else"):
                lines += ["else:"] + self.block()
            return lines
        if self.accept("kw", "for"):
            var = self.take("id").value.lower()
            self.take("sym", ":=")
            start = self.expr()
            down = self.take("kw").value == "downto"
            stop = self.expr()
            self.take("kw", "do")
            rng = f"range({start}, ({stop}) - 1, -1)" if down else f"range({start}, ({stop}) + 1)"
            return [f"for _v in {rng}:", f"    L[{var!r}] = _v"] + self.block()
        if self.accept("kw", "while"):
            cond = self.expr()
            self.take("kw", "do")
            return [f"while {cond}:"] + self.block()
        if self.accept("kw", "repeat"):
            body = self.statements({"until"})
            self.take("kw", "until")
            cond = self.expr()
            return ["while True:"] + ["    " + l for l in body] + [f"    if {cond}:", "        break"]
        if self.accept("kw", "try"):
            body = self.statements({"finally", "except"})
            kind = self.take("kw").value
            after = self.statements({"end"})
            self.take("kw", "end")
            head = "finally:" if kind == "finally" else "except Exception:"
            return ["try:"] + ["    " + l for l in body] + [head] + ["    " + l for l in after]
        if self.accept("kw", "exit"):
            return ["return L['result']"]
        if self.accept("kw", "break"):
            return ["break"]
        if self.accept("kw", "continue"):
            return ["continue"]
        if t.kind == "id":
            target = self.designator(as_target=True)
            if self.accept("sym", ":="):
                return [f"{target} = {self.expr()}"]
            return [target if target.endswith(")") else f"{target}()"]
        raise SyntaxError(f"line {t.line}: unexpected {t}")

    # -- expressions: Pascal precedence (not; * / div mod and; + - or xor; relations)
    def expr(self):
        left = self.simple()
        ops = {"=": "==", "<>": "!=", "<": "<", ">": ">", "<=": "<=", ">=": ">="}
        if self.at("sym") and self.peek().value in ops:
            op = ops[self.take().value]
            left = f"({left} {op} {self.simple()})"
        return left

    def simple(self):
        left = self.term()
        while True:
            if self.at("sym", "+") or self.at("sym", "-"):
                op = self.take().value
                left = f"({left} {op} {self.term()})"
            elif self.accept("kw", "or"):
                left = f"_or({left}, lambda: {self.term()})"
            elif self.accept("kw", "xor"):
                left = f"({left} ^ {self.term()})"
            else:
                return left

    def term(self):
        left = self.factor()
        while True:
            if self.at("sym", "*"):
                self.take()
                left = f"({left} * {self.factor()})"
            elif self.accept("kw", "div"):
                left = f"({left} // {self.factor()})"
            elif self.accept("kw", "mod"):
                left = f"({left} % {self.factor()})"
            elif self.accept("kw", "and"):
                left = f"_and({left}, lambda: {self.factor()})"
            else:
                return left

    def factor(self):
        t = self.peek()
        if self.accept("kw", "not"):
            return f"_not({self.factor()})"
        if self.accept("sym", "-"):
            return f"(-{self.factor()})"
        if self.accept("sym", "("):
            inner = self.expr()
            self.take("sym", ")")
            return f"({inner})"
        if t.kind == "num":
            self.take()
            return repr(t.value)
        if t.kind == "str":
            self.take()
            return repr(t.value)
        if t.kind == "id":
            return self.designator()
        raise SyntaxError(f"line {t.line}: unexpected {t} in expression")

    def designator(self, as_target=False):
        t = self.take("id")
        name = t.value.lower()
        if name in self.locals:
            code = f"L[{name!r}]"
        elif name in self.consts or name in CONSTS:
            code = f"C[{name!r}]"
        else:
            if self.accept("sym", "("):
                args = []
                k = 0
                while not self.accept("sym", ")"):
                    if k in VAR_PARAMS.get(name, []):
                        var = self.take("id").value.lower()
                        if var not in self.locals:
                            raise SyntaxError(f"line {t.line}: var argument {var} is not a local")
                        args.append(f"Ref(L, {var!r})")
                    else:
                        args.append(self.expr())
                    k += 1
                    self.accept("sym", ",")
                return f"F[{name!r}]({', '.join(args)})"
            return f"F[{name!r}]()" if not as_target else f"F[{name!r}]"
        while True:
            if self.accept("sym", "."):
                code += "." + self.take("id").value.lower()
            elif self.accept("sym", "["):
                index = self.expr()
                self.take("sym", "]")
                code = f"_at({code}, {index})" if not (as_target and not self.at("sym", "[") and self.at("sym", ":=")) else f"{code}[{index}]"
            else:
                return code


def _and(a, rb):
    if isinstance(a, bool):
        return a and bool(rb())
    return a & rb()


def _or(a, rb):
    if isinstance(a, bool):
        return a or bool(rb())
    return a | rb()


def _not(a):
    return (not a) if isinstance(a, bool) else ~a


def _at(x, i):
    return x[i - 1] if isinstance(x, str) else x[i]


class Ref:
    def __init__(self, scope, name):
        self.scope, self.name = scope, name

    def get(self):
        return self.scope[self.name]

    def set(self, value):
        self.scope[self.name] = value


class FindRec:
    def __init__(self):
        self.name, self.attributes, self.pending = "", 0, []


def load_code(path):
    text = Path(path).read_text(encoding="utf-8")
    m = re.search(r"^\[Code\]\s*$", text, re.M)
    if not m:
        raise SystemExit(f"{path}: no [Code] section")
    rest = text[m.end():]
    nxt = re.search(r"^\[[A-Za-z]+\]\s*$", rest, re.M)
    parser = Parser(tokenize(rest[: nxt.start()] if nxt else rest))
    parser.program()
    return parser


# ------------------------------------------------- fake Inno + file system

ATTR_DIR, ATTR_FILE, ATTR_REPARSE = 0x10, 0x20, 0x400


class Node:
    def __init__(self, name, kind, content="", locked=False, target=None):
        self.name, self.kind, self.content, self.locked = name, kind, content, locked
        self.target = target  # a junction's (dirlink's) folder, when it has one
        self.children = {}  # lower name -> Node (folders only)
        self.unlistable = False  # FindFirst(<it>\*) fails (access denied)

    @property
    def attributes(self):
        return {
            "dir": ATTR_DIR, "file": ATTR_FILE,
            "dirlink": ATTR_DIR | ATTR_REPARSE, "filelink": ATTR_REPARSE,
        }[self.kind]


class SetupAborted(Exception):
    pass


class FakeInno:
    APP = r"C:\Users\ana\AppData\Local\Programs\Gentle Shell"

    def __init__(self, app=APP):
        self.app = app
        self.root = Node("C:", "dir")
        self.logs, self.execs, self.messages = [], [], []
        self.mkdir(app)

    # -- file system
    def parts(self, path):
        assert path.lower().startswith("c:\\"), path
        return [p for p in path.split("\\")[1:] if p]

    def lookup(self, path):
        """The entry at path. A junction met on the way (not the last
        component) is gone through to its target, as Windows does; the last
        component is the entry itself, a junction included."""
        node = self.root
        for part in self.parts(path):
            if part in (".",):
                continue
            hops = 0
            while node.kind == "dirlink" and node.target is not None and hops < 8:
                node = self.lookup(node.target)
                hops += 1
                if node is None:
                    return None
            if node.kind != "dir":
                return None
            node = node.children.get(part.lower())
            if node is None:
                return None
        return node

    def parent(self, path):
        """The folder holding path's entry (a junction on the way, its last
        component included, gone through), and the entry's name."""
        head, name = path.rsplit("\\", 1)
        node, hops = self.lookup(head), 0
        while node is not None and node.kind == "dirlink" and node.target is not None and hops < 8:
            node, hops = self.lookup(node.target), hops + 1
        return node, name

    def mkdir(self, path):
        node = self.root
        for part in self.parts(path):
            node = node.children.setdefault(part.lower(), Node(part, "dir"))
        return node

    def put(self, path, kind="file", content="x", locked=False, target=None):
        parent, name = self.parent_mk(path)
        parent.children[name.lower()] = Node(name, kind, content, locked, target)

    def parent_mk(self, path):
        head, name = path.rsplit("\\", 1)
        return self.mkdir(head), name

    def exists(self, path):
        return self.lookup(path) is not None

    def listing(self, path):
        node = self.lookup(path)
        out = []

        def walk(n, prefix):
            for child in sorted(n.children.values(), key=lambda c: c.name.lower()):
                out.append(prefix + child.name + ("\\" if child.kind == "dir" else ""))
                if child.kind == "dir":
                    walk(child, prefix + child.name + "\\")

        if node is not None and node.kind == "dir":
            walk(node, "")
        return out

    def payload(self, rel, marker=True, locked=()):
        base = self.app + "\\" + rel
        self.put(base + r"\node\node.exe", locked=r"node\node.exe" in locked)
        self.put(base + r"\node_modules\gentle-pi\bin\gentle-shell.mjs",
                 locked=r"node_modules\gentle-pi\bin\gentle-shell.mjs" in locked)
        self.put(base + r"\node_modules\gentle-pi\package.json")
        self.put(base + r"\engram\engram.exe", locked=r"engram\engram.exe" in locked)
        if marker:
            self.put(base + r"\payload.json",
                     content='{\n  "node": "24.21.0",\n  "gentle-pi": "5.1.0",\n  "pi": "1.6.0",\n  "engram": "3.7.2"\n}\n')
        return base

    # -- Inno support functions
    def builtins(self):
        f = self

        def expandconstant(s):
            return s.replace("{app}", f.app).replace("{sys}", r"C:\Windows\System32")

        def findfirst(pattern, rec):
            if pattern.endswith("\\*"):
                node = f.lookup(pattern[:-2])
                if node is None or node.kind != "dir" or node.unlistable:
                    return False
                rec.pending = [Node(".", "dir"), Node("..", "dir")] + sorted(
                    node.children.values(), key=lambda c: c.name.lower())
            else:
                node = f.lookup(pattern)
                if node is None:
                    return False
                rec.pending = [node]
            return findnext(rec)

        def findnext(rec):
            if not rec.pending:
                return False
            node = rec.pending.pop(0)
            rec.name, rec.attributes = node.name, node.attributes
            return True

        def deletefile(path):
            parent, name = f.parent(path)
            node = f.lookup(path)
            if node is None or node.kind not in ("file", "filelink") or node.locked:
                return False
            del parent.children[name.lower()]
            return True

        def removedir(path):
            parent, name = f.parent(path)
            node = f.lookup(path)
            if node is None or parent is None:
                return False
            if node.kind == "dirlink" or (node.kind == "dir" and not node.children):
                del parent.children[name.lower()]
                return True
            return False

        def deltree(path, is_dir, files, subdirs):
            # Inno's DelTree: every file, then every subfolder (links and
            # junctions removed, never entered), then the folder; whatever is
            # locked stays and the folder with it.
            if name_is_dot(path):
                raise AssertionError(f"DelTree on {path}")
            node = f.lookup(path)
            if node is None:
                return False
            if node.kind != "dir":
                return removedir(path) if node.kind == "dirlink" else False
            for child in list(node.children.values()):
                sub = path + "\\" + child.name
                if child.kind == "dir":
                    if subdirs:
                        deltree(sub, True, files, subdirs)
                elif child.kind == "dirlink":
                    removedir(sub)
                elif files:
                    deletefile(sub)
            return removedir(path)

        def name_is_dot(path):
            return path.rsplit("\\", 1)[-1] in (".", "..")

        def loadstringfromfile(path, ref):
            node = f.lookup(path)
            if node is None or node.kind != "file":
                return False
            ref.set(node.content)
            return True

        def stringchangeex(ref, old, new, all_):
            s = ref.get()
            count = s.count(old)
            ref.set(s.replace(old, new) if all_ else s.replace(old, new, 1))
            return count

        def setarraylength(ref, n):
            a = ref.get()
            ref.set((a + [""] * n)[:n])

        def comparetext(a, b):
            a, b = a.lower(), b.lower()
            return 0 if a == b else (-1 if a < b else 1)

        def copy(s, i, n):
            return s[max(i, 1) - 1: max(i, 1) - 1 + max(n, 0)]

        def pos(sub, s):
            return s.find(sub) + 1

        def execute(file, params, wd, show, wait, code):
            f.execs.append((file, params))
            code.set(0)
            return True

        def msgbox(text, typ, buttons, default):
            f.messages.append(text)
            return default

        def abort():
            raise SetupAborted(f.messages[-1] if f.messages else "")

        def delete(ref, index, count):
            s = ref.get()
            ref.set(s[: index - 1] + s[index - 1 + count:])

        return {
            "expandconstant": expandconstant, "findfirst": findfirst,
            "findnext": findnext, "findclose": lambda rec: None,
            "deletefile": deletefile, "removedir": removedir, "deltree": deltree,
            "loadstringfromfile": loadstringfromfile, "stringchangeex": stringchangeex,
            "setarraylength": setarraylength, "getarraylength": len,
            "comparetext": comparetext, "copy": copy, "pos": pos, "length": len,
            "uppercase": lambda s: s.upper(), "lowercase": lambda s: s.lower(),
            "inttostr": str, "log": f.logs.append, "exec": execute,
            "suppressiblemsgbox": msgbox, "msgbox": msgbox, "abort": abort,
            "fileexists": lambda p: (f.lookup(p) or Node("", "dir")).kind == "file",
            "direxists": lambda p: (f.lookup(p) or Node("", "file")).kind == "dir",
            "regquerystringvalue": lambda root, key, name, ref: False,
            "regwriteexpandstringvalue": lambda *a: True, "delete": delete,
        }


CONSTS = {
    "true": True, "false": False, "sw_hide": 0, "ewwaituntilterminated": 1,
    "hkcu": 1, "ssinstall": 1, "sspostinstall": 2, "ssdone": 3,
    "usappmutexcheck": 0, "usuninstall": 1, "uspostuninstall": 2, "usdone": 3,
    "mbcriticalerror": 3, "mberror": 2, "mbinformation": 0, "mb_ok": 0, "idok": 1,
}


class Installer:
    """The installer's [Code], translated, running against `fake`."""

    def __init__(self, parser, fake):
        self.fake = fake
        self.F = dict(fake.builtins())
        consts = dict(CONSTS)
        consts.update(parser.consts)
        env = {"F": self.F, "C": consts, "_and": _and, "_or": _or, "_not": _not,
               "_at": _at, "Ref": Ref, "FindRec": FindRec}
        for name, source in parser.functions.items():
            exec(compile(source, f"<installer.iss:{name}>", "exec"), env)
            self.F[name] = env[name]

    def call(self, name, *args):
        return self.F[name.lower()](*args)

    def install(self):
        """Setup's order: PrepareToInstall (a message stops it there), then
        CurStepChanged(ssInstall) (Abort stops it), then [Files]. Returns
        the message that stopped it, or None when [Files] would run."""
        message = self.call("PrepareToInstall", False)
        if message:
            return message
        if "curstepchanged" in self.F:
            try:
                self.call("CurStepChanged", CONSTS["ssinstall"])
            except SetupAborted as stop:
                return str(stop) or "aborted"
        return None

    def uninstall(self):
        self.call("CurUninstallStepChanged", CONSTS["usuninstall"])


# ------------------------------------------------------------------- tests

failures = 0


def check(cond, what):
    global failures
    if cond:
        print(f"ok: {what}")
    else:
        failures += 1
        print(f"FAIL: {what}", file=sys.stderr)


def test_names(parser):
    inno = Installer(parser, FakeInno())
    for name, want in [
        ("", False), ("0", True), ("123", True), ("1a", False), (" 1", False),
        ("-1", False), ("\u0661", False),
    ]:
        check(inno.call("IsDigits", name) is want, f"IsDigits({name!r}) = {want}")
    for name, want in [
        ("shell-1.2.3", True), ("SHELL-1.2.3", True), ("shell-10.20.300", True),
        ("shell-0.0.0", True), ("shell-1.2.3.4", False), ("shell-1..3", False),
        ("shell-1.2", False), ("shell-1.2.", False), ("shell-.1.2", False),
        ("shell-1.2.3-beta.1", False), ("shell-1.2.3 ", False), ("shell-", False),
        ("shell", False), ("shell-a.b.c", False), ("shell-1.2.x", False),
        ("shell-tools", False), ("xshell-1.2.3", False), ("shell-+1.2.3", False),
        ("shell-\u0661.2.3", False), ("shell-1.2.3\\", False),
    ]:
        check(inno.call("IsVersionedShellName", name) is want,
              f"IsVersionedShellName({name!r}) = {want}")
    for name, want in [
        (".shell-staging-1", True), (".shell-staging-42", True),
        (".SHELL-STAGING-42", True), (".shell-staging-", False),
        (".shell-staging-12a", False), (".shell-staging-1 2", False),
        ("shell-staging-1", False), (".shell-staging--1", False),
        (".shell-staging-1.2", False), ("..shell-staging-1", False),
    ]:
        check(inno.call("IsStagingName", name) is want, f"IsStagingName({name!r}) = {want}")


def argv_windows(cmdline):
    """CommandLineToArgvW's rules for the arguments after the program."""
    args, cur, i, quoted, have = [], "", 0, False, False
    while i < len(cmdline):
        c = cmdline[i]
        if c == "\\":
            j = i
            while j < len(cmdline) and cmdline[j] == "\\":
                j += 1
            n = j - i
            if j < len(cmdline) and cmdline[j] == '"':
                cur += "\\" * (n // 2)
                if n % 2:
                    cur += '"'
                    j += 1
                i = j
            else:
                cur += "\\" * n
                i = j
            have = True
            continue
        if c == '"':
            quoted = not quoted
            have = True
        elif c in " \t" and not quoted:
            if have:
                args.append(cur)
            cur, have = "", False
        else:
            cur += c
            have = True
        i += 1
    if have:
        args.append(cur)
    return args


# PowerShell's single-quote characters: the ASCII apostrophe and U+2018,
# U+2019, U+201A and U+201B. Any of them opens or closes a verbatim string,
# and two in a row inside one stand for the second.
PS_QUOTES = "'\u2018\u2019\u201a\u201b"
PS_LITERAL = f"[{PS_QUOTES}]((?:[^{PS_QUOTES}]|[{PS_QUOTES}]{{2}})*)[{PS_QUOTES}]"


def ps_unquote(body):
    """A verbatim string's text from what PS_LITERAL captured."""
    out, i = "", 0
    while i < len(body):
        if body[i] in PS_QUOTES:
            out += body[i + 1]
            i += 2
        else:
            out += body[i]
            i += 1
    return out


def stop_filter(command):
    """The PowerShell command StopShellProcesses runs, read back: its root
    literal, and a predicate equivalent to its Where-Object filter."""
    m = re.match(r"\$r = " + PS_LITERAL + r"; ", command)
    assert m, command
    root = ps_unquote(m.group(1))
    rest = command[m.end():]
    m = re.fullmatch(
        r"Get-Process -ErrorAction SilentlyContinue \| Where-Object \{ \$p = \$_\.Path; \$p -and "
        r"\$p\.StartsWith\(\$r \+ '\\', \[StringComparison\]::OrdinalIgnoreCase\) -and "
        r"\$p\.Substring\(\$r\.Length \+ 1\) -match " + PS_LITERAL + r" \} \| "
        r"Stop-Process -Force -ErrorAction SilentlyContinue; Start-Sleep -Seconds 1",
        rest,
    )
    assert m, rest
    pattern = ps_unquote(m.group(1))
    prefix = (root + "\\").lower()

    def matches(image):
        # StartsWith(OrdinalIgnoreCase): plain text, no regex; -match:
        # case-insensitive, unanchored at the end.
        return bool(image) and image.lower().startswith(prefix) and bool(
            re.search(pattern, image[len(root) + 1:], re.IGNORECASE))

    return root, matches


def test_stop_filter(parser):
    for app in [
        FakeInno.APP,
        r"C:\Apps\[x] Gentle (Shell)+.^",
        r"C:\Users\O'Brien\Gentle Shell",
        "C:\\Users\\O\u2019Brien\\Gentle Shell",
        "C:\\Users\\\u2018a\u201ab\u201b\\Gentle Shell'",
        r"C:\Users\a$b\Gentle Shell",
    ]:
        fake = FakeInno(app)
        Installer(parser, fake).call("StopShellProcesses")
        check(len(fake.execs) == 1, f"{app}: StopShellProcesses runs one program")
        program, params = fake.execs[0]
        check(program == r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
              f"{app}: it runs Windows PowerShell from {{sys}}")
        argv = argv_windows(params)
        check(argv[:-1] == ["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
                            "-WindowStyle", "Hidden", "-Command"],
              f"{app}: hidden, no profile, one -Command argument")
        command = argv[-1]
        check('"' not in command, f"{app}: the command holds no double quote")
        root, matches = stop_filter(command)
        check(root == app, f"{app}: PowerShell reads the root back unchanged")
        for rel, want in [
            (r"shell\node.exe", True), (r"shell\node\node.exe", True),
            (r"SHELL\node.exe", True), (r"shell-1.2.3\x.exe", True),
            (r"shell-1.2.3\engram\engram.exe", True), (r"Shell-10.0.1\x.exe", True),
            (r"shellcheck.exe", False), (r"shell-tools\x.exe", False),
            (r"shell.exe", False), (r"shell", False), (r"shell-1.2.3.4\x.exe", False),
            (r"shell-1..3\x.exe", False), (r"shell-1.2\x.exe", False),
            (r"shell-1.2.3-beta\x.exe", False), (r".shell-staging-1\shell\node.exe", False),
            (r"gentle-shell-gpui.exe", False), (r"bin\shell\node.exe", False),
        ]:
            check(matches(app + "\\" + rel) is want, f"{app}: {rel} stopped = {want}")
        check(not matches(app + r"2\shell\node.exe"), f"{app}: a sibling folder {app}2 is left alone")
        check(not matches(app + "shell\\node.exe"), f"{app}: {app}shell (no separator) is left alone")
        check(not matches(""), f"{app}: a process without a path is left alone")
        check(not matches(r"D:\other\shell\node.exe"), f"{app}: other folders are left alone")


def fresh(parser):
    fake = FakeInno()
    return fake, Installer(parser, fake)


def logged(fake, path, reason):
    """The log lines about path that give reason (a stable fragment of the
    installer's message)."""
    return [l for l in fake.logs if l.startswith(path) and reason in l]


NOT_FOLDER = "kept, not a folder"
NOT_PAYLOAD = "kept, no payload.json, node\\node.exe or node_modules\\gentle-pi\\package.json"
NOT_NAMED = "kept, not named shell-<X.Y.Z>"
NOT_STAGING = "kept, it holds something an update does not unpack"
FOREIGN = "kept, not a folder with payload.json"
CUT_SHORT = "removal cut short (a file in it is in use)"


def test_install(parser):
    app = FakeInno.APP

    # A clean upgrade: the payloads and an update's staging folder go; what
    # only resembles them stays.
    fake, inno = fresh(parser)
    fake.put(app + r"\gentle-shell-gpui.exe")
    fake.payload("shell")
    fake.payload("shell-1.2.3")
    fake.payload("shell-1.2.4", marker=False)
    fake.put(app + r"\.shell-staging-7\gentle-shell-gpui.exe")
    fake.put(app + r"\shellcheck.exe")
    fake.put(app + r"\shell-tools\x.exe")
    fake.payload("shell-1.2.3.4")
    fake.payload("shell-1..3")
    fake.put(app + r"\shell-9.9.9", kind="dirlink")
    fake.put(app + r"\shell-9.9.8", kind="file")
    fake.put(app + r"\shell-9.9.7\notes.txt")
    stopped = inno.install()
    check(stopped is None, "a clean upgrade goes on to [Files]")
    check(not fake.exists(app + r"\shell"), "install: shell\\ is removed before [Files]")
    check(not fake.exists(app + r"\shell-1.2.3"), "install: shell-1.2.3\\ is removed")
    check(not fake.exists(app + r"\shell-1.2.4"),
          "install: shell-1.2.4\\ without payload.json but with node\\ is removed")
    check(not fake.exists(app + r"\.shell-staging-7"), "install: .shell-staging-7\\ is removed")
    for kept in ["gentle-shell-gpui.exe", "shellcheck.exe", "shell-tools", "shell-1.2.3.4",
                 "shell-1..3", "shell-9.9.9", "shell-9.9.8", "shell-9.9.7"]:
        check(fake.exists(app + "\\" + kept), f"install: {kept} stays")
    for kept, reason in [("shell-1.2.3.4", NOT_NAMED), ("shell-1..3", NOT_NAMED),
                         ("shell-9.9.9", NOT_FOLDER), ("shell-9.9.8", NOT_FOLDER),
                         ("shell-9.9.7", NOT_PAYLOAD)]:
        check(logged(fake, app + "\\" + kept + ":", reason),
              f"install: keeping {kept} is logged with its reason ({reason})")

    # R1-001: a file still in use cuts the removal short. The folder keeps
    # its marker, nothing in it can start, the install stops before [Files]
    # instead of merging into it, and the next run (once the file is free)
    # removes it.
    fake, inno = fresh(parser)
    fake.payload("shell", locked=[r"engram\engram.exe"])
    stopped = inno.install()
    check(stopped is not None, "a shell\\ that can't be removed stops the install before [Files]")
    check(stopped is not None and app + r"\shell" in stopped,
          "the message names the folder")
    check(fake.exists(app + r"\shell\payload.json"), "the folder cut short keeps payload.json")
    check(not fake.exists(app + r"\shell\node_modules\gentle-pi\bin\gentle-shell.mjs"),
          "the folder cut short has no launcher left (nothing starts it)")
    fake.lookup(app + r"\shell\engram\engram.exe").locked = False
    check(Installer(parser, fake).install() is None, "the next install, the file free, goes on")
    check(not fake.exists(app + r"\shell"), "and removes what the first one left")

    # A locked Node: same.
    fake, inno = fresh(parser)
    fake.payload("shell", locked=[r"node\node.exe"])
    check(inno.install() is not None, "a locked node.exe stops the install before [Files]")
    check(fake.exists(app + r"\shell\payload.json"), "and its folder keeps payload.json")

    # CodeRabbit r2: a launcher that can't be deleted (locked, like Node)
    # stops the removal before anything else goes. Node, the launcher and
    # the marker would still make a payload the app starts
    # (crates/pi-rpc/src/embedded.rs), with the rest of it gone.
    fake, inno = fresh(parser)
    fake.payload("shell", locked=[r"node\node.exe", r"node_modules\gentle-pi\bin\gentle-shell.mjs"])
    check(inno.install() is not None, "a locked launcher stops the install before [Files]")
    for kept in (r"payload.json", r"node_modules\gentle-pi\package.json", r"engram\engram.exe"):
        check(fake.exists(app + r"\shell" + "\\" + kept),
              f"a locked launcher: {kept} is left, the payload whole")
    fake.lookup(app + r"\shell\node\node.exe").locked = False
    fake.lookup(app + r"\shell\node_modules\gentle-pi\bin\gentle-shell.mjs").locked = False
    check(Installer(parser, fake).install() is None, "the next install, the files free, goes on")
    check(not fake.exists(app + r"\shell"), "and removes the payload")

    # A folder named shell that is not a payload (the user's, in a folder
    # they share): never deleted, never merged into.
    fake, inno = fresh(parser)
    fake.put(app + r"\shell\mine.txt", content="user data")
    stopped = inno.install()
    check(stopped is not None, "a user's own shell\\ stops the install")
    check(fake.exists(app + r"\shell\mine.txt"), "and is left untouched")
    check(logged(fake, app + r"\shell:", FOREIGN), "keeping it is logged with its reason")
    fake, inno = fresh(parser)
    fake.put(app + r"\shell", kind="dirlink")
    check(inno.install() is not None and fake.exists(app + r"\shell"),
          "a shell junction stops the install and stays")

    # A payload.json that is not the payload's (no gentle-pi) does not make
    # a folder removable.
    fake, inno = fresh(parser)
    fake.put(app + r"\shell-1.0.0\payload.json", content='{"name": "other"}')
    fake.put(app + r"\shell-1.0.0\data.txt")
    check(inno.install() is None, "an unrelated shell-1.0.0\\ doesn't stop the install")
    check(fake.exists(app + r"\shell-1.0.0\data.txt"), "and stays")

    # R1-001/R3-002 of T8b: only payload.json naming gentle-pi, a real
    # node\node.exe or a real node_modules\gentle-pi\package.json makes a
    # folder a payload. A shell\ holding just a node\ or a gentle-pi\ folder
    # of something else (a user's, in a folder they picked and share) stays.
    fake, inno = fresh(parser)
    fake.put(app + r"\shell\node\mine.txt", content="user data")
    stopped = inno.install()
    check(stopped is not None, "a user's shell\\node\\ stops the install")
    check(fake.exists(app + r"\shell\node\mine.txt"), "and its node\\ is left untouched")
    check(logged(fake, app + r"\shell:", FOREIGN), "keeping it is logged with its reason")
    fake, inno = fresh(parser)
    fake.put(app + r"\shell-1.0.1\node\mine.txt")
    fake.put(app + r"\shell-1.0.2\node_modules\gentle-pi\README.md")
    fake.mkdir(app + r"\shell-1.0.3\node\node.exe")
    fake.put(app + r"\shell-1.0.4\node\node.exe", kind="filelink")
    fake.mkdir(app + r"\shell-1.0.5\node_modules\gentle-pi\package.json")
    fake.put(app + r"\shell-1.0.6\node_modules\gentle-pi\package.json")
    fake.put(app + r"\shell-1.0.6\node_modules\gentle-pi\lib\x.js")
    fake.put(app + r"\shell-1.0.7\node\node.exe")
    check(inno.install() is None, "folders that only resemble a payload don't stop the install")
    for kept, why in [("shell-1.0.1", "a node\\ without node.exe"),
                      ("shell-1.0.2", "a gentle-pi\\ without package.json"),
                      ("shell-1.0.3", "a node.exe that is a folder"),
                      ("shell-1.0.4", "a node.exe that is a link"),
                      ("shell-1.0.5", "a package.json that is a folder")]:
        check(fake.exists(app + "\\" + kept), f"install: {kept} ({why}) stays")
        check(logged(fake, app + "\\" + kept + ":", NOT_PAYLOAD),
              f"install: keeping {kept} is logged with its reason")
    check(not fake.exists(app + r"\shell-1.0.6"),
          "install: a removal cut short after node\\ and payload.json (gentle-pi's package.json left) is removed")
    check(not fake.exists(app + r"\shell-1.0.7"),
          "install: a removal cut short with only node\\node.exe left is removed")

    # A junction on the way to a payload's files is gone through by
    # Windows: neither recognizing a payload nor deleting its launcher may
    # go through one into another folder (another installation's files).
    others = r"C:\Users\ana\Other"

    def other_install(name):
        base = others + "\\" + name
        fake.put(base + r"\node\node.exe")
        fake.put(base + r"\node_modules\gentle-pi\bin\gentle-shell.mjs")
        fake.put(base + r"\node_modules\gentle-pi\package.json")
        return base

    fake, inno = fresh(parser)
    marker = '{"node": "24.21.0", "gentle-pi": "5.1.0", "pi": "1.6.0", "engram": "3.7.2"}'
    # Payloads (marked) whose node_modules\ or gentle-pi\bin\ is a junction.
    fake.put(app + r"\shell-1.3.0\payload.json", content=marker)
    fake.put(app + r"\shell-1.3.0\node_modules", kind="dirlink",
             target=other_install("a") + r"\node_modules")
    fake.payload("shell-1.3.4")
    fake.lookup(app + r"\shell-1.3.4\node_modules\gentle-pi").children.pop("bin")
    fake.put(app + r"\shell-1.3.4\node_modules\gentle-pi\bin", kind="dirlink",
             target=other_install("e") + r"\node_modules\gentle-pi\bin")
    # Not payloads: their only likeness is reached through a junction.
    fake.put(app + r"\shell-1.3.1\node", kind="dirlink", target=other_install("b") + r"\node")
    fake.put(app + r"\shell-1.3.2\node_modules", kind="dirlink",
             target=other_install("c") + r"\node_modules")
    fake.put(app + r"\shell-1.3.3\node_modules\gentle-pi", kind="dirlink",
             target=other_install("d") + r"\node_modules\gentle-pi")
    check(inno.install() is None, "junctions inside shell-* folders don't stop the install")
    for name in "abcde":
        for rel in (r"node\node.exe", r"node_modules\gentle-pi\bin\gentle-shell.mjs",
                    r"node_modules\gentle-pi\package.json"):
            check(fake.exists(others + "\\" + name + "\\" + rel),
                  f"install: {others}\\{name}\\{rel}, behind a junction, is untouched")
    for gone in ("shell-1.3.0", "shell-1.3.4"):
        check(not fake.exists(app + "\\" + gone),
              f"install: {gone}\\ (marked) is removed, its junction removed, not followed")
    for kept in ("shell-1.3.1", "shell-1.3.2", "shell-1.3.3"):
        check(fake.exists(app + "\\" + kept),
              f"install: {kept}\\, a payload only through a junction, stays")
        check(logged(fake, app + "\\" + kept + ":", NOT_PAYLOAD),
              f"install: keeping {kept} is logged with its reason")

    # R3-001 of T8b: PrepareToInstall deletes nothing. Setup may still stop
    # after it (Cancel on its in-use page, a later failure) and Inno can't
    # restore what [Code] deleted, so the previous payloads stay until
    # CurStepChanged(ssInstall).
    fake, inno = fresh(parser)
    fake.put(app + r"\gentle-shell-gpui.exe")
    fake.put(app + r"\gentle-shell-server.exe")
    fake.payload("shell")
    fake.payload("shell-1.2.3")
    fake.payload("shell-1.2.4", marker=False)
    fake.put(app + r"\.shell-staging-7\gentle-shell-gpui.exe")
    before = fake.listing(app)
    message = inno.call("PrepareToInstall", False)
    check(message == "", "PrepareToInstall lets a clean upgrade go on")
    check(fake.listing(app) == before,
          "cancelled after PrepareToInstall: every payload and staging folder is still whole")
    check(any(p.endswith("gentle-shell-server.exe") and a == "stop" for p, a in fake.execs),
          "PrepareToInstall stops the server")
    check(any(p.endswith("powershell.exe") for p, _ in fake.execs),
          "PrepareToInstall stops what runs from the payloads")
    fake, inno = fresh(parser)
    fake.put(app + r"\shell\mine.txt", content="user data")
    fake.payload("shell-1.2.3")
    before = fake.listing(app)
    message = inno.call("PrepareToInstall", False)
    check(message != "" and app + r"\shell" in message,
          "PrepareToInstall stops on a shell\\ this Setup can't replace, naming it")
    check(fake.listing(app) == before, "and has deleted nothing")
    fake, inno = fresh(parser)
    fake.put(app + r"\shell", kind="dirlink")
    check(inno.call("PrepareToInstall", False) != "", "PrepareToInstall stops on a shell junction")

    # `.` and `..` are never deleted (FindFirst lists them).
    fake, inno = fresh(parser)
    fake.put(app + r"\gentle-shell-gpui.exe")
    fake.payload("shell")
    inno.install()
    check(fake.exists(app + r"\gentle-shell-gpui.exe") and fake.exists(app),
          "nothing outside the payloads goes")


def test_uninstall(parser):
    app = FakeInno.APP
    fake, inno = fresh(parser)
    fake.put(app + r"\gentle-shell-gpui.exe")
    fake.payload("shell")
    fake.payload("shell-2.0.0")
    # R3-002: interrupted staging folders, from empty to a half-written
    # release, and a payload a previous removal cut short.
    fake.mkdir(app + r"\.shell-staging-11")
    fake.put(app + r"\.shell-staging-12\gentle-shell-server.exe")
    fake.put(app + r"\.shell-staging-13\shell\node\node.exe")
    fake.put(app + r"\.shell-staging-14\gentle-shell-gpui.exe")
    fake.put(app + r"\.shell-staging-14\gentle-shell-server.exe")
    fake.payload(r".shell-staging-14\shell")
    fake.put(app + r"\shell-2.0.1\payload.json",
             content='{"node": "24.21.0", "gentle-pi": "5.1.0", "pi": "1.6.0", "engram": "3.7.2"}')
    fake.put(app + r"\shell-2.0.1\engram\engram.exe")
    # What stays: odd names, a staging folder holding something an update
    # never unpacks, links.
    fake.put(app + r"\.shell-staging-12a\gentle-shell-gpui.exe")
    fake.put(app + r"\.shell-staging-\gentle-shell-gpui.exe")
    fake.put(app + r"\.shell-staging-15\gentle-shell-gpui.exe")
    fake.put(app + r"\.shell-staging-15\mine.txt")
    fake.put(app + r"\.shell-staging-16", kind="dirlink")
    fake.put(app + r"\.shell-staging-17\shell", kind="dirlink")
    fake.put(app + r"\shell-3.0.0\mine.txt")
    # R1-002/R3-003 of T8b: a staging folder's shell\ must be a payload (or
    # empty: an unpack cut short before it wrote anything there).
    fake.mkdir(app + r"\.shell-staging-18\shell")
    fake.put(app + r"\.shell-staging-18\gentle-shell-gpui.exe")
    fake.put(app + r"\.shell-staging-19\shell\mine.txt", content="user data")
    fake.put(app + r"\.shell-staging-20\shell\node\mine.txt", content="user data")
    fake.put(app + r"\.shell-staging-21\gentle-shell-gpui.exe")
    fake.put(app + r"\.shell-staging-21\shell\docs\notes.txt")
    fake.put(app + r"\.shell-staging-22\shell\node_modules\gentle-pi\package.json")
    # R3-002 of review-98418b4e2bbd22d1: an unpack cut short half way
    # through shell\ (the zip holds the app and the server before it, so
    # both are there): every entry of that shell\ is one a payload has at
    # its top, of its kind (node\, node_modules\, engram\ folders;
    # package.json, package-lock.json, payload.json files).
    for n in (23, 24):
        fake.put(app + rf"\.shell-staging-{n}\gentle-shell-gpui.exe")
        fake.put(app + rf"\.shell-staging-{n}\gentle-shell-server.exe")
    fake.put(app + r"\.shell-staging-23\shell\engram\engram.exe")
    fake.put(app + r"\.shell-staging-23\shell\node\corepack.cmd")
    fake.put(app + r"\.shell-staging-24\shell\package.json")
    fake.put(app + r"\.shell-staging-24\shell\package-lock.json")
    fake.put(app + r"\.shell-staging-24\shell\node_modules\npm\package.json")
    fake.put(app + r"\.shell-staging-24\shell\node_modules\npm\index.js")
    # Not one: something a payload never has at its top, a kind it never
    # has there (a link, a folder named like its files), only one of the
    # two programs, or a shell\ it can't list (R1-001: IsEmptyDir and
    # IsStaging fail closed).
    for n in (25, 26, 27, 28, 29, 30):
        fake.put(app + rf"\.shell-staging-{n}\gentle-shell-server.exe")
        if n != 27:
            fake.put(app + rf"\.shell-staging-{n}\gentle-shell-gpui.exe")
    fake.put(app + r"\.shell-staging-25\shell\node\mine.txt", content="user data")
    fake.put(app + r"\.shell-staging-25\shell\notes\todo.txt", content="user data")
    fake.put(app + r"\.shell-staging-26\shell\node", kind="dirlink")
    fake.put(app + r"\.shell-staging-27\shell\engram\engram.exe")
    fake.put(app + r"\.shell-staging-28\shell\mine.txt", content="user data")
    fake.lookup(app + r"\.shell-staging-28\shell").unlistable = True
    fake.put(app + r"\.shell-staging-29\shell\payload.json\mine.txt", content="user data")
    fake.put(app + r"\.shell-staging-30\mine.txt", content="user data")
    fake.lookup(app + r"\.shell-staging-30").unlistable = True
    # R3-006 of review-0abead7432c9bb68: under a name a payload has, what an
    # unpack cut short leaves must look like the payload too: node\ only
    # Node's own files and its node_modules\ (npm, corepack), engram\ only
    # engram.exe, node_modules\ only packages (below) and npm's
    # .package-lock.json.
    for n in range(31, 37):
        fake.put(app + rf"\.shell-staging-{n}\gentle-shell-gpui.exe")
        fake.put(app + rf"\.shell-staging-{n}\gentle-shell-server.exe")
    fake.put(app + r"\.shell-staging-31\shell\node\mine.txt", content="user data")
    fake.put(app + r"\.shell-staging-32\shell\engram\mine.txt", content="user data")
    fake.put(app + r"\.shell-staging-33\shell\node_modules\notes.txt", content="user data")
    fake.put(app + r"\.shell-staging-34\shell\node\node_modules\mine\x.js", content="user data")
    fake.put(app + r"\.shell-staging-35\shell\node\npm.cmd", kind="filelink")
    fake.put(app + r"\.shell-staging-36\shell\node\npm.cmd")
    fake.put(app + r"\.shell-staging-36\shell\node\LICENSE")
    fake.put(app + r"\.shell-staging-36\shell\node\node_modules\npm\index.js")
    fake.put(app + r"\.shell-staging-36\shell\node_modules\.package-lock.json")
    fake.put(app + r"\.shell-staging-36\shell\node_modules\@scope\pkg\package.json")
    fake.put(app + r"\.shell-staging-36\shell\node_modules\@scope\pkg\index.js")
    fake.mkdir(app + r"\.shell-staging-36\shell\engram")
    # R3-002 of review-db9350f4dcab4e0e: a folder under node_modules\ must
    # itself look like a package (a real package.json), a scope of them
    # (@name\) or npm's .bin\ of real files: a folder of the user's there
    # keeps the staging folder (neither has gentle-pi's package.json, which
    # alone makes shell\ a payload removed whole).
    for n in (37, 38):
        fake.put(app + rf"\.shell-staging-{n}\gentle-shell-gpui.exe")
        fake.put(app + rf"\.shell-staging-{n}\gentle-shell-server.exe")
    fake.put(app + r"\.shell-staging-37\shell\node_modules\undici\package.json")
    fake.put(app + r"\.shell-staging-37\shell\node_modules\mine\notes.txt", content="user data")
    fake.put(app + r"\.shell-staging-38\shell\node_modules\undici\package.json")
    fake.put(app + r"\.shell-staging-38\shell\node_modules\undici\index.js")
    fake.put(app + r"\.shell-staging-38\shell\node_modules\@scope\pkg\package.json")
    fake.put(app + r"\.shell-staging-38\shell\node_modules\.bin\pi.cmd")
    fake.put(app + r"\.shell-staging-38\shell\node_modules\.package-lock.json")
    inno.uninstall()
    for gone in ["shell", "shell-2.0.0", ".shell-staging-11", ".shell-staging-12",
                 ".shell-staging-13", ".shell-staging-14", "shell-2.0.1",
                 ".shell-staging-18", ".shell-staging-22", ".shell-staging-23",
                 ".shell-staging-24", ".shell-staging-36", ".shell-staging-38"]:
        check(not fake.exists(app + "\\" + gone), f"uninstall: {gone} is removed")
    for kept in [".shell-staging-12a", ".shell-staging-", ".shell-staging-15",
                 ".shell-staging-16", ".shell-staging-17", "shell-3.0.0",
                 ".shell-staging-19", ".shell-staging-20", ".shell-staging-21",
                 ".shell-staging-25", ".shell-staging-26", ".shell-staging-27",
                 ".shell-staging-28", ".shell-staging-29", ".shell-staging-30",
                 ".shell-staging-31", ".shell-staging-32", ".shell-staging-33",
                 ".shell-staging-34", ".shell-staging-35", ".shell-staging-37"]:
        check(fake.exists(app + "\\" + kept), f"uninstall: {kept} stays")
        reason = {".shell-staging-12a": NOT_NAMED, ".shell-staging-": NOT_NAMED,
                  ".shell-staging-16": NOT_FOLDER, "shell-3.0.0": NOT_PAYLOAD}.get(kept, NOT_STAGING)
        check(logged(fake, app + "\\" + kept + ":", reason),
              f"uninstall: keeping {kept} is logged with its reason ({reason})")
    check(fake.exists(app + r"\.shell-staging-19\shell\mine.txt")
          and fake.exists(app + r"\.shell-staging-20\shell\node\mine.txt")
          and fake.exists(app + r"\.shell-staging-21\shell\docs\notes.txt")
          and fake.exists(app + r"\.shell-staging-25\shell\node\mine.txt")
          and fake.exists(app + r"\.shell-staging-28\shell\mine.txt")
          and fake.exists(app + r"\.shell-staging-29\shell\payload.json\mine.txt")
          and fake.exists(app + r"\.shell-staging-30\mine.txt")
          and fake.exists(app + r"\.shell-staging-31\shell\node\mine.txt")
          and fake.exists(app + r"\.shell-staging-32\shell\engram\mine.txt")
          and fake.exists(app + r"\.shell-staging-33\shell\node_modules\notes.txt")
          and fake.exists(app + r"\.shell-staging-34\shell\node\node_modules\mine\x.js")
          and fake.exists(app + r"\.shell-staging-37\shell\node_modules\mine\notes.txt"),
          "uninstall: what a kept staging folder's shell\\ holds is untouched")
    check(fake.exists(app + r"\gentle-shell-gpui.exe"), "uninstall: the app's exe is Inno's to remove")

    # A removal cut short on uninstall is logged and leaves a recognizable
    # folder.
    fake, inno = fresh(parser)
    fake.payload("shell-2.0.0", locked=[r"engram\engram.exe"])
    inno.uninstall()
    check(fake.exists(app + r"\shell-2.0.0\payload.json"),
          "uninstall cut short: the folder keeps payload.json")
    check(logged(fake, app + r"\shell-2.0.0:", CUT_SHORT), "uninstall cut short: it is logged with its reason")


def main():
    iss = sys.argv[1] if len(sys.argv) > 1 else str(Path(__file__).with_name("installer.iss"))
    parser = load_code(iss)
    print(f"# {iss}: {len(parser.functions)} routines translated")
    for test in (test_names, test_stop_filter, test_install, test_uninstall):
        try:
            test(parser)
        except Exception as error:  # a routine the old code lacks, a crash
            global failures
            failures += 1
            print(f"FAIL: {test.__name__} raised {type(error).__name__}: {error}", file=sys.stderr)
    if failures:
        print(f"{failures} failed", file=sys.stderr)
        sys.exit(1)
    print("all passed")


if __name__ == "__main__":
    main()
