//! Custom properties and `var()` substitution (CSS Custom Properties 1).
//!
//! The value of a custom property is a run of component values in the
//! cascade's own arena. Each element's custom properties are a [`VarMap`]:
//! the properties it declares plus a link to its parent's map, so an
//! element that declares none shares its parent's map, and one that
//! declares a few stores only those.

use std::collections::HashMap;

use feather_css::{ComponentValue, CssArena, CvRange, NumericValue, Token};

use crate::selector::{Names, Sym};

/// How deep `var()` references may chain before the value is invalid.
const MAX_REFERENCE_DEPTH: usize = 64;

/// The most component values one substituted value may have (CSS Custom
/// Properties 1, section 3.3, lets an implementation set such a limit to
/// stop exponential expansion).
const MAX_VALUE_LENGTH: usize = 1 << 16;

/// How deep the blocks and functions of a custom property's value may
/// nest once its `var()` references are replaced. The parser allows
/// `feather_css::MAX_NESTING_DEPTH` in what is written; substitution could
/// otherwise multiply that by the length of a chain of references.
pub(crate) const MAX_VALUE_NESTING: usize = feather_css::MAX_NESTING_DEPTH + 8;

/// A map is flattened when its chain of parents gets this long.
const MAX_CHAIN: u32 = 12;

/// A map with this many entries is not copied when a descendant's map is
/// flattened, unless it is itself deep in a chain.
const LARGE_MAP: usize = 32;

/// The value of a custom property on an element: tokens, or the
/// guaranteed-invalid value.
pub(crate) type VarValue = Option<CvRange>;

struct VarMap {
    parent: u32,
    /// Sorted by name. `None` hides an inherited value.
    entries: Box<[(Sym, VarValue)]>,
    chain: u32,
}

/// Every element's custom properties.
pub(crate) struct VarMaps {
    maps: Vec<VarMap>,
    /// (parent map, winning declarations) to the map made from them.
    cache: HashMap<(u32, Box<[u32]>), u32>,
    /// What all substitutions together may still produce.
    budget: usize,
}

impl VarMaps {
    pub(crate) fn new() -> VarMaps {
        VarMaps {
            maps: vec![VarMap {
                parent: 0,
                entries: Box::new([]),
                chain: 0,
            }],
            cache: HashMap::new(),
            budget: 1 << 22,
        }
    }

    /// The value of `name` in map `id`, own or inherited.
    pub(crate) fn get(&self, mut id: u32, name: Sym) -> VarValue {
        loop {
            let map = self.maps.get(id as usize)?;
            if let Ok(index) = map.entries.binary_search_by_key(&name, |entry| entry.0) {
                return map.entries[index].1;
            }
            if id == 0 {
                return None;
            }
            id = map.parent;
        }
    }

    pub(crate) fn cached(&self, parent: u32, declarations: &[u32]) -> Option<u32> {
        self.cache.get(&(parent, declarations.into())).copied()
    }

    /// Adds the map of an element whose parent has map `parent` and which
    /// declares `entries`. `declarations` identifies the declarations the
    /// entries came from, for the cache.
    pub(crate) fn add(
        &mut self,
        parent: u32,
        declarations: &[u32],
        mut entries: Vec<(Sym, VarValue)>,
    ) -> u32 {
        entries.sort_by_key(|entry| entry.0);
        let chain = self.maps.get(parent as usize).map_or(0, |map| map.chain) + 1;
        let Ok(id) = u32::try_from(self.maps.len()) else {
            return parent;
        };
        let map = if chain > MAX_CHAIN {
            // Too many links to walk on every lookup: copy the inherited
            // entries into this map. A large map near the top (the root's
            // design tokens, typically) is linked to instead of copied.
            let mut all = entries;
            let mut at = parent;
            while at != 0 {
                let Some(map) = self.maps.get(at as usize) else {
                    at = 0;
                    break;
                };
                if map.entries.len() >= LARGE_MAP && map.chain <= MAX_CHAIN / 2 {
                    break;
                }
                all.extend(map.entries.iter().copied());
                at = map.parent;
            }
            // Stable: the nearest declaration of a name stays first.
            all.sort_by_key(|entry| entry.0);
            all.dedup_by_key(|entry| entry.0);
            VarMap {
                parent: at,
                entries: all.into_boxed_slice(),
                chain: self.maps.get(at as usize).map_or(0, |map| map.chain) + 1,
            }
        } else {
            VarMap {
                parent,
                entries: entries.into_boxed_slice(),
                chain,
            }
        };
        self.maps.push(map);
        self.cache.insert((parent, declarations.into()), id);
        id
    }

