mod bytecode;
mod reader;

use std::borrow::Cow;

use bytecode::Op;
use reader::{Member, Pool, Reader};

use super::{Availability, DefinitionKind, MAX_DOC_BYTES, MAX_TITLE_BYTES, valid_text};

const LEGACY_API: &str = "ch/njol/skript/Skript";
const MODERN_REGISTRY: &str = "org/skriptlang/skript/registration/SyntaxRegistry";
const MODERN_INFO: &str = "org/skriptlang/skript/registration/SyntaxInfo";
const STRING_ARRAY: &str = "[Ljava/lang/String;";

pub(super) struct Registration<'a> {
    pub(super) kind: DefinitionKind,
    pub(super) patterns: Vec<Cow<'a, str>>,
    pub(super) title: Cow<'a, str>,
    pub(super) documentation: Cow<'a, str>,
    pub(super) availability: Availability,
}

pub(super) fn registrations<'a>(
    bytes: &'a [u8],
    mut emit: impl FnMut(Registration<'a>),
) -> Option<()> {
    let mut input = Reader::new(bytes);
    if input.u32()? != 0xcafe_babe {
        return None;
    }
    input.take(4)?; // minor_version, major_version
    let pool = Pool::read(&mut input)?;
    input.u16()?; // access_flags
    let name = pool.class(input.u16()?)?;
    let super_name = pool.class(input.u16()?).unwrap_or_default();
    let interfaces = input.u16()?;
    input.take(usize::from(interfaces) * 2)?;
    for _ in 0..input.u16()? {
        input.take(6)?;
        input.skip_attributes()?;
    }
    let mut methods = Vec::new();
    for _ in 0..input.u16()? {
        input.u16()?;
        let method_name = pool.utf8(input.u16()?)?;
        input.u16()?;
        let relevant = matches!(method_name, "<clinit>" | "onEnable" | "onLoad")
            || method_name.starts_with("register")
            || method_name.starts_with("lambda$");
        for _ in 0..input.u16()? {
            let (attribute, content) = input.attribute()?;
            if relevant && pool.utf8(attribute)? == "Code" {
                methods.push((method_name, read_code(content)?));
            }
        }
    }

    let mut docs = Docs::default();
    for _ in 0..input.u16()? {
        let (attribute, data) = input.attribute()?;
        if matches!(
            pool.utf8(attribute)?,
            "RuntimeVisibleAnnotations" | "RuntimeInvisibleAnnotations"
        ) {
            read_docs(&pool, data, &mut docs)?;
        }
    }
    if !input.finished() {
        return None;
    }

    // Не декодируем тело метода, когда файл не ссылается ни на один
    // известный API. Обычные Java-классы плагинов не засоряют каталог.
    if ![
        b"ch/njol/skript/".as_slice(),
        b"org/skriptlang/skript/".as_slice(),
    ]
    .iter()
    .any(|needle| contains_bytes(bytes, needle))
    {
        return Some(());
    }

    let context = Context {
        pool: &pool,
        class: name,
        super_class: super_name,
        docs: &docs,
    };
    for (method_name, (bytes, handlers)) in methods {
        let ops = bytecode::decode(bytes)?;
        let availability =
            if method_name == "<clinit>" && !handlers && !ops.iter().any(|op| op.control_flow()) {
                Availability::LiteralRegistration
            } else {
                Availability::Conditional
            };
        scan(&ops, &context, availability, &mut emit);
    }
    Some(())
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn read_code(attribute: &[u8]) -> Option<(&[u8], bool)> {
    let mut cursor = Reader::new(attribute);
    cursor.take(4)?; // max_stack, max_locals
    let len = cursor.u32()? as usize;
    let code = cursor.take(len)?;
    let handlers = cursor.u16()?;
    cursor.take(usize::from(handlers) * 8)?;
    cursor.skip_attributes()?;
    cursor.finished().then_some((code, handlers != 0))
}

struct Context<'a, 'p> {
    pool: &'p Pool<'a>,
    class: &'a str,
    super_class: &'a str,
    docs: &'p Docs<'a>,
}

fn scan<'a>(
    ops: &[Op],
    context: &Context<'a, '_>,
    availability: Availability,
    emit: &mut impl FnMut(Registration<'a>),
) {
    for index in 1..ops.len() {
        if let Some((patterns, invoke_index)) = string_array(ops, index, context.pool)
            && !patterns.is_empty()
            && let Some(invoke) = ops.get(invoke_index).and_then(|op| op.invoke(context.pool))
        {
            let declared = legacy_kind(invoke)
                .map(|kind| (kind, availability))
                .or_else(|| {
                    modern_kind(ops, index, invoke_index, invoke, context.pool)
                        .map(|kind| (kind, Availability::Conditional))
                });
            if let Some((kind, availability)) = declared {
                let title = event_title(kind, ops, index, context.pool);
                let mut documentation = None;
                if kind == DefinitionKind::Event
                    && let Some((lines, method)) = string_array(ops, invoke_index + 2, context.pool)
                    && ops
                        .get(method)
                        .and_then(|op| op.invoke(context.pool))
                        .is_some_and(|call| {
                            call.owner == "ch/njol/skript/lang/SkriptEventInfo"
                                && call.name == "description"
                        })
                {
                    documentation = joined_docs(lines);
                }
                emit(registration(
                    context,
                    kind,
                    patterns,
                    title,
                    documentation,
                    availability,
                ));
            }
        }
        if let Some((kind, patterns)) = property_helper(ops, index, context) {
            emit(registration(
                context,
                kind,
                patterns,
                None,
                None,
                Availability::Conditional,
            ));
        }
    }
}

fn registration<'a>(
    context: &Context<'a, '_>,
    kind: DefinitionKind,
    patterns: Vec<Cow<'a, str>>,
    title: Option<Cow<'a, str>>,
    documentation: Option<Cow<'a, str>>,
    availability: Availability,
) -> Registration<'a> {
    let default_title = context.class.rsplit('/').next().unwrap_or(context.class);
    let title = title
        .or_else(|| context.docs.name.clone())
        .unwrap_or(Cow::Borrowed(default_title));
    let title = if valid_text(&title, MAX_TITLE_BYTES) {
        title
    } else {
        Cow::Borrowed("")
    };
    let documentation = documentation
        .or_else(|| context.docs.description.clone())
        .unwrap_or(Cow::Borrowed(""));
    Registration {
        kind,
        patterns,
        title,
        documentation,
        availability,
    }
}

