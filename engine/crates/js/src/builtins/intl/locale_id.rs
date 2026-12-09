//! Unicode BCP 47 locale identifiers (UTS 35, section 3) as ECMA-402 uses
//! them: the structural check of IsStructurallyValidLanguageTag and the
//! canonical form of CanonicalizeUnicodeLocaleId, with CLDR's alias data
//! read from ICU (`metadata` and `keyTypeData` resources), never copied
//! into this crate.

use std::collections::HashMap;
use std::sync::OnceLock;

/// A language identifier: `language(-script)?(-region)?(-variant)*`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LanguageId {
    /// Lowercase, 2-3 or 5-8 letters ("und" for none).
    pub language: String,
    /// Titlecase, 4 letters.
    pub script: Option<String>,
    /// Uppercase letters or 3 digits.
    pub region: Option<String>,
    /// Lowercase, in canonical order once canonicalized.
    pub variants: Vec<String>,
}

/// A `-t-` extension: the transformed language and the fields.
pub(crate) type Transformed = (Option<LanguageId>, Vec<(String, String)>);

/// A whole locale identifier with its extensions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct LocaleId {
    pub id: LanguageId,
    /// `-u-` attributes.
    pub attributes: Vec<String>,
    /// `-u-` keywords: key and value ("" for a key alone, which means true).
    pub keywords: Vec<(String, String)>,
    /// Whether a `-u-` extension was there at all.
    pub has_unicode: bool,
    /// `-t-`: the transformed language (lowercase) and the fields.
    pub transformed: Option<Transformed>,
    /// Other extensions: singleton and the rest of the extension.
    pub others: Vec<(u8, String)>,
    /// `-x-...` without the `x-`.
    pub private_use: Option<String>,
}

fn is_alpha(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphabetic())
}

