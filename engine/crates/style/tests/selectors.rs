//! Selector matching against expectations transcribed from
//! web-platform-tests `css/selectors/` and from the examples of
//! Selectors 4 (`tests/data/wpt-selectors.json`; each group names the
//! file it comes from).
//!
//! Prints `selector matching: passed/total` and a line per category.
//! Run with `--nocapture` to see it and the list of failures.

use std::collections::BTreeMap;

use feather_dom::{Document, NodeId, NodeKind, atom};
use feather_style::{Selector, matches, query_selector_all};
use serde_json::Value;

/// The cases that fail today, by "source #index". Empty when everything
/// passes; a case listed here that passes is an error too, so the list
/// cannot go stale.
const KNOWN_FAILURES: &[&str] = &[];

fn elements(doc: &Document) -> Vec<NodeId> {
    let mut found = Vec::new();
    let mut stack = vec![doc.root()];
    while let Some(node) = stack.pop() {
        if doc.kind(node) == NodeKind::Element {
            found.push(node);
        }
        let mut children: Vec<NodeId> = doc.children(node).collect();
        children.reverse();
        stack.extend(children);
    }
    found
}

fn by_id(doc: &Document, id: &str) -> Option<NodeId> {
    elements(doc)
        .into_iter()
        .find(|node| doc.attribute(*node, atom::ID) == Some(id))
}

fn id_of(doc: &Document, node: NodeId) -> String {
    match doc.attribute(node, atom::ID) {
        Some(id) => id.to_string(),
        None => format!(
            "<{}>",
            doc.element_name(node)
                .map_or("?", |name| doc.atom_str(name.local))
        ),
    }
}

/// Runs one case; `Err` says what went wrong.
fn run_case(doc: &Document, case: &Value) -> Result<(), String> {
    let selector = case["selector"].as_str().ok_or("no selector")?;
    if case["invalid"].as_bool() == Some(true) {
        return match Selector::parse(doc, selector) {
            Err(_) => Ok(()),
            Ok(_) => Err("parsed, expected a syntax error".to_string()),
        };
    }
    if let Some(expected) = case["matches"].as_bool() {
        let id = case["element"].as_str().ok_or("no element")?;
        let element = by_id(doc, id).ok_or_else(|| format!("no element #{id}"))?;
        let actual = matches(doc, element, selector).map_err(|error| error.to_string())?;
        return if actual == expected {
            Ok(())
        } else {
            Err(format!("#{id} matches: {actual}, expected {expected}"))
        };
    }
    let expected: Vec<String> = case["expect"]
        .as_array()
        .ok_or("no expectation")?
        .iter()
        .filter_map(|id| id.as_str().map(str::to_string))
        .collect();
    let root = match case["scope"].as_str() {
        Some(id) => by_id(doc, id).ok_or_else(|| format!("no scope #{id}"))?,
        None => doc.root(),
    };
    let actual: Vec<String> = query_selector_all(doc, root, selector)
        .map_err(|error| error.to_string())?
        .into_iter()
        .map(|node| id_of(doc, node))
        .collect();
    if actual == expected {
        Ok(())
    } else {
        Err(format!("found {actual:?}, expected {expected:?}"))
    }
}

#[test]
fn wpt_selectors() {
    let text = include_str!("data/wpt-selectors.json");
    let groups: Value = serde_json::from_str(text).expect("the data file is JSON");
    let groups = groups.as_array().expect("an array of groups");
    let mut per_category: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut failures: Vec<String> = Vec::new();
    let mut unexpected_passes: Vec<String> = Vec::new();
    let (mut passed, mut total) = (0, 0);
    for group in groups {
        let source = group["source"].as_str().unwrap_or("?");
        let category = group["category"].as_str().unwrap_or("other").to_string();
        let doc = feather_html::parse_document(group["html"].as_str().unwrap_or(""));
        let cases = group["cases"].as_array().map_or(&[][..], Vec::as_slice);
        for (index, case) in cases.iter().enumerate() {
            let name = format!("{source} #{index}");
            let known = KNOWN_FAILURES.contains(&name.as_str());
            let entry = per_category.entry(category.clone()).or_default();
            total += 1;
            entry.1 += 1;
            match run_case(&doc, case) {
                Ok(()) => {
                    passed += 1;
                    entry.0 += 1;
                    if known {
                        unexpected_passes.push(name);
                    }
                }
                Err(reason) => {
                    let selector = case["selector"].as_str().unwrap_or("?");
                    println!("FAIL {name}: `{selector}`: {reason}");
                    if !known {
                        failures.push(name);
                    }
                }
            }
        }
    }
    for (category, (passed, total)) in &per_category {
        println!("  {category}: {passed}/{total}");
    }
    println!("selector matching: {passed}/{total}");
    assert!(total >= 150, "the data file lost its cases");
    assert!(failures.is_empty(), "new failures: {failures:#?}");
    assert!(
        unexpected_passes.is_empty(),
        "listed as failing but pass: {unexpected_passes:#?}"
    );
}