    /// Turns the maps into their final, compact form: text instead of
    /// tokens, only the names in use, and equal sets of entries stored
    /// once.
    pub(crate) fn finish(self, arena: &CssArena, names: &Names) -> FinalVars {
        // Names in use, sorted, so that a name is found by binary search.
        let mut used: Vec<Sym> = self
            .maps
            .iter()
            .flat_map(|map| map.entries.iter().map(|entry| entry.0))
            .collect();
        used.sort_unstable_by(|a, b| names.resolve(*a).cmp(names.resolve(*b)));
        used.dedup();
        let mut renamed: HashMap<Sym, u32> = HashMap::with_capacity(used.len());
        let mut out = FinalVars::default();
        for (index, sym) in used.iter().enumerate() {
            renamed.insert(*sym, index as u32);
            out.names.push_str(names.resolve(*sym));
            out.name_ends.push(out.names.len() as u32);
        }
        let mut texts: HashMap<CvRange, (u32, u32)> = HashMap::new();
        let mut sets: HashMap<Vec<FinalEntry>, u32> = HashMap::new();
        let mut scratch = String::new();
        for map in &self.maps {
            let mut entries: Vec<FinalEntry> = Vec::with_capacity(map.entries.len());
            for (sym, value) in &*map.entries {
                let name = renamed.get(sym).copied().unwrap_or(0);
                let span = match value {
                    None => (0, INVALID),
                    Some(range) => *texts.entry(*range).or_insert_with(|| {
                        scratch.clear();
                        serialize(arena.values(*range), arena, &mut scratch);
                        let start = out.text.len();
                        // A value that would not fit is left empty.
                        if u32::try_from(start + scratch.len()).is_ok_and(|end| end < INVALID) {
                            out.text.push_str(&scratch);
                            (start as u32, scratch.len() as u32)
                        } else {
                            (0, 0)
                        }
                    }),
                };
                entries.push(FinalEntry {
                    name,
                    start: span.0,
                    len: span.1,
                });
            }
            entries.sort_unstable_by_key(|entry| entry.name);
            let next = out.sets.len() as u32;
            let set = match sets.get(&entries) {
                Some(set) => *set,
                None => {
                    let start = out.entries.len() as u32;
                    out.entries.extend_from_slice(&entries);
                    out.sets.push((start, entries.len() as u32));
                    sets.insert(entries, next);
                    next
                }
            };
            out.maps.push((map.parent, set));
        }
        out.names.shrink_to_fit();
        out.name_ends.shrink_to_fit();
        out.text.shrink_to_fit();
        out.entries.shrink_to_fit();
        out.sets.shrink_to_fit();
        out.maps.shrink_to_fit();
        out
    }
}

/// Marks an entry that hides an inherited value: the property is invalid
/// on this element.
const INVALID: u32 = u32::MAX;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct FinalEntry {
    /// Index into the sorted names.
    name: u32,
    /// Where the value is in the text; `INVALID` as the length for none.
    start: u32,
    len: u32,
}

/// The custom properties of a styled document, as kept by
/// [`Styles`](crate::Styles): values as text.
#[derive(Default)]
pub(crate) struct FinalVars {
    /// Per map: the parent map and the set of entries.
    maps: Vec<(u32, u32)>,
    /// Per set: first entry and count.
    sets: Vec<(u32, u32)>,
    /// Sorted by name within a set.
    entries: Vec<FinalEntry>,
    /// The names in use, sorted and concatenated.
    names: String,
    name_ends: Vec<u32>,
    text: String,
}

impl FinalVars {
    fn name(&self, index: u32) -> &str {
        let index = index as usize;
        let start = if index == 0 {
            0
        } else {
            self.name_ends.get(index - 1).copied().unwrap_or(0) as usize
        };
        let end = self.name_ends.get(index).copied().unwrap_or(0) as usize;
        self.names.get(start..end).unwrap_or("")
    }

    fn find_name(&self, name: &str) -> Option<u32> {
        let (mut low, mut high) = (0u32, self.name_ends.len() as u32);
        while low < high {
            let middle = low + (high - low) / 2;
            match self.name(middle).cmp(name) {
                std::cmp::Ordering::Equal => return Some(middle),
                std::cmp::Ordering::Less => low = middle + 1,
                std::cmp::Ordering::Greater => high = middle,
            }
        }
        None
    }

