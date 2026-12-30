#!/usr/bin/env python3
"""Собрать локальный снимок константных объявлений из релизных исходников Java."""

import argparse
from collections import defaultdict
import hashlib
import json
from pathlib import Path
import re
import textwrap

MAX_FILES = 6000
MAX_FILE_BYTES = 512 * 1024
MAX_INPUT_BYTES = 32 * 1024 * 1024
MAX_PATTERN_BYTES = 1024
MAX_TEXT = 512
MAX_ARGS = 128
MAX_PACK_BYTES = 4 * 1024 * 1024

KINDS = {
    "registerEvent": ("events", 3),
    "registerStructure": ("structures", 1),
    "registerSection": ("sections", 1),
    "registerEffect": ("effects", 1),
    "registerCondition": ("conditions", 1),
    "registerExpression": ("expressions", 3),
}

KEYS = {kind.removesuffix("s").upper(): kind for kind, _ in KINDS.values()}
TOKEN = re.compile(
    r'\s+|//[^\n]*|/\*.*?\*/|"""(?:\\.|(?!"{3}).)*"""'
    r'|"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])*\'|[A-Za-z_$][\w$]*|.',
    re.DOTALL,
)
ESCAPES = {"b": "\b", "t": "\t", "n": "\n", "f": "\f", "r": "\r", "s": " ",
           "'": "'", '"': '"', "\\": "\\", "\n": ""}
STRING_ESCAPE = re.compile(r"\\(?:u+[0-9a-fA-F]{4}|[0-3][0-7]{1,2}|[0-7]{1,2}|.)", re.DOTALL)
DOC_ANNOTATIONS = {
    "Name": "name",
    "Description": "description",
    "Since": "since",
    "Examples": "examples",
    "Example": "examples",
    "RequiredPlugins": "requirements",
}


def tokens(source):
    return [t for t in TOKEN.findall(source)
            if not t.isspace() and not t.startswith(("//", "/*"))]


def java_literal(token):
    if not token.startswith('"') or not token.endswith('"'):
        return None
    if token.startswith('"""') and token.endswith('"""'):
        value = textwrap.dedent(token[3:-3].removeprefix("\n"))
    else:
        value = token[1:-1]

    def unescape(match):
        seq = match.group(0)[1:]
        if seq.startswith("u") and len(seq) > 4:
            return chr(int(seq.lstrip("u"), 16))
        if all(d in "01234567" for d in seq):
            return chr(int(seq, 8))
        return ESCAPES.get(seq, match.group(0))

    value = STRING_ESCAPE.sub(unescape, value)
    try:
        # Java хранит экранированные дополнительные символы парами UTF-16.
        return value.encode("utf-16-le", "surrogatepass").decode("utf-16-le")
    except UnicodeError:
        return None


def matching_groups(ts):
    opened = []
    matches = {}
    for i, t in enumerate(ts):
        if t in ("(", "[", "{"):
            opened.append((t, i))
        elif t in (")", "]", "}"):
            if not opened or opened[-1][0] != {")": "(", "]": "[", "}": "{"}[t]:
                return {}
            _, start = opened.pop()
            matches[start] = i
    return matches if not opened else {}


def arguments(ts, groups, begin):
    end = groups.get(begin)
    if end is None:
        return None
    args = []
    index = start = begin + 1
    while index < end:
        t = ts[index]
        if index in groups:
            index = groups[index] + 1
            continue
        if t == ",":
            args.append(ts[start:index])
            start = index + 1
            if len(args) > MAX_ARGS:
                return None
        index += 1
    if start < end:
        args.append(ts[start:end])
    return args


