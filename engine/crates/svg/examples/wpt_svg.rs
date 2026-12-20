//! Development aid: renders each web-platform-tests `.svg` reference test
//! whose reference is also an `.svg` straight through `feather-svg` (no
//! page around it) and compares the pictures.
//!
//! `cargo run --release -p feather-svg --example wpt_svg -- <svg folder> [filter]`

use std::path::{Path, PathBuf};

fn main() {
    let mut args = std::env::args().skip(1);
    let root = PathBuf::from(args.next().expect("folder"));
    let filter = args.next();
    let mut files = Vec::new();
    let mut pending = vec![root.clone()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                pending.push(p);
            } else if p.extension().is_some_and(|x| x == "svg") {
                files.push(p);
            }
        }
    }
    files.sort();
    let (mut pass, mut fail, mut skipped) = (0, 0, 0);
    for f in &files {
        let rel = f.strip_prefix(&root).unwrap_or(f).to_string_lossy().replace('\\', "/");
        if filter.as_ref().is_some_and(|flt| !rel.contains(flt.as_str())) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(f) else {
            continue;
        };
        let Some(href) = match_href(&text) else {
            continue;
        };
        if text.contains("<script") || text.contains("reftest-wait") || !href.ends_with(".svg") {
            skipped += 1;
            continue;
        }
        let reference = f.parent().unwrap_or(Path::new(".")).join(&href);
        let Ok(ref_bytes) = std::fs::read(&reference) else {
            skipped += 1;
            continue;
        };
        let a = draw(text.as_bytes());
        let b = draw(&ref_bytes);
        let verdict = match (a, b) {
            (Some(a), Some(b)) => compare(&a, &b),
            _ => Err("parse/render error".to_string()),
        };
        match verdict {
            Ok(()) => pass += 1,
            Err(why) => {
                fail += 1;
                println!("FAIL {rel}: {why}");
            }
        }
    }
    println!("pass {pass} fail {fail} skipped {skipped}");
}

fn match_href(text: &str) -> Option<String> {
    let i = text.find("rel=\"match\"").or_else(|| text.find("rel='match'"))?;
    // The href is in the same tag, before or after rel.
    let start = text[..i].rfind('<')?;
    let end = i + text[i..].find('>')?;
    let tag = &text[start..end];
    let h = tag.find("href=")?;
    let q = tag.as_bytes().get(h + 5).copied()? as char;
    let rest = &tag[h + 6..];
    Some(rest[..rest.find(q)?].to_string())
}

struct Pic {
    w: u32,
    h: u32,
    px: Vec<u8>,
}

fn draw(bytes: &[u8]) -> Option<Pic> {
    let doc = feather_svg::SvgDocument::parse(bytes).ok()?;
    let (w, h) = doc.intrinsic_size();
    let (w, h) = (w.clamp(1, 1600), h.clamp(1, 1600));
    let px = doc.render_rgba(w, h).ok()?;
    Some(Pic { w, h, px })
}

fn compare(a: &Pic, b: &Pic) -> Result<(), String> {
    if (a.w, a.h) != (b.w, b.h) {
        return Err(format!("sizes {}x{} vs {}x{}", a.w, a.h, b.w, b.h));
    }
    let mut bad = 0usize;
    let mut worst = 0u8;
    let verbose = std::env::var_os("WPT_VERBOSE").is_some();
    for (i, (p, q)) in a
        .px
        .as_chunks::<4>()
        .0
        .iter()
        .zip(b.px.as_chunks::<4>().0)
        .enumerate()
    {
        // Over white, as a page shows them.
        let on_white = |p: &[u8], c: usize| -> u8 {
            let a = u32::from(p[3]);
            ((u32::from(p[c]) * a + 255 * (255 - a)) / 255) as u8
        };
        let d = (0..3).map(|c| on_white(p, c).abs_diff(on_white(q, c))).max().unwrap_or(0);
        worst = worst.max(d);
        if d > 24 {
            if verbose && bad < 6 {
                let (x, y) = (i as u32 % a.w, i as u32 / a.w);
                println!("  ({x},{y}) test {p:?} ref {q:?}");
            }
            bad += 1;
        }
    }
    if bad > 0 {
        Err(format!("{bad} pixels differ (worst {worst})"))
    } else {
        Ok(())
    }
}