fn string_array<'a>(
    ops: &[Op],
    index: usize,
    pool: &Pool<'a>,
) -> Option<(Vec<Cow<'a, str>>, usize)> {
    const MAX_STRINGS: usize = 96;
    let array = *ops.get(index)?;
    if array.code != 0xbd || pool.class(array.reference())? != "java/lang/String" {
        return None;
    }
    let count = usize::try_from(ops.get(index.checked_sub(1)?)?.int(pool)?).ok()?;
    if count > MAX_STRINGS {
        return None;
    }
    let start = index + 1;
    let end = start + count * 4;
    let entries = ops.get(start..end)?;
    let mut strings = Vec::new();
    for (index, store) in entries.as_chunks::<4>().0.iter().enumerate() {
        if store[0].code != 0x59
            || store[3].code != 0x53
            || store[1].int(pool) != Some(index as i32)
        {
            return None;
        }
        strings.push(pool.string(store[2].constant()?)?);
    }
    Some((strings, end))
}

fn legacy_kind(call: Member<'_>) -> Option<DefinitionKind> {
    if call.owner != LEGACY_API
        || !call.descriptor.starts_with('(')
        || !call.descriptor.split_once(')')?.0.ends_with(STRING_ARRAY)
    {
        return None;
    }
    Some(match call.name {
        "registerEvent" => DefinitionKind::Event,
        "registerStructure" => DefinitionKind::Structure,
        "registerSection" => DefinitionKind::Section,
        "registerEffect" => DefinitionKind::Effect,
        "registerCondition" => DefinitionKind::Condition,
        "registerExpression" => DefinitionKind::Expression,
        _ => return None,
    })
}