fn is_digit(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_alnum(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub(crate) fn is_language_subtag(s: &str) -> bool {
    is_alpha(s) && (matches!(s.len(), 2 | 3) || (5..=8).contains(&s.len()))
}

pub(crate) fn is_script_subtag(s: &str) -> bool {
    is_alpha(s) && s.len() == 4
}

pub(crate) fn is_region_subtag(s: &str) -> bool {
    (is_alpha(s) && s.len() == 2) || (is_digit(s) && s.len() == 3)
}

pub(crate) fn is_variant_subtag(s: &str) -> bool {
    is_alnum(s)
        && ((5..=8).contains(&s.len())
            || (s.len() == 4 && s.as_bytes()[0].is_ascii_digit()))
}

/// `uvalue`: `alphanum{3,8}(-alphanum{3,8})*`.
pub(crate) fn is_type_sequence(s: &str) -> bool {
    !s.is_empty()
        && s.split('-')
            .all(|part| is_alnum(part) && (3..=8).contains(&part.len()))
}

fn is_key(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 2 && b[0].is_ascii_alphanumeric() && b[1].is_ascii_alphabetic()
}

fn is_tkey(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 2 && b[0].is_ascii_alphabetic() && b[1].is_ascii_digit()
}

fn title(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, c) in s.chars().enumerate() {
        if i == 0 {
            out.push(c.to_ascii_uppercase());
        } else {
            out.push(c.to_ascii_lowercase());
        }
    }
    out
}

/// Parses a language id from `parts` starting at `*at`; `allow_bare_start`
/// lets the language be absent (only for tlang it may not be).
fn parse_language_id(parts: &[&str], at: &mut usize) -> Option<LanguageId> {
    let first = parts.get(*at)?;
    if !is_language_subtag(first) {
        return None;
    }
    let mut id = LanguageId {
        language: first.to_ascii_lowercase(),
        ..LanguageId::default()
    };
    *at += 1;
    if let Some(p) = parts.get(*at)
        && is_script_subtag(p)
    {
        id.script = Some(title(p));
        *at += 1;
    }
    if let Some(p) = parts.get(*at)
        && is_region_subtag(p)
    {
        id.region = Some(p.to_ascii_uppercase());
        *at += 1;
    }
    while let Some(p) = parts.get(*at) {
        if !is_variant_subtag(p) {
            break;
        }
        let v = p.to_ascii_lowercase();
        if id.variants.contains(&v) {
            return None;
        }
        id.variants.push(v);
        *at += 1;
    }
    Some(id)
}

impl LanguageId {
    /// Parses a whole `unicode_language_id` (no extensions).
    pub(crate) fn parse(text: &str) -> Option<LanguageId> {
        if text.is_empty() || !text.is_ascii() {
            return None;
        }
        let parts: Vec<&str> = text.split('-').collect();
        let mut at = 0;
        let id = parse_language_id(&parts, &mut at)?;
        (at == parts.len()).then_some(id)
    }

    pub(crate) fn write(&self, out: &mut String) {
        out.push_str(&self.language);
        if let Some(s) = &self.script {
            out.push('-');
            out.push_str(s);
        }
        if let Some(r) = &self.region {
            out.push('-');
            out.push_str(r);
        }
        for v in &self.variants {
            out.push('-');
            out.push_str(v);
        }
    }

    pub(crate) fn to_tag(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }
}

impl LocaleId {
    /// IsStructurallyValidLanguageTag, and the parse of the tag. Case is
    /// normalized; nothing else is canonicalized yet.
    pub(crate) fn parse(text: &str) -> Option<LocaleId> {
        if text.is_empty() || text.len() > 1024 || !text.is_ascii() {
            return None;
        }
        let parts: Vec<&str> = text.split('-').collect();
        if parts.iter().any(|p| p.is_empty() || p.len() > 8 || !is_alnum(p)) {
            return None;
        }
        let mut at = 0;
        let id = parse_language_id(&parts, &mut at)?;
        let mut locale = LocaleId {
            id,
            ..LocaleId::default()
        };
        let mut seen: Vec<u8> = Vec::new();
        while at < parts.len() {
            let singleton = parts[at];
            if singleton.len() != 1 {
                return None;
            }
            let s = singleton.as_bytes()[0].to_ascii_lowercase();
            if s == b'x' {
                at += 1;
                let rest = &parts[at..];
                if rest.is_empty() || rest.iter().any(|p| p.is_empty() || p.len() > 8) {
                    return None;
                }
                locale.private_use = Some(rest.join("-").to_ascii_lowercase());
                return Some(locale);
            }
            if seen.contains(&s) {
                return None;
            }
            seen.push(s);
            at += 1;
            match s {
                b'u' => {
                    locale.has_unicode = true;
                    let start = at;
                    while let Some(p) = parts.get(at)
                        && p.len() >= 3
                        && p.len() <= 8
                    {
                        locale.attributes.push(p.to_ascii_lowercase());
                        at += 1;
                    }
                    while let Some(p) = parts.get(at) {
                        if !is_key(p) {
                            break;
                        }
                        let key = p.to_ascii_lowercase();
                        at += 1;
                        let mut value: Vec<String> = Vec::new();
                        while let Some(v) = parts.get(at)
                            && (3..=8).contains(&v.len())
                        {
                            value.push(v.to_ascii_lowercase());
                            at += 1;
                        }
                        locale.keywords.push((key, value.join("-")));
                    }
                    if at == start {
                        return None;
                    }
                }
                b't' => {
                    let mut tlang = None;
                    if let Some(p) = parts.get(at)
                        && is_language_subtag(p)
                    {
                        let mut lang = parse_language_id(&parts, &mut at)?;
                        lang.language = lang.language.to_ascii_lowercase();
                        tlang = Some(lang);
                    }
                    let mut fields = Vec::new();
                    while let Some(p) = parts.get(at) {
                        if !is_tkey(p) {
                            break;
                        }
                        let key = p.to_ascii_lowercase();
                        at += 1;
                        let mut value: Vec<String> = Vec::new();
                        while let Some(v) = parts.get(at)
                            && (3..=8).contains(&v.len())
                        {
                            value.push(v.to_ascii_lowercase());
                            at += 1;
                        }
                        if value.is_empty() {
                            return None;
                        }
                        fields.push((key, value.join("-")));
                    }
                    if tlang.is_none() && fields.is_empty() {
                        return None;
                    }
                    locale.transformed = Some((tlang, fields));
                }
                _ => {
                    let mut value: Vec<String> = Vec::new();
                    while let Some(v) = parts.get(at)
                        && (2..=8).contains(&v.len())
                    {
                        value.push(v.to_ascii_lowercase());
                        at += 1;
                    }
                    if value.is_empty() {
                        return None;
                    }
                    locale.others.push((s, value.join("-")));
                }
            }
        }
        Some(locale)
    }

    /// The tag in the order its parts are kept (canonical once
    /// [`LocaleId::canonicalize`] ran).
    pub(crate) fn to_tag(&self) -> String {
        let mut out = String::new();
        self.id.write(&mut out);
        let mut exts: Vec<(u8, String)> = self.others.clone();
        if let Some((tlang, fields)) = &self.transformed {
            let mut t = String::new();
            if let Some(lang) = tlang {
                let mut l = String::new();
                lang.write(&mut l);
                t.push_str(&l.to_ascii_lowercase());
            }
            for (k, v) in fields {
                if !t.is_empty() {
                    t.push('-');
                }
                t.push_str(k);
                t.push('-');
                t.push_str(v);
            }
            exts.push((b't', t));
        }
        if self.has_unicode && (!self.attributes.is_empty() || !self.keywords.is_empty()) {
            let mut u = String::new();
            for a in &self.attributes {
                if !u.is_empty() {
                    u.push('-');
                }
                u.push_str(a);
            }
            for (k, v) in &self.keywords {
                if !u.is_empty() {
                    u.push('-');
                }
                u.push_str(k);
                if !v.is_empty() {
                    u.push('-');
                    u.push_str(v);
                }
            }
            exts.push((b'u', u));
        }
        exts.sort_by(|a, b| a.0.cmp(&b.0));
        for (s, body) in exts {
            out.push('-');
            out.push(s as char);
            out.push('-');
            out.push_str(&body);
        }
        if let Some(pu) = &self.private_use {
            out.push_str("-x-");
            out.push_str(pu);
        }
        out
    }

    /// CanonicalizeUnicodeLocaleId: aliases replaced, variants, extensions,
    /// attributes and keywords in canonical order, keyword values
    /// canonicalized.
    pub(crate) fn canonicalize(&mut self) {
        canonicalize_language_id(&mut self.id);
        // -u-: attributes sorted without duplicates; keywords sorted by key,
        // the first of duplicates kept; values canonicalized, "true" removed.
        self.attributes.sort();
        self.attributes.dedup();
        let mut keywords: Vec<(String, String)> = Vec::new();
        for (k, v) in std::mem::take(&mut self.keywords) {
            if keywords.iter().any(|(have, _)| *have == k) {
                continue;
            }
            let v = canonicalize_uvalue(&k, &v);
            keywords.push((k, v));
        }
        keywords.sort_by(|a, b| a.0.cmp(&b.0));
        self.keywords = keywords;
        if let Some((tlang, fields)) = &mut self.transformed {
            if let Some(lang) = tlang {
                canonicalize_language_id(lang);
            }
            for (k, v) in fields.iter_mut() {
                if k == "m0" && v == "names" {
                    *v = "prprname".to_string();
                }
            }
            fields.sort_by(|a, b| a.0.cmp(&b.0));
        }
        self.others.sort_by(|a, b| a.0.cmp(&b.0));
    }

    /// The value of the `-u-` keyword `key`, if present ("" means true).
    pub(crate) fn keyword(&self, key: &str) -> Option<&str> {
        self.keywords
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// The tag without its `-u-` extension.
    pub(crate) fn without_unicode(&self) -> String {
        let mut copy = self.clone();
        copy.has_unicode = false;
        copy.attributes.clear();
        copy.keywords.clear();
        copy.to_tag()
    }

    /// Sets (or with `None` removes) a `-u-` keyword.
    pub(crate) fn set_keyword(&mut self, key: &str, value: Option<&str>) {
        self.keywords.retain(|(k, _)| k != key);
        if let Some(v) = value {
            let v = if v == "true" { "" } else { v };
            self.keywords.push((key.to_string(), v.to_string()));
            self.keywords.sort_by(|a, b| a.0.cmp(&b.0));
            self.has_unicode = true;
        }
    }
}

/// IsStructurallyValidLanguageTag + CanonicalizeUnicodeLocaleId. `None`:
/// not a valid tag.
pub(crate) fn canonicalize_tag(tag: &str) -> Option<String> {
    let mut locale = LocaleId::parse(tag)?;
    locale.canonicalize();
    Some(locale.to_tag())
}

// ----- CLDR alias data, read from ICU once -----

struct LanguageRule {
    language: String,
    script: Option<String>,
    region: Option<String>,
    variants: Vec<String>,
    replacement: LanguageId,
}

struct Aliases {
    language: Vec<LanguageRule>,
    script: HashMap<String, String>,
    territory: HashMap<String, Vec<String>>,
    variant: HashMap<String, String>,
    subdivision: HashMap<String, String>,
    tz_bcp: HashMap<String, String>,
    tz_legacy: HashMap<String, String>,
    tz_map: HashMap<String, String>,
    calendar: HashMap<String, String>,
}

fn pairs(bundle: &str, path: &str) -> Vec<(String, String)> {
    let list = feather_icu::intl::resource_pairs(bundle, path).unwrap_or_default();
    list.chunks(2)
        .filter_map(|c| match c {
            [k, v] => Some((k.clone(), v.clone())),
            _ => None,
        })
        .collect()
}

/// An ICU locale id (`sr_Latn`, `und_hepburn_heploc`) as a rule.
fn icu_id(text: &str) -> Option<LanguageId> {
    let parts: Vec<&str> = text.split('_').collect();
    let language = parts.first()?.to_ascii_lowercase();
    if !is_alpha(&language) {
        return None;
    }
    let mut id = LanguageId {
        language,
        ..LanguageId::default()
    };
    for p in &parts[1..] {
        if is_script_subtag(p) && id.script.is_none() && id.region.is_none() && id.variants.is_empty()
        {
            id.script = Some(title(p));
        } else if is_region_subtag(p) && id.region.is_none() && id.variants.is_empty() {
            id.region = Some(p.to_ascii_uppercase());
        } else if is_variant_subtag(p) {
            id.variants.push(p.to_ascii_lowercase());
        } else {
            return None;
        }
    }
    Some(id)
}

fn aliases() -> &'static Aliases {
    static DATA: OnceLock<Aliases> = OnceLock::new();
    DATA.get_or_init(|| {
        let mut language = Vec::new();
        for (k, v) in pairs("metadata", "alias/language") {
            let (Some(from), Some(to)) = (icu_id(&k), icu_id(&v)) else {
                continue;
            };
            if !is_language_subtag(&from.language) && from.language != "und" {
                continue;
            }
            language.push(LanguageRule {
                language: from.language,
                script: from.script,
                region: from.region,
                variants: from.variants,
                replacement: to,
            });
        }
        // Most specific rules first: more variants, then a region, then a
        // script, then a language that is not "und".
        language.sort_by_key(|r| {
            (
                std::cmp::Reverse(r.variants.len()),
                r.region.is_none(),
                r.script.is_none(),
                r.language == "und",
            )
        });
        let script = pairs("metadata", "alias/script").into_iter().collect();
        let territory = pairs("metadata", "alias/territory")
            .into_iter()
            .map(|(k, v)| (k, v.split(' ').map(str::to_string).collect()))
            .collect();
        let variant = pairs("metadata", "alias/variant")
            .into_iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), v.to_ascii_lowercase()))
            .collect();
        let subdivision = pairs("metadata", "alias/subdivision")
            .into_iter()
            .map(|(k, v)| {
                let first = v.split(' ').next().unwrap_or("").to_ascii_lowercase();
                (k.to_ascii_lowercase(), first)
            })
            .collect();
        let tz_bcp = pairs("keyTypeData", "bcpTypeAlias/tz").into_iter().collect();
        let tz_legacy = pairs("keyTypeData", "typeAlias/timezone")
            .into_iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), v.replace('/', ":")))
            .collect();
        let tz_map = pairs("keyTypeData", "typeMap/timezone")
            .into_iter()
            .map(|(k, v)| (k.to_ascii_lowercase(), v))
            .collect();
        let calendar = pairs("keyTypeData", "bcpTypeAlias/ca").into_iter().collect();
        Aliases {
            language,
            script,
            territory,
            variant,
            subdivision,
            tz_bcp,
            tz_legacy,
            tz_map,
            calendar,
        }
    })
}