    fn set(&self, map: u32) -> (u32, &[FinalEntry]) {
        let Some(&(parent, set)) = self.maps.get(map as usize) else {
            return (0, &[]);
        };
        let (start, len) = self.sets.get(set as usize).copied().unwrap_or((0, 0));
        let entries = self
            .entries
            .get(start as usize..start as usize + len as usize)
            .unwrap_or(&[]);
        (parent, entries)
    }

    fn value(&self, entry: &FinalEntry) -> Option<&str> {
        if entry.len == INVALID {
            return None;
        }
        self.text
            .get(entry.start as usize..entry.start as usize + entry.len as usize)
    }

    /// The value of `name` in map `map`, own or inherited.
    pub(crate) fn get(&self, mut map: u32, name: &str) -> Option<&str> {
        let name = self.find_name(name)?;
        loop {
            let (parent, entries) = self.set(map);
            if let Ok(index) = entries.binary_search_by_key(&name, |entry| entry.name) {
                return self.value(&entries[index]);
            }
            if map == 0 {
                return None;
            }
            map = parent;
        }
    }

    /// Every valid property visible in map `map`, sorted by name.
    pub(crate) fn all(&self, mut map: u32) -> Vec<(&str, &str)> {
        let mut found: Vec<&FinalEntry> = Vec::new();
        loop {
            let (parent, entries) = self.set(map);
            found.extend(entries);
            if map == 0 {
                break;
            }
            map = parent;
        }
        // Stable: the nearest declaration of a name stays first.
        found.sort_by_key(|entry| entry.name);
        found.dedup_by_key(|entry| entry.name);
        found
            .into_iter()
            .filter_map(|entry| Some((self.name(entry.name), self.value(entry)?)))
            .collect()
    }

    /// Whether no element has a custom property.
    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        self.maps.capacity() * size_of::<(u32, u32)>()
            + self.sets.capacity() * size_of::<(u32, u32)>()
            + self.entries.capacity() * size_of::<FinalEntry>()
            + self.names.capacity()
            + self.name_ends.capacity() * size_of::<u32>()
            + self.text.capacity()
    }
}

/// True if every `var()` and `env()` in `values` is well formed: a custom
/// property name (for `env()`, an identifier), then nothing or a comma and
/// a fallback. A declaration with a malformed one is invalid.
pub(crate) fn references_are_valid(values: &[ComponentValue], arena: &CssArena) -> bool {
    let mut stack: Vec<&[ComponentValue]> = vec![values];
    while let Some(slice) = stack.pop() {
        for value in slice {
            match value {
                ComponentValue::Function { name, args } => {
                    let args = arena.values(*args);
                    let name = arena.str(*name);
                    let is_var = name.eq_ignore_ascii_case("var");
                    if (is_var || name.eq_ignore_ascii_case("env"))
                        && split_reference(args, arena, is_var).is_none()
                    {
                        return false;
                    }
                    stack.push(args);
                }
                ComponentValue::SimpleBlock { body, .. } => stack.push(arena.values(*body)),
                ComponentValue::Token(Token::BadString | Token::BadUrl) => return false,
                ComponentValue::Token(_) => {}
            }
        }
    }
    true
}

/// Splits the arguments of `var()` / `env()` into the name and the
/// fallback (the values after the first comma, if there is one).
fn split_reference<'v, 's>(
    args: &'v [ComponentValue],
    arena: &'s CssArena,
    is_var: bool,
) -> Option<(&'s str, Option<&'v [ComponentValue]>)> {
    let whitespace = ComponentValue::Token(Token::Whitespace);
    let mut index = 0;
    while args.get(index) == Some(&whitespace) {
        index += 1;
    }
    let Some(ComponentValue::Token(Token::Ident(name))) = args.get(index) else {
        return None;
    };
    let name = arena.str(*name);
    if is_var && !(name.starts_with("--") && name.len() > 2) {
        return None;
    }
    index += 1;
    // env() may be followed by integers (indices); skip them.
    loop {
        match args.get(index) {
            Some(value) if *value == whitespace => index += 1,
            Some(ComponentValue::Token(Token::Number(_))) if !is_var => index += 1,
            _ => break,
        }
    }
    match args.get(index) {
        None => Some((name, None)),
        Some(ComponentValue::Token(Token::Comma)) => Some((name, Some(&args[index + 1..]))),
        Some(_) => None,
    }
}