def strings(arg):
    if not arg:
        return None
    if arg[0] == "value" and arg[1:2] == ["="]:
        return strings(arg[2:])
    if len(arg) == 1:
        value = java_literal(arg[0])
        return None if value is None else [value]
    if arg[:5] == ["new", "String", "[", "]", "{"]:
        arg = arg[4:]
    if arg[0] == "{" and arg[-1] == "}":
        values = []
        index = 1
        while index < len(arg) - 1:
            value = java_literal(arg[index])
            if value is None:
                return None
            values.append(value)
            index += 1
            if index < len(arg) - 1:
                if arg[index] != ",":
                    return None
                index += 1
        return values
    if arg[1::2] == ["+"] * (len(arg) // 2):
        values = [java_literal(t) for t in arg[::2]]
        if all(value is not None for value in values):
            return ["".join(values)]
    return None


def clean_text(value, byte_limit):
    value = "".join(c for c in value.strip() if ord(c) >= 32 or c in "\n\t")
    return value.encode("utf-8")[:byte_limit].decode("utf-8", "ignore")


def class_docs(ts, groups):
    value = defaultdict(list)
    end = len(ts)
    for i, token in enumerate(ts):
        if token in ("class", "record", "interface", "enum") and (i == 0 or ts[i - 1] != "."):
            end = i
            break
    for i in range(end):
        if ts[i] != "@" or i + 2 >= end or ts[i + 2] != "(":
            continue
        attr = DOC_ANNOTATIONS.get(ts[i + 1])
        if attr is None:
            continue
        args = arguments(ts, groups, i + 2)
        if not args:
            continue
        found = strings(args[0])
        if found is not None:
            value[attr].extend(found)
    return value


def pattern_list(args, tables=None):
    result = []
    for arg in args:
        items = strings(arg)
        if items is None and tables and len(arg) == 5 and arg[1:] == [".", "getPatterns", "(", ")"]:
            items = tables.get(arg[0])
        if items is None:
            return []
        for pattern in items:
            if pattern.strip() and len(pattern.encode("utf-8")) <= MAX_PATTERN_BYTES:
                result.append(pattern.strip())
    return result


def supports_paired_patterns(root):
    path = root / "ch/njol/skript/util/Patterns.java"
    if not path.is_file() or path.is_symlink() or path.stat().st_size > MAX_FILE_BYTES:
        return False
    source = " ".join(tokens(path.read_text(encoding="utf-8")))
    return (
        "patterns [ i ] = ( String ) info [ i ] [ 0 ]" in source
        and "getPatterns ( ) { return patterns ; }" in source
    )


def paired_pattern_tables(ts, groups):
    tables = {}
    assigned = defaultdict(int)
    for i, t in enumerate(ts):
        if i >= 1 and t == "=" and ts[i - 1].isidentifier() and ts[i+1:i+2] != ["="]:
            assigned[ts[i - 1]] += 1
        if ts[i:i+2] != ["new", "Patterns"] or ts[i - 1:i] != ["="] or i < 2:
            continue
        name = ts[i - 2]
        prefix = ts[i+2:i+14]
        if "(" not in prefix:
            continue
        opener = i + 2 + prefix.index("(")
        args = arguments(ts, groups, opener)
        if args is None or len(args) != 1:
            continue
        array = args[0]
        if array[:7] != ["new", "Object", "[", "]", "[", "]", "{"]:
            continue
        rows = arguments(array, matching_groups(array), 6)
        if rows is None:
            continue
        patterns = []
        for row in rows:
            if row[:1] != ["{"]:
                break
            fields = arguments(row, matching_groups(row), 0)
            if fields is None or len(fields) != 2:
                break
            raw = strings(fields[0])
            if raw is None or len(raw) != 1:
                break
            patterns.extend(raw)
        if len(patterns) == len(rows):
            tables[name] = patterns
    return {name: patterns for name, patterns in tables.items() if assigned[name] == 1}


def event_docs(ts, groups, call_end):
    result = defaultdict(list)
    i = call_end + 1
    names = {"description": "description", "examples": "examples", "since": "since"}
    while i + 2 < len(ts) and ts[i] == "." and ts[i + 2] == "(":
        end = groups.get(i + 2)
        if end is None:
            break
        if attr := names.get(ts[i + 1]):
            for arg in arguments(ts, groups, i + 2) or ():
                result[attr].extend(strings(arg) or ())
        i = end + 1
    return result


def class_reference(arg):
    return len(arg) >= 3 and arg[-2:] == [".", "class"] and arg[-3].isidentifier()


def class_name(arg):
    return arg[-3] if class_reference(arg) else None


def legacy(ts, groups, index, tables=None):
    name = ts[index]
    kind, first_pattern = KINDS[name]
    if ts[index - 2:index] != ["Skript", "."]:
        return None
    args = arguments(ts, groups, index + 1)
    if args is None or len(args) <= first_pattern:
        return None
    if not class_reference(args[1 if kind == "events" else 0]):
        return None
    if kind == "expressions" and not class_reference(args[1]):
        return None
    patterns = pattern_list(args[first_pattern:], tables)
    if not patterns:
        return None
    docs = event_docs(ts, groups, groups[index + 1]) if kind == "events" else {}
    if kind == "events":
        title = strings(args[0]) or ()
        if title:
            docs["name"] = [title[0].lstrip("*")]
    return kind, patterns, docs, class_name(args[1 if kind == "events" else 0])


def modern(ts, groups, index, templates, inherited):
    args = arguments(ts, groups, index + 1)
    if ts[index - 1:index] != ["."] or args is None or len(args) < 2:
        return None
    key, builder = args[:2]
    registry = ("SyntaxRegistry" in key or "BukkitRegistryKeys" in key)
    if not key:
        return None
    if key[-3:] == ["Event", ".", "KEY"] and "BukkitSyntaxInfos" in key:
        kind = "events"
    else:
        kind = KEYS.get(key[-1]) if registry else None
    if kind is None or builder[-4:] != [".", "build", "(", ")"]:
        return None
    nested = matching_groups(builder)
    patterns = []
    if "infoBuilder" in builder and kind == "expressions":
        builder_index = builder.index("infoBuilder")
        if builder[:builder_index] != ["PropertyExpression", "."] and not (builder_index == 0 and inherited):
            return None
        builder_args = arguments(builder, nested, builder_index + 1)
        if builder_args is None or len(builder_args) != 5 or not all(class_reference(arg) for arg in builder_args[:2]):
            return None
        target = class_name(builder_args[0])
        default = builder_args[4]
        if default not in (["false"], ["true"]):
            return None
        template = templates.get(f"infoBuilder:{default[0]}")
        if template is None:
            return None
        patterns.extend(render_properties(builder_args[2:4], template))
    elif "SyntaxInfo" in builder and "builder" in builder:
        builder_index = builder.index("builder")
        builder_args = arguments(builder, nested, builder_index + 1)
        target = class_name(builder_args[0]) if builder_args else None
    else:
        return None
    for i, token in enumerate(builder):
        if token not in ("addPattern", "addPatterns") or builder[i + 1:i + 2] != ["("]:
            continue
        args = arguments(builder, nested, i + 1)
        if args is None:
            return None
        patterns.extend(pattern_list(args))
    return (kind, patterns, {}, target) if patterns else None


def format_entry(file_name, patterns, docs):
    name = docs.get("name") or [file_name]
    result = {"name": clean_text(name[0], 128), "patterns": list(dict.fromkeys(patterns))[:96],
              "source_class": file_name}
    for key in ("since", "description", "examples", "requirements"):
        if values := docs.get(key):
            limit = 16 if key == "requirements" else 3
            if key == "description":
                result[key] = clean_text("\n".join(values), MAX_TEXT)
            else:
                size = 128 if key in ("requirements", "since") else MAX_TEXT
                result[key] = [clean_text(value, size) for value in values[:limit]]
    return result


def concat_template(parts, variables):
    if not parts or len(parts) % 2 != 1 or any(x != "+" for x in parts[1::2]):
        return None
    result = []
    for part in parts[::2]:
        if part in variables:
            result.extend(variables[part])
        elif (value := java_literal(part)) is not None:
            result.append(value)
        else:
            return None
    return result


def modern_property_templates(ts, groups):
    result = {}
    for i, token in enumerate(ts):
        if token != "patternsOf" or ts[i-2:i] != ["[", "]"] or i + 1 not in groups:
            continue
        args = arguments(ts, groups, i + 1)
        if args is None or len(args) != 3 or not all(len(arg) == 2 for arg in args):
            continue
        if [arg[0] for arg in args] != ["String", "String", "boolean"]:
            continue
        start = groups[i+1]+1
        if ts[start:start+1] != ["{"] or start not in groups:
            continue
        prop, source, condition = [arg[1] for arg in args]
        body = ts[start+1:groups[start]]
        for k, token in enumerate(body):
            if k < 2 or token != "=" or body[k-2] != "String" or body[k+1:k+3] != [condition, "?"]:
                continue
            end = body.index(";", k + 3) if ";" in body[k+3:] else len(body)
            arms = body[k+3:end]
            if arms.count(":") != 1:
                continue
            sep = arms.index(":")
            env = {prop: [0], source: [1]}
            default = concat_template(arms[:sep], env)
            named = concat_template(arms[sep+1:], env)
            if default is None or named is None:
                continue
            local = body[k-1]
            for j in range(end + 1, len(body)):
                if body[j:j+6] != ["return", "new", "String", "[", "]", "{"]:
                    continue
                patterns = arguments(body, matching_groups(body), j+5)
                if patterns is None or len(patterns) != 2:
                    continue
                for boolean, choice in (("true", default), ("false", named)):
                    expanded = [concat_template(item, env | {local: choice}) for item in patterns]
                    if all(pattern is not None for pattern in expanded):
                        result[f"infoBuilder:{boolean}"] = expanded
    return result


def property_templates(root):
    """Проверить тела стандартных помощников в тех же исходниках."""
    result = {}
    path = root / "ch/njol/skript/expressions/base/PropertyExpression.java"
    if not path.is_file() or path.is_symlink() or path.stat().st_size > MAX_FILE_BYTES:
        return result
    ts = tokens(path.read_text(encoding="utf-8"))
    groups = matching_groups(ts)
    result.update(modern_property_templates(ts, groups))
    for i, t in enumerate(ts):
        if t not in ("register", "registerDefault") or ts[i - 1:i] != ["void"]:
            continue
        if ts[i+1:i+2] != ["("] or i + 1 not in groups:
            continue
        end = groups[i + 1]
        args = arguments(ts, groups, i + 1)
        if args is None or len(args) != 4 or ts[end+1:end+2] != ["{"]:
            continue
        body_end = groups.get(end + 1)
        if body_end is None:
            continue
        body = ts[end + 2:body_end]
        if body[:4] != ["Skript", ".", "registerExpression", "("] or body[-1:] != [";"]:
            continue
        method_args = arguments(body, matching_groups(body), 3)
        if method_args is None or len(method_args) != 5:
            continue
        if not (args[2][-2:-1] == ["String"] and args[3][-2:-1] == ["String"]):
            continue
        variables = [args[2][-1], args[3][-1]]
        pieces = []
        for pattern in method_args[3:]:
            if len(pattern) % 2 != 1 or any(x != "+" for x in pattern[1::2]):
                break
            chain = []
            for part in pattern[::2]:
                if part in variables:
                    chain.append(variables.index(part))
                elif (value := java_literal(part)) is not None:
                    chain.append(value)
                else:
                    break
            if len(chain) != len(pattern[::2]):
                break
            pieces.append(chain)
        if len(pieces) == 2:
            result[t] = pieces
    for method, is_default in (("register", "false"), ("registerDefault", "true")):
        if method not in result and f"infoBuilder:{is_default}" in result:
            # Современные статические совместимые помощники используют
            # те же patternsOf через getPatterns/getDefaultPatterns.
            getter = "getPatterns" if is_default == "false" else "getDefaultPatterns"
            if any(ts[i:i+5] == [getter, "(", "property", ",", "fromType"]
                   for i in range(len(ts) - 4)):
                result[method] = result[f"infoBuilder:{is_default}"]
    return result


def property_values(arg, depth=0):
    """Строчные тернарные варианты, без вычисления проверяемого условия."""
    if depth > 4 or len(arg) > 96:
        return []
    value = strings(arg)
    if value is not None:
        return value if len(value) == 1 else []
    groups = matching_groups(arg)
    if arg[:1] == ["("] and groups.get(0) == len(arg)-1:
        return property_values(arg[1:-1], depth + 1)
    top = []
    i = 0
    while i < len(arg):
        top.append(i)
        i = groups.get(i, i) + 1
    question = [i for i in top if arg[i] == "?"]
    if len(question) == 1:
        separator = [i for i in top if arg[i] == ":" and i > question[0]]
        if len(separator) == 1:
            left = property_values(arg[question[0]+1:separator[0]], depth+1)
            right = property_values(arg[separator[0]+1:], depth+1)
            if left and right:
                return list(dict.fromkeys(left + right))[:8]
        return []
    plus = [i for i in top if arg[i] == "+"]
    if not plus:
        return []
    result = [""]
    start = 0
    for end in plus + [len(arg)]:
        options = property_values(arg[start:end], depth+1)
        if not options or len(result) * len(options) > 8:
            return []
        result = [prefix + value for prefix in result for value in options]
        start = end + 1
    return result


def render_properties(args, template):
    if len(args) != 2:
        return []
    names, types = [property_values(arg) for arg in args]
    patterns = []
    for name in names:
        for from_type in types:
            values = [name, from_type]
            patterns.extend("".join(values[part] if isinstance(part, int) else part for part in chain)
                            for chain in template)
    return list(dict.fromkeys(p for p in patterns if p.strip() and len(p.encode("utf-8")) <= MAX_PATTERN_BYTES))


def property_call(ts, groups, index, inherited, templates, shadowed):
    method = ts[index]
    if method not in templates:
        return None
    if ts[index - 1] == ".":
        if ts[index - 2] not in ("PropertyExpression", "SimplePropertyExpression"):
            return None
    elif not inherited or method in shadowed:
        return None
    args = arguments(ts, groups, index + 1)
    if args is None or len(args) != 4 or not all(class_reference(arg) for arg in args[:2]):
        return None
    patterns = render_properties(args[2:], templates[method])
    return ("expressions", patterns, {}, class_name(args[0])) if patterns else None


def skbee_registration(ts, groups, index):
    # Прямые объявления известного API SkR; свойства, динамические
    # шаблоны и значения событий этим способом не додумываем.
    kinds = {
        "newEffect": ("effects", 1),
        "newCondition": ("conditions", 1),
        "newEvent": ("events", 2),
        "newStructure": ("structures", 2),
        "newSection": ("sections", 1),
        "newSimpleExpression": ("expressions", 2),
        "newCombinedExpression": ("expressions", 2),
    }
    method = kinds.get(ts[index])
    if method is None or ts[index - 1] != ".":
        return None
    receiver = ts[index - 2]
    if not any(ts[i:i+2] == ["Registration", receiver] for i in range(len(ts) - 1)):
        return None
    kind, first_pattern = method
    args = arguments(ts, groups, index + 1)
    if args is None or len(args) <= first_pattern or not class_reference(args[0]):
        return None
    target = class_name(args[0])
    if kind in ("events", "expressions") and not class_reference(args[1]):
        return None
    if kind == "sections" and strings(args[1]) is None:
        # Перегрузка с EntryValidator, после него идут константные шаблоны.
        first_pattern += 1
    patterns = pattern_list(args[first_pattern:])
    if not patterns:
        return None
    map_names = {"name": "name", "description": "description", "examples": "examples",
                 "since": "since", "requiredPlugins": "requirements"}
    end = groups[index + 1] + 1
    docs = defaultdict(list)
    while end + 2 < len(ts) and ts[end] == "." and ts[end + 2] == "(":
        attribute = ts[end + 1]
        args = arguments(ts, groups, end + 2)
        if args is None:
            return None
        if attribute == "register":
            return (kind, patterns, dict(docs), target) if not args else None
        if attribute == "noDoc":
            return None
        if name := map_names.get(attribute):
            for arg in args:
                docs[name].extend(strings(arg) or ())
        end = groups[end + 2] + 1
    return None


def is_effect_section(ts, groups):
    if not any(ts[i:i+2] == ["extends", "EffectSection"] for i in range(len(ts) - 1)):
        return False
    for i in range(len(ts) - 6):
        if ts[i:i+7] != ["if", "(", "hasSection", "(", ")", ")", "{"]:
            continue
        end = groups.get(i+6)
        if end is None:
            continue
        # Ветка без тела завершается успешно до закрытия того же метода.
        tail = ts[end+1:end+33]
        if "}" in tail:
            tail = tail[:tail.index("}")]
        if any(tail[j:j+3] == ["return", "true", ";"] for j in range(len(tail) - 2)):
            return True
    return False


def entries(path, data, templates=None, table_api=False):
    ts = tokens(data.decode("utf-8"))
    groups = matching_groups(ts)
    if not groups:
        return
    docs = class_docs(ts, groups)
    names = set()
    for i, token in enumerate(ts):
        if token not in ("import", "package"):
            continue
        chunk = ts[i+1:i+25]
        if ";" in chunk:
            names.add("".join(chunk[:chunk.index(";")]))
    has_legacy_api = (
        "ch.njol.skript.Skript" in names or "ch.njol.skript" in names
        or b"ch.njol.skript.Skript." in data
    )
    has_modern_api = any(
        name.startswith("org.skriptlang.skript.registration.Syntax")
        or name == "org.skriptlang.skript.registration.*"
        for name in names
    )
    templates = templates or {}
    bases = ("PropertyExpression", "SimplePropertyExpression")
    inherited = any(ts[i] == "extends" and ts[i + 1] in bases for i in range(len(ts) - 1))
    shadowed = {ts[i] for i in range(1, len(ts) - 1)
                if ts[i] in templates and ts[i - 1] == "void" and ts[i + 1] == "("}
    tables = paired_pattern_tables(ts, groups) if table_api and "ch.njol.skript.util.Patterns" in names else {}
    as_effect = is_effect_section(ts, groups)
    for i in range(2, len(ts) - 1):
        if ts[i + 1] != "(":
            continue
        call = None
        if has_legacy_api and ts[i] in KINDS:
            call = legacy(ts, groups, i, tables)
        if has_modern_api and ts[i] == "register":
            call = modern(ts, groups, i, templates, inherited)
        if call is None and ts[i].startswith("new") and names & {
            "com.github.shanebeee.skr.Registration",
            "com.shanebeestudios.skbee.api.registration.Registration",
        }:
            call = skbee_registration(ts, groups, i)
        if call is None and ts[i] in templates:
            call = property_call(ts, groups, i, inherited, templates, shadowed)
        if call is not None:
            kind, patterns, extra, target = call
            # Аннотации локального класса не описывают чужой класс,
            # который этот файл регистрирует через API.
            inherited_docs = dict(docs) if target == path.stem else {}
            entry = format_entry(target or path.stem, patterns, inherited_docs | extra)
            yield kind, entry
            if kind == "sections" and target == path.stem and as_effect:
                yield "effects", dict(entry)


def detect_line_dialect(root):
    path = root / "ch/njol/skript/config/Node.java"
    if not path.is_file() or path.is_symlink() or path.stat().st_size > MAX_FILE_BYTES:
        return None
    ts = tokens(path.read_text(encoding="utf-8"))
    flattened = " ".join(ts)
    literals = {java_literal(token) for token in ts if token.startswith('"')}
    legacy_pattern = r"^((?:[^#]|##)*)(\s*#(?!#).*)$"
    if legacy_pattern in literals and "linePattern . matcher ( line )" in flattened \
            and 'replace ( "##" , "#" )' in flattened and "SplitLineState" not in ts:
        return "legacy_hash"
    if "SplitLineState . update ( c , state , previousState )" in flattened \
            and 'trimmed . equals ( "###" )' in flattened \
            and "inBlockComment . set ( ! inBlockComment . get ( ) )" in flattened \
            and "case '#' : if ( state = = STRING ) return STRING ; return HALT ;" in flattened:
        return "quoted_hash"
    return None


def enrich_docs(result, path, source):
    """Добавить метаданные к уникальному классу, не использовать очищенные шаблоны."""
    with path.open("rb") as file:
        data = file.read(MAX_PACK_BYTES + 1)
    if len(data) > MAX_PACK_BYTES:
        raise ValueError("снимок структурированной документации слишком большой")
    snapshot = json.loads(data)
    if snapshot.get("version", {}).get("major") != 2 or any(
        snapshot.get("source", {}).get(key) != source[key] for key in ("name", "version")
    ):
        raise ValueError("структурированная документация относится к другому релизу")
    for kind, entries in result.items():
        if not isinstance(entries, list):
            continue
        by_identity = defaultdict(list)
        for doc in snapshot.get(kind) or ():
            if isinstance(doc, dict):
                by_identity[(doc.get("id"), doc.get("name"))].append(doc)
        for entry in entries:
            matches = by_identity[(entry["source_class"], entry["name"])]
            if len(matches) != 1:
                continue
            doc = matches[0]
            returns = doc.get("returns")
            if isinstance(returns, dict):
                name = returns.get("name") or returns.get("id")
                if isinstance(name, str) and name:
                    entry["returns"] = clean_text(name, 128)
            if "requirements" not in entry and isinstance(doc.get("requirements"), list):
                entry["requirements"] = [
                    clean_text(value, 128) for value in doc["requirements"][:16] if isinstance(value, str)
                ]
            entry["documentation_id"] = doc["id"]
    source["documentation_sha256"] = hashlib.sha256(data).hexdigest()


def build(root, args):
    source = {
        "name": args.name,
        "version": args.version,
        "tag": args.tag,
        "license": args.license,
    }
    if args.artifact_sha256:
        source["artifact_sha256"] = args.artifact_sha256
    result = {"schema": "msstudio.skript.catalog.v1", "source": source}
    files = total = skipped = 0
    source_files = sorted(p for p in root.rglob("*.java") if p.is_file() and not p.is_symlink())
    if len(source_files) > MAX_FILES:
        raise ValueError("слишком много файлов исходников")
    content_hash = hashlib.sha256()
    core_source = getattr(args, "core_source", None) or root
    templates = property_templates(core_source)
    table_api = supports_paired_patterns(core_source)
    for path in source_files:
        relative = path.resolve().relative_to(root).as_posix()
        with path.open("rb") as file:
            data = file.read(MAX_FILE_BYTES + 1)
        if len(data) > MAX_FILE_BYTES:
            skipped += 1
            continue
        total += len(data)
        if total > MAX_INPUT_BYTES:
            raise ValueError("превышен общий бюджет чтения исходников")
        files += 1
        content_hash.update(relative.encode("utf-8") + b"\x00")
        content_hash.update(hashlib.sha256(data).digest())
        try:
            for kind, entry in entries(path, data, templates, table_api):
                result.setdefault(kind, []).append(entry)
        except UnicodeError:
            skipped += 1
    source["source_tree_sha256"] = content_hash.hexdigest()
    if args.name == "Skript" and (dialect := detect_line_dialect(root)):
        source["line_dialect"] = dialect
    if docs := getattr(args, "documentation_json", None):
        enrich_docs(result, docs, source)
    for kind in sorted(set(result) - {"schema", "source"}):
        rows = result[kind]
        rows.sort(key=lambda row: (row["name"], row["patterns"]))
    return result, files, skipped


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, required=True,
                        help="корень Java-исходников проверенного релиза")
    parser.add_argument("--core-source", type=Path,
                        help="исходники точной версии основного Skript для проверки помощников")
    parser.add_argument("--name", required=True)
    parser.add_argument("--version", required=True)
    parser.add_argument("--tag", required=True, help="точная ссылка или хэш релизных исходников")
    parser.add_argument("--license", required=True)
    parser.add_argument("--artifact-sha256")
    parser.add_argument("--documentation-json", type=Path,
                        help="структурированная документация точно этой версии")
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if args.artifact_sha256 and not re.fullmatch(r"[a-fA-F0-9]{64}", args.artifact_sha256):
        parser.error("--artifact-sha256 требует 64 шестнадцатеричные цифры")
    root = args.source.resolve(strict=True)
    result, files, skipped = build(root, args)
    payload = (json.dumps(result, ensure_ascii=False, separators=(",", ":"), sort_keys=True) + "\n").encode()
    if len(payload) > MAX_PACK_BYTES:
        parser.error("снимок не помещается в лимит загрузчика")
    if len(result) <= 2:
        parser.error("в указанных исходниках не извлечено ни одного поддерживаемого объявления")
    with args.output.open("xb") as file:
        file.write(payload)
    counts = {kind: sum(len(row["patterns"]) for row in rows)
              for kind, rows in result.items() if isinstance(rows, list)}
    print(json.dumps({"files": files, "skipped": skipped, "bytes": len(payload), "patterns": counts,
                      "sha256": hashlib.sha256(payload).hexdigest()}, ensure_ascii=False, sort_keys=True))


if __name__ == "__main__":
    main()
