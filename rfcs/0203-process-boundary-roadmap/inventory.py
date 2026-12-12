"""List every message of `crates/protocol` and the fields whose size the type does not bound.

Run as: python3 -I inventory.py <repo> > messages.md
Reads the Rust sources as text (no build): every `pub enum`/`pub struct`,
its variants and fields, then follows field types through the crate.
"""
import glob
import os
import re
import sys

REPO = sys.argv[1]
ROOTS = ["RendererMsg", "RendererHostMsg", "CompositorMsg", "CompositorFrameSinkMsg", "VizMsg", "DisplayMsg"]
UNBOUNDED = {"String": "字串", "Vec": "陣列", "BigBuffer": "BigBuffer", "RelayBuffer": "RelayBuffer", "SharedBuffer": "SharedBuffer",
             "Bytes": "Bytes", "HashMap": "表", "BTreeMap": "表", "HashSet": "集合", "BTreeSet": "集合", "Url": "URL", "PathBuf": "路徑",
             "Consumer": "data pipe", "Producer": "data pipe", "Value": "JSON", "Lane": "通道", "File": "檔案", "OwnedFd": "檔案"}
FIXED = {"u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "isize", "f32", "f64", "bool", "char", "Option", "Box", "Arc", "Rc",
         "Duration", "Instant", "SystemTime", "NonZeroU32", "NonZeroU64", "NonZeroUsize", "PhantomData", "Self"}


def strip(text):
    text = re.sub(r"/\*.*?\*/", "", text, flags=re.S)
    text = re.sub(r"//[^\n]*", "", text)
    return text.split("#[cfg(test)]\nmod ")[0]


def block(text, start):
    depth, i = 1, start
    while depth and i < len(text):
        depth += (text[i] == "{") - (text[i] == "}")
        i += 1
    return text[start:i - 1], i


def split_top(body, sep=","):
    out, depth, cur = [], 0, ""
    for ch in body:
        if ch in "<({[":
            depth += 1
        elif ch in ">)}]":
            depth -= 1
        if ch == sep and depth == 0:
            out.append(cur)
            cur = ""
        else:
            cur += ch
    if cur.strip():
        out.append(cur)
    return [re.sub(r"#\[[^\]]*\]", "", part).strip() for part in out if part.strip()]


def fields(body):
    out = []
    for part in split_top(body):
        part = re.sub(r"^pub(\([^)]*\))?\s+", "", part)
        if ":" in part:
            name, kind = part.split(":", 1)
            out.append((name.strip(), " ".join(kind.split())))
    return out


types, where = {}, {}
for path in sorted(glob.glob(os.path.join(REPO, "crates/protocol/src/**/*.rs"), recursive=True)):
    text = strip(open(path, encoding="utf-8").read())
    for m in re.finditer(r"pub (enum|struct) (\w+)(?:<[^>{]*>)?\s*(\{|\(|;)", text):
        kind, name, opener = m.groups()
        where[name] = os.path.basename(path)
        if kind == "struct":
            if opener == "{":
                body, _ = block(text, m.end())
                types[name] = ("struct", fields(body))
            elif opener == "(":
                end = text.index(")", m.end())
                types[name] = ("struct", [(str(i), re.sub(r"^pub(\([^)]*\))?\s+", "", t)) for i, t in enumerate(split_top(text[m.end():end]))])
            else:
                types[name] = ("struct", [])
        else:
            body, _ = block(text, m.end())
            variants = []
            for part in split_top(body):
                vm = re.match(r"(\w+)\s*(\{|\()?", part)
                if not vm:
                    continue
                if vm.group(2) == "{":
                    variants.append((vm.group(1), fields(part[part.index("{") + 1:part.rindex("}")])))
                elif vm.group(2) == "(":
                    inner = part[part.index("(") + 1:part.rindex(")")]
                    variants.append((vm.group(1), [(str(i), " ".join(t.split())) for i, t in enumerate(split_top(inner))]))
                else:
                    variants.append((vm.group(1), []))
            types[name] = ("enum", variants)


def leaves(kind, path, seen, out, depth=0):
    """Collect (path, what) for every part of `kind` the type does not bound."""
    names = re.findall(r"[A-Za-z_]\w*", kind)
    arrays = re.search(r";\s*(\w+)\s*\]", kind)
    for name in names:
        if name in UNBOUNDED:
            inner = kind.split(name, 1)[1]
            out.append((path, UNBOUNDED[name] + ("（" + " ".join(inner.strip("<> ").split())[:40] + "）" if name == "Vec" and inner else "")))
        elif name in types and name not in seen and depth < 7:
            shape, body = types[name]
            if shape == "struct":
                for field, sub in body:
                    leaves(sub, f"{path}.{field}" if path else field, seen | {name}, out, depth + 1)
            else:
                for variant, body2 in body:
                    for field, sub in body2:
                        leaves(sub, f"{path}:{variant}.{field}", seen | {name}, out, depth + 1)
        elif name not in FIXED and name not in types and name[0].isupper() and name not in ("Vec",) and not arrays:
            EXTERNAL.add(name)


EXTERNAL = set()
print("| 訊息 | 欄位數 | 型別上沒有上限的欄位（路徑：種類） |")
print("| --- | --- | --- |")
totals = {}
for root in ROOTS:
    shape, variants = types[root]
    totals[root] = [0, 0]
    for variant, body in variants:
        nested = [t for _, t in body for n in re.findall(r"[A-Za-z_]\w*", t) if n in types and types[n][0] == "enum" and re.search(r"(Msg|Request|Event|Command|Reply)$", n)]
        expand = []
        for _, t in body:
            for n in re.findall(r"[A-Za-z_]\w*", t):
                if n in types and types[n][0] == "enum" and re.search(r"(Msg|Request|Event|Command|Reply|Response)$", n) and len(types[n][1]) >= 3:
                    expand.append(n)
        rows = [(f"`{root}::{variant}`", body)]
        for n in dict.fromkeys(expand):
            rows += [(f"`{root}::{variant}` → `{n}::{v}`", b) for v, b in types[n][1]]
        for label, fs in rows:
            out = []
            for field, kind in fs:
                if any(n in dict.fromkeys(expand) for n in re.findall(r"[A-Za-z_]\w*", kind)) and label.count("→") == 0 and len(rows) > 1:
                    continue
                leaves(kind, field, frozenset(), out)
            uniq = list(dict.fromkeys(out))
            shown = "；".join(f"`{p}`：{w}" for p, w in uniq[:8]) + (f"；…另 {len(uniq) - 8} 個" if len(uniq) > 8 else "")
            totals[root][0] += 1
            totals[root][1] += bool(uniq)
            print(f"| {label} | {len(fs)} | {shown or '—'} |")
print()
for root, (n, open_) in totals.items():
    print(f"- `{root}`（`{where[root]}`）：{n} 種，其中 {open_} 種有型別上沒有上限的欄位")
print(f"- 總計 {sum(v[0] for v in totals.values())} 種，{sum(v[1] for v in totals.values())} 種有型別上沒有上限的欄位")
print("- 沒有展開的外部型別：" + "、".join(f"`{n}`" for n in sorted(EXTERNAL)))