/// Copies component values from one arena into another, with everything
/// they refer to.
pub(crate) fn copy_values(
    values: &[ComponentValue],
    from: &CssArena,
    to: &mut CssArena,
) -> Vec<ComponentValue> {
    // The parser nests at most `feather_css::MAX_NESTING_DEPTH` deep, so
    // this recursion is bounded.
    let mut out = Vec::with_capacity(values.len());
    for value in values {
        out.push(match *value {
            ComponentValue::Token(token) => ComponentValue::Token(copy_token(token, from, to)),
            ComponentValue::Function { name, args } => {
                let inner = copy_values(from.values(args), from, to);
                ComponentValue::Function {
                    name: to.intern(from.str(name)),
                    args: to.push_values(&inner),
                }
            }
            ComponentValue::SimpleBlock { kind, body } => {
                let inner = copy_values(from.values(body), from, to);
                ComponentValue::SimpleBlock {
                    kind,
                    body: to.push_values(&inner),
                }
            }
        });
    }
    out
}

fn copy_token(token: Token, from: &CssArena, to: &mut CssArena) -> Token {
    let mut number = |id| {
        let value = from.number(id);
        let repr = to.intern(from.str(value.repr));
        to.push_number(NumericValue { repr, ..value })
    };
    match token {
        Token::Number(id) => Token::Number(number(id)),
        Token::Percentage(id) => Token::Percentage(number(id)),
        Token::Dimension { num, unit } => {
            let num = number(num);
            Token::Dimension {
                num,
                unit: to.intern(from.str(unit)),
            }
        }
        Token::Ident(id) => Token::Ident(to.intern(from.str(id))),
        Token::Function(id) => Token::Function(to.intern(from.str(id))),
        Token::AtKeyword(id) => Token::AtKeyword(to.intern(from.str(id))),
        Token::Hash(id) => Token::Hash(to.intern(from.str(id))),
        Token::IdHash(id) => Token::IdHash(to.intern(from.str(id))),
        Token::String(id) => Token::String(to.intern(from.str(id))),
        Token::UnterminatedString(id) => Token::UnterminatedString(to.intern(from.str(id))),
        Token::Url(id) => Token::Url(to.intern(from.str(id))),
        Token::UnterminatedUrl(id) => Token::UnterminatedUrl(to.intern(from.str(id))),
        other => other,
    }
}

/// How deep blocks and functions nest in `values`; 0 for plain tokens.
pub(crate) fn nesting_depth(values: &[ComponentValue], arena: &CssArena) -> usize {
    let mut deepest = 0;
    let mut stack: Vec<(&[ComponentValue], usize)> = vec![(values, 0)];
    while let Some((slice, depth)) = stack.pop() {
        for value in slice {
            match value {
                ComponentValue::Function { args, .. } => {
                    deepest = deepest.max(depth + 1);
                    stack.push((arena.values(*args), depth + 1));
                }
                ComponentValue::SimpleBlock { body, .. } => {
                    deepest = deepest.max(depth + 1);
                    stack.push((arena.values(*body), depth + 1));
                }
                ComponentValue::Token(_) => {}
            }
        }
    }
    deepest
}

/// Removes white space from both ends.
pub(crate) fn trim(mut values: &[ComponentValue]) -> &[ComponentValue] {
    let whitespace = ComponentValue::Token(Token::Whitespace);
    while values.first() == Some(&whitespace) {
        values = &values[1..];
    }
    while values.last() == Some(&whitespace) {
        values = &values[..values.len() - 1];
    }
    values
}

/// A custom property declared on the element being resolved.
pub(crate) struct OwnProperty {
    pub name: Sym,
    /// The declared tokens, in the cascade's arena.
    pub tokens: CvRange,
    /// The tokens contain `var()` or `env()`.
    pub has_references: bool,
    state: State,
    in_cycle: bool,
}

impl OwnProperty {
    pub(crate) fn new(name: Sym, tokens: CvRange, has_references: bool) -> OwnProperty {
        OwnProperty {
            name,
            tokens,
            has_references,
            state: State::Waiting,
            in_cycle: false,
        }
    }