fn registry_key(name: &str) -> Option<DefinitionKind> {
    Some(match name {
        "EVENT" => DefinitionKind::Event,
        "STRUCTURE" => DefinitionKind::Structure,
        "SECTION" => DefinitionKind::Section,
        "EFFECT" => DefinitionKind::Effect,
        "CONDITION" => DefinitionKind::Condition,
        "EXPRESSION" => DefinitionKind::Expression,
        _ => return None,
    })
}

fn info_builder(owner: &str) -> bool {
    owner
        .strip_prefix(MODERN_INFO)
        .is_some_and(|tail| tail.is_empty() || tail.starts_with('$'))
        || owner.starts_with("org/skriptlang/skript/bukkit/registration/BukkitSyntaxInfos$")
}

fn modern_kind(
    ops: &[Op],
    array_index: usize,
    invoke_index: usize,
    add_patterns: Member<'_>,
    pool: &Pool<'_>,
) -> Option<DefinitionKind> {
    // Только прямая цепочка registry.register(KEY, builder.…addPatterns(...).build()).
    // Место, куда передаётся builder, должно быть тем же самым вызовом на стеке.
    if !info_builder(add_patterns.owner)
        || add_patterns.name != "addPatterns"
        || !add_patterns.descriptor.starts_with("([Ljava/lang/String;)")
    {
        return None;
    }
    let prior = ops.get(array_index.saturating_sub(24)..array_index.checked_sub(1)?)?;
    let builder_index = prior.iter().rposition(|op| {
        op.invoke(pool)
            .is_some_and(|call| call.name == "builder" && info_builder(call.owner))
    })?;
    let prefix = prior.get(..builder_index)?;
    let key = prefix.iter().rev().take(6).find_map(|op| {
        op.field(pool)
            .filter(|field| field.owner == MODERN_REGISTRY)
    })?;
    let kind = registry_key(key.name)?;
    if !chain_segment(prior.get(builder_index + 1..)?, pool, false) {
        return None;
    }
    let after = ops.get(invoke_index + 1..)?;
    let register_index = after.iter().take(24).position(|op| {
        op.invoke(pool).is_some_and(|call| {
            call.owner == MODERN_REGISTRY
                && call.name == "register"
                && call.descriptor.contains("/SyntaxInfo;")
        })
    })?;
    let chain = after.get(..register_index)?;
    let last = chain.last()?.invoke(pool)?;
    if last.name != "build" || !info_builder(last.owner) || !chain_segment(chain, pool, true) {
        return None;
    }
    Some(kind)
}

fn chain_segment(ops: &[Op], pool: &Pool<'_>, allow_build: bool) -> bool {
    ops.iter().all(|op| {
        // Аргументы методов цепочки: только загрузки констант и supplier,
        // без изменения локального стека за счёт stores, dup/pop и переходов.
        if matches!(op.code, 0x01..=0x14 | 0xb2 | 0xba) {
            return true;
        }
        op.invoke(pool).is_some_and(|call| {
            info_builder(call.owner)
                && (matches!(call.name, "supplier" | "priority" | "origin" | "returnType")
                    || allow_build && call.name == "build")
        })
    })
}

fn event_title<'a>(
    kind: DefinitionKind,
    ops: &[Op],
    index: usize,
    pool: &Pool<'a>,
) -> Option<Cow<'a, str>> {
    if kind != DefinitionKind::Event {
        return None;
    }
    let [title, event, api, _] = ops.get(index.checked_sub(4)?..index)? else {
        return None;
    };
    pool.class(event.constant()?)?;
    pool.class(api.constant()?)?;
    let title = pool.string(title.constant()?)?;
    Some(match title {
        Cow::Borrowed(text) => Cow::Borrowed(text.trim_start_matches('*')),
        Cow::Owned(text) => Cow::Owned(text.trim_start_matches('*').to_owned()),
    })
}