/// UTS 35 Annex C: replaces aliases until none applies.
pub(crate) fn canonicalize_language_id(id: &mut LanguageId) {
    let data = aliases();
    for _ in 0..16 {
        let mut changed = false;
        // Language rules.
        if let Some(rule) = data.language.iter().find(|r| {
            (r.language == "und" || r.language == id.language)
                && r.script.as_ref().is_none_or(|s| id.script.as_ref() == Some(s))
                && r.region.as_ref().is_none_or(|g| id.region.as_ref() == Some(g))
                && r.variants.iter().all(|v| id.variants.contains(v))
                && !(r.language == "und" && r.script.is_none() && r.region.is_none() && r.variants.is_empty())
        }) {
            let rep = &rule.replacement;
            if rep.language != "und" {
                id.language = rep.language.clone();
            }
            if rule.script.is_some() || (id.script.is_none() && rep.script.is_some()) {
                id.script = rep.script.clone();
            }
            if rule.region.is_some() || (id.region.is_none() && rep.region.is_some()) {
                id.region = rep.region.clone();
            }
            id.variants.retain(|v| !rule.variants.contains(v));
            for v in &rep.variants {
                if !id.variants.contains(v) {
                    id.variants.push(v.clone());
                }
            }
            changed = true;
        }
        if let Some(script) = &id.script
            && let Some(rep) = data.script.get(script)
        {
            id.script = Some(rep.clone());
            changed = true;
        }
        if let Some(region) = id.region.clone()
            && let Some(reps) = data.territory.get(&region)
        {
            let chosen = if reps.len() == 1 {
                reps[0].clone()
            } else {
                // The likely region of the language and script, if listed.
                let mut probe = LanguageId {
                    language: id.language.clone(),
                    script: id.script.clone(),
                    ..LanguageId::default()
                };
                probe.region = None;
                let likely = feather_icu::maximize_locale(&probe.to_tag())
                    .ok()
                    .and_then(|t| LanguageId::parse(&t))
                    .and_then(|l| l.region);
                match likely {
                    Some(r) if reps.contains(&r) => r,
                    _ => reps[0].clone(),
                }
            };
            if chosen != region {
                id.region = Some(chosen);
                changed = true;
            }
        }
        for i in 0..id.variants.len() {
            if let Some(rep) = data.variant.get(&id.variants[i]) {
                id.variants[i] = rep.clone();
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    id.variants.sort();
    id.variants.dedup();
}

/// The canonical value of the `-u-` keyword `key` (UTS 35 section 3.2.1:
/// aliases replaced, "true" and "yes" removed).
pub(crate) fn canonicalize_uvalue(key: &str, value: &str) -> String {
    let data = aliases();
    let v = value.to_ascii_lowercase();
    let mapped: String = match key {
        "ca" => match v.as_str() {
            "ethiopic-amete-alem" => "ethioaa".to_string(),
            "islamicc" => "islamic-civil".to_string(),
            _ => data.calendar.get(&v).cloned().unwrap_or(v),
        },
        "ks" => match v.as_str() {
            "primary" => "level1",
            "secondary" => "level2",
            "tertiary" => "level3",
            "quaternary" | "quarternary" => "level4",
            "identical" => "identic",
            other => other,
        }
        .to_string(),
        "ms" => if v == "imperial" { "uksystem".to_string() } else { v },
        "kb" | "kc" | "kh" | "kk" | "kn" if v == "yes" => String::new(),
        "tz" => {
            if let Some(rep) = data.tz_bcp.get(&v) {
                rep.clone()
            } else if v == "est" {
                "papty".to_string()
            } else if let Some(long) = data.tz_legacy.get(&v)
                && let Some(bcp) = data.tz_map.get(&long.to_ascii_lowercase())
            {
                bcp.clone()
            } else {
                v
            }
        }
        "rg" | "sd" => data.subdivision.get(&v).cloned().unwrap_or(v),
        _ => v,
    };
    if mapped == "true" { String::new() } else { mapped }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structural_validity() {
        for ok in ["en", "en-US", "zh-Hans-CN", "de-1996", "en-u-ca-gregory", "x-a"] {
            if ok.starts_with('x') {
                assert!(LocaleId::parse(ok).is_none(), "{ok}");
            } else {
                assert!(LocaleId::parse(ok).is_some(), "{ok}");
            }
        }
        for bad in ["", "i", "en-", "en--US", "de-1996-1996", "en-u", "en-a-x-u", "en-u-ca-gregory-u-nu-latn", "abcd"] {
            assert!(LocaleId::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn canonical_forms() {
        let cases = [
            ("DE-de", "de-DE"),
            ("cmn-hans-cn-u-ca-t-ca-x-t-u", "zh-Hans-CN-t-ca-u-ca-x-t-u"),
            ("sgn-GR", "gss"),
            ("sl-rozaj-biske-1994", "sl-1994-biske-rozaj"),
            ("sh", "sr-Latn"),
            ("cnr-BA", "sr-BA"),
            ("ja-latn-hepburn-heploc", "ja-Latn-alalc97"),
            ("en-u-kn-true", "en-u-kn"),
            ("und-u-rg-no23", "und-u-rg-no50"),
            ("DE-T-M0-DIN-K0-QWERTZ", "de-t-k0-qwertz-m0-din"),
            ("en-t-iw", "en-t-he"),
            ("art-lojban", "jbo"),
            ("und-u-tz-eire", "und-u-tz-iedub"),
        ];
        for (tag, want) in cases {
            assert_eq!(canonicalize_tag(tag).as_deref(), Some(want), "{tag}");
        }
    }
}