    /// `--name: initial`: the property has no value here, whatever the
    /// parent has.
    pub(crate) fn invalid(name: Sym) -> OwnProperty {
        OwnProperty {
            name,
            tokens: CvRange::EMPTY,
            has_references: false,
            state: State::Done(None),
            in_cycle: false,
        }
    }
}

#[derive(Clone, Copy)]
enum State {
    Waiting,
    /// Being resolved; the number is its position on the stack.
    Resolving,
    Done(VarValue),
}

/// Substitutes `var()` in the custom properties an element declares
/// (which may refer to each other) and in its other properties.
pub(crate) struct Resolver<'a> {
    pub arena: &'a mut CssArena,
    pub names: &'a Names,
    pub maps: &'a mut VarMaps,
    /// The map lookups fall back to: the parent's while the element's own
    /// properties are resolved, the element's own afterwards.
    pub inherited: u32,
    /// The element's own declarations, sorted by name.
    pub own: Vec<OwnProperty>,
    stack: Vec<usize>,
}

impl<'a> Resolver<'a> {
    pub(crate) fn new(
        arena: &'a mut CssArena,
        names: &'a Names,
        maps: &'a mut VarMaps,
        inherited: u32,
        mut own: Vec<OwnProperty>,
    ) -> Resolver<'a> {
        own.sort_by_key(|property| property.name);
        Resolver {
            arena,
            names,
            maps,
            inherited,
            own,
            stack: Vec::new(),
        }
    }

    /// Resolves every own property, giving `(name, value)` for the map.
    pub(crate) fn resolve_own(&mut self) -> Vec<(Sym, VarValue)> {
        for index in 0..self.own.len() {
            self.resolve(index);
        }
        self.own
            .iter()
            .map(|property| {
                let value = match property.state {
                    State::Done(value) => value,
                    _ => None,
                };
                (property.name, value)
            })
            .collect()
    }

    fn resolve(&mut self, index: usize) -> VarValue {
        let property = self.own.get(index)?;
        match property.state {
            State::Done(value) => return value,
            State::Resolving => {
                // A cycle: everything on the stack from this property up
                // is part of it and becomes invalid.
                let start = self
                    .stack
                    .iter()
                    .position(|entry| *entry == index)
                    .unwrap_or(0);
                for position in start..self.stack.len() {
                    let member = self.stack[position];
                    if let Some(property) = self.own.get_mut(member) {
                        property.in_cycle = true;
                    }
                }
                return None;
            }
            State::Waiting => {}
        }
        let tokens = property.tokens;
        if !property.has_references {
            self.own[index].state = State::Done(Some(tokens));
            return Some(tokens);
        }
        if self.stack.len() >= MAX_REFERENCE_DEPTH {
            self.own[index].state = State::Done(None);
            return None;
        }
        self.own[index].state = State::Resolving;
        self.stack.push(index);
        let source = self.arena.values(tokens).to_vec();
        let mut out = Vec::with_capacity(source.len());
        let ok = self.substitute(&source, &mut out, 0)
            && nesting_depth(&out, self.arena) <= MAX_VALUE_NESTING;
        self.stack.pop();
        let value = if ok && !self.own[index].in_cycle {
            let trimmed = trim(&out);
            Some(self.arena.push_values(trimmed))
        } else {
            None
        };
        self.own[index].state = State::Done(value);
        value
    }

    fn lookup(&mut self, name: &str) -> VarValue {
        let sym = self.names.get(name)?;
        if let Ok(index) = self
            .own
            .binary_search_by_key(&sym, |property| property.name)
        {
            return self.resolve(index);
        }
        self.maps.get(self.inherited, sym)
    }

    /// Replaces every `var()` and `env()` in `values`, appending the result
    /// to `out`. False if the value is invalid at computed-value time.
    pub(crate) fn substitute(
        &mut self,
        values: &[ComponentValue],
        out: &mut Vec<ComponentValue>,
        depth: usize,
    ) -> bool {
        // `values` nest at most as deep as the parser allows, and
        // fallbacks add one level per `var()`.
        if depth > 512 {
            return false;
        }
        for value in values {
            if out.len() > MAX_VALUE_LENGTH {
                return false;
            }
            match *value {
                ComponentValue::Function { name, args } => {
                    let function = self.arena.str(name);
                    let is_var = function.eq_ignore_ascii_case("var");
                    let is_env = function.eq_ignore_ascii_case("env");
                    if is_var || is_env {
                        let args = self.arena.values(args).to_vec();
                        let Some((reference, fallback)) =
                            split_reference(&args, self.arena, is_var)
                        else {
                            return false;
                        };
                        let found = if is_var {
                            let reference = reference.to_string();
                            self.lookup(&reference)
                        } else {
                            let reference = reference.to_ascii_lowercase();
                            self.environment(&reference)
                        };
                        match (found, fallback) {
                            (Some(range), _) => {
                                let count = range.len();
                                if count > self.maps.budget {
                                    return false;
                                }
                                self.maps.budget -= count;
                                out.extend_from_slice(self.arena.values(range));
                            }
                            (None, Some(fallback)) => {
                                if !self.substitute(fallback, out, depth + 1) {
                                    return false;
                                }
                            }
                            (None, None) => return false,
                        }
                        continue;
                    }
                    let inner = self.arena.values(args);
                    if contains_reference(inner, self.arena) {
                        let inner = inner.to_vec();
                        let mut replaced = Vec::with_capacity(inner.len());
                        if !self.substitute(&inner, &mut replaced, depth + 1) {
                            return false;
                        }
                        out.push(ComponentValue::Function {
                            name,
                            args: self.arena.push_values(&replaced),
                        });
                    } else {
                        out.push(*value);
                    }
                }
                ComponentValue::SimpleBlock { kind, body } => {
                    let inner = self.arena.values(body);
                    if contains_reference(inner, self.arena) {
                        let inner = inner.to_vec();
                        let mut replaced = Vec::with_capacity(inner.len());
                        if !self.substitute(&inner, &mut replaced, depth + 1) {
                            return false;
                        }
                        out.push(ComponentValue::SimpleBlock {
                            kind,
                            body: self.arena.push_values(&replaced),
                        });
                    } else {
                        out.push(*value);
                    }
                }
                ComponentValue::Token(_) => out.push(*value),
            }
        }
        out.len() <= MAX_VALUE_LENGTH
    }

    /// The environment variables: the safe area insets, which are zero on
    /// a rectangular window.
    fn environment(&mut self, name: &str) -> VarValue {
        if !name.starts_with("safe-area-inset-") {
            return None;
        }
        let repr = self.arena.intern("0");
        let num = self.arena.push_number(NumericValue {
            value: 0.0,
            repr,
            is_integer: true,
        });
        let unit = self.arena.intern("px");
        Some(
            self.arena
                .push_values(&[ComponentValue::Token(Token::Dimension { num, unit })]),
        )
    }
}