fn property_helper<'a>(
    ops: &[Op],
    index: usize,
    context: &Context<'a, '_>,
) -> Option<(DefinitionKind, Vec<Cow<'a, str>>)> {
    const PROPERTY_EXPRESSION: &str = "ch/njol/skript/expressions/base/PropertyExpression";
    const SIMPLE_PROPERTY: &str = "ch/njol/skript/expressions/base/SimplePropertyExpression";
    let call = ops.get(index)?.invoke(context.pool)?;
    let effective_owner = if call.owner == context.class {
        context.super_class
    } else {
        call.owner
    };
    if !matches!(effective_owner, PROPERTY_EXPRESSION | SIMPLE_PROPERTY)
        || !matches!(call.name, "register" | "registerDefault")
        || call.descriptor
            != "(Ljava/lang/Class;Ljava/lang/Class;Ljava/lang/String;Ljava/lang/String;)V"
    {
        return None;
    }
    let [class_arg, type_arg, property, types] = ops.get(index.checked_sub(4)?..index)? else {
        return None;
    };
    context.pool.class(class_arg.constant()?)?;
    context.pool.class(type_arg.constant()?)?;
    let property = context.pool.string(property.constant()?)?;
    let types = context.pool.string(types.constant()?)?;
    // Используем только уже известную форму простого помощника, без
    // конструирования паттернов из произвольных Java-методов.
    let of = if call.name == "registerDefault" {
        format!("[the] {property} [of %{types}%]")
    } else {
        format!("[the] {property} of %{types}%")
    };
    Some((
        DefinitionKind::Expression,
        vec![
            Cow::Owned(of),
            Cow::Owned(format!("%{types}%'[s] {property}")),
        ],
    ))
}

#[derive(Default)]
struct Docs<'a> {
    name: Option<Cow<'a, str>>,
    description: Option<Cow<'a, str>>,
}

fn read_docs<'a>(pool: &Pool<'a>, bytes: &[u8], docs: &mut Docs<'a>) -> Option<()> {
    let mut input = Reader::new(bytes);
    for _ in 0..input.u16()? {
        let annotation = pool.utf8(input.u16()?)?;
        for _ in 0..input.u16()? {
            let key = pool.utf8(input.u16()?)?;
            let element = input.u8()?;
            match (annotation, key, element) {
                ("Lch/njol/skript/doc/Name;", "value", b's') => {
                    let name = pool.literal(input.u16()?)?;
                    docs.name = valid_text(&name, MAX_TITLE_BYTES).then_some(name);
                }
                ("Lch/njol/skript/doc/Description;", "value", b's') => {
                    docs.description = joined_docs(vec![pool.literal(input.u16()?)?]);
                }
                ("Lch/njol/skript/doc/Description;", "value", b'[') => {
                    let mut lines = Vec::new();
                    for i in 0..input.u16()? {
                        let tag = input.u8()?;
                        if i < 8 && tag == b's' {
                            lines.push(pool.literal(input.u16()?)?);
                        } else {
                            skip_element(tag, &mut input, 0)?;
                        }
                    }
                    docs.description = joined_docs(lines);
                }
                _ => skip_element(element, &mut input, 0)?,
            }
        }
    }
    input.finished().then_some(())
}

fn skip_element(tag: u8, input: &mut Reader<'_>, depth: u8) -> Option<()> {
    if depth > 12 {
        return None;
    }
    match tag {
        b'B' | b'C' | b'D' | b'F' | b'I' | b'J' | b'S' | b'Z' | b's' | b'c' => {
            input.take(2)?;
        }
        b'e' => {
            input.take(4)?;
        }
        b'@' => {
            input.u16()?;
            for _ in 0..input.u16()? {
                input.u16()?;
                skip_element(input.u8()?, input, depth + 1)?;
            }
        }
        b'[' => {
            for _ in 0..input.u16()? {
                skip_element(input.u8()?, input, depth + 1)?;
            }
        }
        _ => return None,
    }
    Some(())
}

fn joined_docs(lines: Vec<Cow<'_, str>>) -> Option<Cow<'static, str>> {
    let mut description = String::new();
    for line in lines {
        if !description.is_empty() {
            if description.len() == MAX_DOC_BYTES {
                break;
            }
            description.push('\n');
        }
        for ch in line.trim().chars() {
            if ch.is_control() && !matches!(ch, '\n' | '\t') {
                continue;
            }
            if description.len() + ch.len_utf8() > MAX_DOC_BYTES {
                return Some(Cow::Owned(description));
            }
            description.push(ch);
        }
    }
    (!description.is_empty()).then_some(Cow::Owned(description))
}