fn contains_reference(values: &[ComponentValue], arena: &CssArena) -> bool {
    crate::parse::has_substitution(values, arena)
}

/// Writes component values back as CSS text (CSS Syntax 3, section 9).
pub(crate) fn serialize(values: &[ComponentValue], arena: &CssArena, out: &mut String) {
    serialize_at(values, arena, out, 0);
}

fn serialize_at(values: &[ComponentValue], arena: &CssArena, out: &mut String, depth: usize) {
    if depth > 600 {
        return;
    }
    let mut previous: Option<Kind> = None;
    for value in values {
        let kind = kind_of(value);
        // Two tokens that would read as one if written back to back are
        // kept apart by an empty comment.
        if let Some(previous) = previous
            && needs_separator(previous, kind)
        {
            out.push_str("/**/");
        }
        previous = Some(kind);
        match *value {
            ComponentValue::Token(token) => serialize_token(token, arena, out),
            ComponentValue::Function { name, args } => {
                serialize_identifier(arena.str(name), out);
                out.push('(');
                serialize_at(arena.values(args), arena, out, depth + 1);
                out.push(')');
            }
            ComponentValue::SimpleBlock { kind, body } => {
                let (open, close) = match kind {
                    feather_css::BlockKind::Curly => ('{', '}'),
                    feather_css::BlockKind::Square => ('[', ']'),
                    feather_css::BlockKind::Paren => ('(', ')'),
                };
                out.push(open);
                serialize_at(arena.values(body), arena, out, depth + 1);
                out.push(close);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Ident,
    AtKeyword,
    Hash,
    Dimension,
    Number,
    Percentage,
    Function,
    Url,
    OpenParen,
    Delim(char),
    Cdc,
    Other,
}

fn kind_of(value: &ComponentValue) -> Kind {
    match value {
        ComponentValue::Function { .. } => Kind::Function,
        ComponentValue::SimpleBlock {
            kind: feather_css::BlockKind::Paren,
            ..
        } => Kind::OpenParen,
        ComponentValue::SimpleBlock { .. } => Kind::Other,
        ComponentValue::Token(token) => match token {
            Token::Ident(_) => Kind::Ident,
            Token::AtKeyword(_) => Kind::AtKeyword,
            Token::Hash(_) | Token::IdHash(_) => Kind::Hash,
            Token::Dimension { .. } => Kind::Dimension,
            Token::Number(_) => Kind::Number,
            Token::Percentage(_) => Kind::Percentage,
            Token::Function(_) => Kind::Function,
            Token::Url(_) | Token::UnterminatedUrl(_) | Token::BadUrl => Kind::Url,
            Token::OpenParen => Kind::OpenParen,
            Token::Delim(c) => Kind::Delim(*c),
            Token::Cdc => Kind::Cdc,
            _ => Kind::Other,
        },
    }
}

/// The table of CSS Syntax 3, section 9: pairs that need a comment between
/// them to survive a round trip.
fn needs_separator(first: Kind, second: Kind) -> bool {
    let word_like = matches!(
        second,
        Kind::Ident
            | Kind::Function
            | Kind::Url
            | Kind::Number
            | Kind::Percentage
            | Kind::Dimension
    ) || second == Kind::Delim('-')
        || second == Kind::Cdc;
    match first {
        Kind::Ident => word_like || second == Kind::OpenParen,
        Kind::AtKeyword | Kind::Hash | Kind::Dimension => word_like,
        Kind::Delim('#') | Kind::Delim('-') => word_like,
        Kind::Number => {
            matches!(
                second,
                Kind::Ident
                    | Kind::Function
                    | Kind::Url
                    | Kind::Number
                    | Kind::Percentage
                    | Kind::Dimension
            ) || second == Kind::Delim('%')
        }
        Kind::Delim('@') => {
            matches!(second, Kind::Ident | Kind::Function | Kind::Url) || second == Kind::Delim('-')
        }
        Kind::Delim('.') | Kind::Delim('+') => {
            matches!(second, Kind::Number | Kind::Percentage | Kind::Dimension)
        }
        Kind::Delim('/') => second == Kind::Delim('*'),
        _ => false,
    }
}

fn serialize_token(token: Token, arena: &CssArena, out: &mut String) {
    match token {
        Token::Ident(name) => serialize_identifier(arena.str(name), out),
        Token::Function(name) => {
            serialize_identifier(arena.str(name), out);
            out.push('(');
        }
        Token::AtKeyword(name) => {
            out.push('@');
            serialize_identifier(arena.str(name), out);
        }
        Token::Hash(name) | Token::IdHash(name) => {
            out.push('#');
            serialize_name(arena.str(name), out);
        }
        Token::String(text) | Token::UnterminatedString(text) => {
            serialize_string(arena.str(text), out);
        }
        Token::BadString => out.push_str("\"\""),
        Token::Url(address) | Token::UnterminatedUrl(address) => {
            out.push_str("url(");
            serialize_string(arena.str(address), out);
            out.push(')');
        }
        Token::BadUrl => out.push_str("url()"),
        Token::Delim(c) => {
            out.push(c);
            if c == '\\' {
                out.push('\n');
            }
        }
        Token::Number(id) => out.push_str(arena.str(arena.number(id).repr)),
        Token::Percentage(id) => {
            out.push_str(arena.str(arena.number(id).repr));
            out.push('%');
        }
        Token::Dimension { num, unit } => {
            out.push_str(arena.str(arena.number(num).repr));
            let unit = arena.str(unit);
            // A unit that reads as an exponent would change the number.
            if unit.starts_with(['e', 'E'])
                && unit[1..].starts_with(|c: char| c.is_ascii_digit() || c == '-' || c == '+')
            {
                out.push_str("\\65 ");
                serialize_name(&unit[1..], out);
            } else {
                serialize_identifier(unit, out);
            }
        }
        Token::UnicodeRange { start, end } => {
            if start == end {
                out.push_str(&format!("U+{start:X}"));
            } else {
                out.push_str(&format!("U+{start:X}-{end:X}"));
            }
        }
        Token::IncludeMatch => out.push_str("~="),
        Token::DashMatch => out.push_str("|="),
        Token::PrefixMatch => out.push_str("^="),
        Token::SuffixMatch => out.push_str("$="),
        Token::SubstringMatch => out.push_str("*="),
        Token::Column => out.push_str("||"),
        Token::Whitespace => out.push(' '),
        Token::Cdo => out.push_str("<!--"),
        Token::Cdc => out.push_str("-->"),
        Token::Colon => out.push(':'),
        Token::Semicolon => out.push(';'),
        Token::Comma => out.push(','),
        Token::OpenSquare => out.push('['),
        Token::CloseSquare => out.push(']'),
        Token::OpenParen => out.push('('),
        Token::CloseParen => out.push(')'),
        Token::OpenCurly => out.push('{'),
        Token::CloseCurly => out.push('}'),
    }
}

/// CSSOM "serialize an identifier".
pub(crate) fn serialize_identifier(name: &str, out: &mut String) {
    let mut chars = name.chars().enumerate().peekable();
    let starts_with_dash = name.starts_with('-');
    while let Some((index, c)) = chars.next() {
        let digit_needs_escape =
            c.is_ascii_digit() && (index == 0 || (index == 1 && starts_with_dash));
        if c == '\0' {
            out.push('\u{FFFD}');
        } else if ('\u{1}'..='\u{1F}').contains(&c) || c == '\u{7F}' || digit_needs_escape {
            out.push_str(&format!("\\{:x} ", c as u32));
        } else if index == 0 && c == '-' && chars.peek().is_none() {
            out.push_str("\\-");
        } else if c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii() {
            out.push(c);
        } else {
            out.push('\\');
            out.push(c);
        }
    }
}

/// The name part of a hash token: like an identifier, but a leading digit
/// needs no escape.
fn serialize_name(name: &str, out: &mut String) {
    for c in name.chars() {
        if c == '\0' {
            out.push('\u{FFFD}');
        } else if ('\u{1}'..='\u{1F}').contains(&c) || c == '\u{7F}' {
            out.push_str(&format!("\\{:x} ", c as u32));
        } else if c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii() {
            out.push(c);
        } else {
            out.push('\\');
            out.push(c);
        }
    }
}

/// CSSOM "serialize a string".
pub(crate) fn serialize_string(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '\0' => out.push('\u{FFFD}'),
            '\u{1}'..='\u{1F}' | '\u{7F}' => out.push_str(&format!("\\{:x} ", c as u32)),
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(text: &str) -> String {
        let list = feather_css::parse_component_value_list(text);
        let mut out = String::new();
        serialize(list.slice(), &list.arena, &mut out);
        out
    }

    #[test]
    fn serialization() {
        assert_eq!(round_trip("1px solid red"), "1px solid red");
        assert_eq!(round_trip("calc( 1px + 2% )"), "calc( 1px + 2% )");
        assert_eq!(round_trip("'a\"b'"), "\"a\\\"b\"");
        assert_eq!(round_trip("url(x.png)"), "url(\"x.png\")");
        assert_eq!(round_trip("a/**/b"), "a/**/b");
        assert_eq!(round_trip("1/**/2"), "1/**/2");
        assert_eq!(round_trip("#fff #123"), "#fff #123");
        assert_eq!(round_trip("[a=b]{c:d}"), "[a=b]{c:d}");
        assert_eq!(round_trip("1e3 1.5E-2em"), "1e3 1.5E-2em");
    }

    #[test]
    fn copying_between_arenas() {
        let list = feather_css::parse_component_value_list("a(b 1px, [c 50%] \"s\") #x");
        let mut other = CssArena::new();
        let copied = copy_values(list.slice(), &list.arena, &mut other);
        let mut out = String::new();
        serialize(&copied, &other, &mut out);
        assert_eq!(out, "a(b 1px, [c 50%] \"s\") #x");
    }

    #[test]
    fn reference_syntax() {
        let check = |text: &str| {
            let list = feather_css::parse_component_value_list(text);
            references_are_valid(list.slice(), &list.arena)
        };
        assert!(check("var(--a)"));
        assert!(check("var( --a )"));
        assert!(check("var(--a,)"));
        assert!(check("var(--a, 1px 2px)"));
        assert!(check("calc(var(--a) + var(--b, var(--c)))"));
        assert!(check("env(safe-area-inset-top, 0px)"));
        assert!(!check("var()"));
        assert!(!check("var(a)"));
        assert!(!check("var(--)"));
        assert!(!check("var(--a b)"));
        assert!(!check("var(--a, var(b))"));
        assert!(!check("calc(1px + var(1))"));
    }
}
