//! Integration tests for Shadow DOM CSS Scoping Level 1 (`:host`, `:host()`,
//! `:host-context()`, `::slotted()`, `::part()`, `exportparts`, scoped `<style>`,
//! flat-tree inheritance, Cascade 4 §6.1 precedence) and CSS `filter` / `clip-path`.

use feather_dom::atom;
use feather_style::{
    BasicShape, ClipFillRule, ClipPath, ClipRadius, Color, Display, FilterFunction,
    InteractionState, LengthPercentage, Options, Rgba, SheetRef, Viewport, compute,
    compute_with_state, query_selector,
};

fn parse_and_compute(html: &str, css: &str) -> (feather_dom::Document, feather_style::Styles) {
    let doc = feather_html::parse_document(html);
    let sheet = feather_css::parse_stylesheet(css);
    let styles = compute(&doc, &[SheetRef::new(&sheet)], &Viewport::new(800.0, 600.0));
    (doc, styles)
}

#[test]
fn shadow_style_isolation_and_host_selectors() {
    let html = r#"<!doctype html>
        <div class="outer-p">outer</div>
        <div id="host1" class="card">
            <template shadowrootmode="open">
                <style>
                    :host { background-color: #112233; color: #ff0000; }
                    :host(.active) { background-color: #445566; }
                    :host.card { background-color: #999999; }
                    p { color: #00aa00; }
                    div p { background-color: #abcdef; }
                    :host > p { padding-top: 7px; }
                </style>
                <p id="inner-p">inside</p>
            </template>
        </div>
        <div id="host2" class="card active">
            <template shadowrootmode="open">
                <style>
                    :host { background-color: #112233; }
                    :host(.active) { background-color: #445566; }
                </style>
                <p id="inner-p2">inside2</p>
            </template>
        </div>
        <p id="light-p">outside</p>
    "#;
    let css = r#"
        p { color: #0000ff; }
    "#;
    let (doc, styles) = parse_and_compute(html, css);

    let host1 = query_selector(&doc, doc.root(), "#host1").unwrap().unwrap();
    let host2 = query_selector(&doc, doc.root(), "#host2").unwrap().unwrap();
    let light_p = query_selector(&doc, doc.root(), "#light-p").unwrap().unwrap();
    let sr1 = doc.shadow_root(host1).unwrap();
    let inner_p = query_selector(&doc, sr1, "#inner-p").unwrap().unwrap();

    // `:host` matches host1; `:host.card` MUST NOT match (featureless host).
    assert_eq!(styles.get(host1).background_color(), Rgba::rgb(0x11, 0x22, 0x33));
    // `:host(.active)` matches host2.
    assert_eq!(styles.get(host2).background_color(), Rgba::rgb(0x44, 0x55, 0x66));
    // Shadow `<style>` styles inner `<p>` green, not light-tree blue.
    assert_eq!(styles.get(inner_p).color(), Rgba::rgb(0x00, 0xaa, 0x00));
    // `div p` inside shadow `<style>` MUST NOT cross shadow boundary to match host `<div>`.
    assert_eq!(styles.get(inner_p).background_color(), Rgba::TRANSPARENT);
    // `:host > p` DOES match direct child `<p>` of shadow root.
    assert_eq!(styles.get(inner_p).padding.top, LengthPercentage::Px(7.0));
    // Shadow `<style>` MUST NOT leak out to light-DOM `<p>`.
    assert_eq!(styles.get(light_p).color(), Rgba::rgb(0x00, 0x00, 0xff));
}

#[test]
fn shadow_host_context_and_descendant_combinator() {
    let html = r#"<!doctype html>
        <section class="dark">
            <div id="h-dark">
                <template shadowrootmode="open">
                    <style>
                        :host { color: #111111; }
                        :host-context(.dark) { color: #eeeeee; }
                        :host-context(.dark) .label { background-color: #222222; }
                    </style>
                    <span class="label">dark label</span>
                </template>
            </div>
        </section>
        <section class="light">
            <div id="h-light">
                <template shadowrootmode="open">
                    <style>
                        :host { color: #111111; }
                        :host-context(.dark) { color: #eeeeee; }
                        :host-context(.dark) .label { background-color: #222222; }
                    </style>
                    <span class="label">light label</span>
                </template>
            </div>
        </section>
    "#;
    let (doc, styles) = parse_and_compute(html, "");
    let h_dark = query_selector(&doc, doc.root(), "#h-dark").unwrap().unwrap();
    let h_light = query_selector(&doc, doc.root(), "#h-light").unwrap().unwrap();
    let sr_dark = doc.shadow_root(h_dark).unwrap();
    let sr_light = doc.shadow_root(h_light).unwrap();
    let dark_label = query_selector(&doc, sr_dark, ".label").unwrap().unwrap();
    let light_label = query_selector(&doc, sr_light, ".label").unwrap().unwrap();

    assert_eq!(styles.get(h_dark).color(), Rgba::rgb(0xee, 0xee, 0xee));
    assert_eq!(styles.get(dark_label).background_color(), Rgba::rgb(0x22, 0x22, 0x22));
    assert_eq!(styles.get(h_light).color(), Rgba::rgb(0x11, 0x11, 0x11));
    assert_eq!(styles.get(light_label).background_color(), Rgba::TRANSPARENT);
}

#[test]
fn shadow_slotted_and_flat_tree_inheritance() {
    let html = r#"<!doctype html>
        <div id="host" style="color: #aa0000; --brand: #123456;">
            <template shadowrootmode="open">
                <style>
                    .wrap { font-size: 24px; }
                    ::slotted(span) { background-color: #00ff00; }
                    slot[name="hdr"]::slotted(h2) { color: var(--brand); }
                </style>
                <div class="wrap">
                    <slot name="hdr"></slot>
                    <slot></slot>
                    <slot name="empty"><em id="fallback">fallback</em></slot>
                </div>
            </template>
            <h2 id="title" slot="hdr">Header</h2>
            <span id="slotted-span">Slotted</span>
            <p id="unslotted" slot="missing">Hidden</p>
        </div>
    "#;
    let (doc, styles) = parse_and_compute(html, "");

    let host = query_selector(&doc, doc.root(), "#host").unwrap().unwrap();
    let sr = doc.shadow_root(host).unwrap();
    let slot = query_selector(&doc, sr, "slot:not([name])").unwrap().unwrap();
    let fallback = query_selector(&doc, sr, "#fallback").unwrap().unwrap();
    let title = query_selector(&doc, doc.root(), "#title").unwrap().unwrap();
    let slotted_span = query_selector(&doc, doc.root(), "#slotted-span").unwrap().unwrap();

    // `<slot>` defaults to `display: contents`.
    assert_eq!(styles.get(slot).display(), Display::Contents);
    // Slotted `<span>` inherits `color` from host and `font-size: 24px` from `.wrap` via `<slot>`.
    assert_eq!(styles.get(slotted_span).color(), Rgba::rgb(0xaa, 0x00, 0x00));
    assert_eq!(styles.get(slotted_span).font_size(), 24.0);
    // `::slotted(span)` sets background color.
    assert_eq!(styles.get(slotted_span).background_color(), Rgba::rgb(0x00, 0xff, 0x00));
    // Named `slot[name="hdr"]::slotted(h2)` matches and resolves inherited custom property `--brand`.
    // UA stylesheet gives `h2 { font-size: 1.5em }`, which resolves against inherited 24px -> 36px.
    assert_eq!(styles.get(title).color(), Rgba::rgb(0x12, 0x34, 0x56));
    assert_eq!(styles.get(title).font_size(), 36.0);
    // Unassigned `<slot name="empty">` renders fallback and passes inherited color & font-size.
    assert_eq!(styles.get(fallback).color(), Rgba::rgb(0xaa, 0x00, 0x00));
    assert_eq!(styles.get(fallback).font_size(), 24.0);
}

#[test]
fn shadow_part_exportparts_and_hover_state() {
    let html = r#"<!doctype html>
        <div id="outer">
            <template shadowrootmode="open">
                <div id="inner" exportparts="btn: action-btn">
                    <template shadowrootmode="open">
                        <style>
                            .b { color: #ff0000; }
                        </style>
                        <button id="real-btn" class="b" part="btn primary">Go</button>
                    </template>
                </div>
            </template>
        </div>
    "#;
    let css = r#"
        #outer::part(action-btn) { color: #0000ff; background-color: #dddddd; }
        #outer::part(action-btn):hover { background-color: #ffff00; }
    "#;
    let doc = feather_html::parse_document(html);
    let sheet = feather_css::parse_stylesheet(css);
    let outer = query_selector(&doc, doc.root(), "#outer").unwrap().unwrap();
    let sr_outer = doc.shadow_root(outer).unwrap();
    let inner = query_selector(&doc, sr_outer, "#inner").unwrap().unwrap();
    let sr_inner = doc.shadow_root(inner).unwrap();
    let real_btn = query_selector(&doc, sr_inner, "#real-btn").unwrap().unwrap();

    // Without hover: `::part(action-btn)` via `exportparts` overrides inner `.b` normal color.
    let styles = compute(&doc, &[SheetRef::new(&sheet)], &Viewport::new(800.0, 600.0));
    assert_eq!(styles.get(real_btn).color(), Rgba::rgb(0x00, 0x00, 0xff));
    assert_eq!(styles.get(real_btn).background_color(), Rgba::rgb(0xdd, 0xdd, 0xdd));

    // With hover on `real_btn`: `::part(action-btn):hover` matches.
    let state = InteractionState {
        hovered: Some(real_btn),
        ..Default::default()
    };
    let styles_hover = compute_with_state(
        &doc,
        &[SheetRef::new(&sheet)],
        &Viewport::new(800.0, 600.0),
        &Options::default(),
        &state,
    );
    assert_eq!(
        styles_hover.get(real_btn).background_color(),
        Rgba::rgb(0xff, 0xff, 0x00)
    );
}

#[test]
fn shadow_cascade_precedence_normal_vs_important() {
    let html = r#"<!doctype html>
        <div id="host">
            <template shadowrootmode="open">
                <style>
                    :host {
                        color: #ff0000;
                        background-color: #ff0000 !important;
                    }
                    ::slotted(span) {
                        color: #ff0000;
                        background-color: #ff0000 !important;
                    }
                    .btn {
                        color: #ff0000;
                        background-color: #ff0000 !important;
                    }
                </style>
                <button id="p" class="btn" part="btn">B</button>
                <slot></slot>
            </template>
            <span id="s">S</span>
        </div>
    "#;
    let css = r#"
        #host {
            color: #0000ff;
            background-color: #0000ff !important;
        }
        #s {
            color: #0000ff;
            background-color: #0000ff !important;
        }
        #host::part(btn) {
            color: #0000ff;
            background-color: #0000ff !important;
        }
    "#;
    let (doc, styles) = parse_and_compute(html, css);
    let host = query_selector(&doc, doc.root(), "#host").unwrap().unwrap();
    let s = query_selector(&doc, doc.root(), "#s").unwrap().unwrap();
    let sr = doc.shadow_root(host).unwrap();
    let p = query_selector(&doc, sr, "#p").unwrap().unwrap();

    let red = Rgba::rgb(0xff, 0x00, 0x00);
    let blue = Rgba::rgb(0x00, 0x00, 0xff);

    // Outer context wins normal declarations; inner shadow context wins `!important` (Cascade 4 §6.1).
    assert_eq!(styles.get(host).color(), blue);
    assert_eq!(styles.get(host).background_color(), red);

    assert_eq!(styles.get(s).color(), blue);
    assert_eq!(styles.get(s).background_color(), red);

    assert_eq!(styles.get(p).color(), blue);
    assert_eq!(styles.get(p).background_color(), red);
}

#[test]
fn css_filter_parsing_and_computed_values() {
    let html = r#"<!doctype html>
        <div id="plain"></div>
        <div id="none"></div>
        <div id="chain" style="font-size: 20px;"></div>
        <div id="clamped"></div>
        <div id="invalid"></div>
        <div id="prefixed"></div>
    "#;
    let css = r#"
        #none { filter: none; }
        #chain {
            filter: blur(0.5em) brightness(150%) contrast(0.8) grayscale(50%)
                    hue-rotate(0.25turn) invert(1) opacity(75%) saturate(200%)
                    sepia(0.4) drop-shadow(2px 4px 6px #ff0000);
        }
        #clamped {
            filter: blur(calc(-5px)) grayscale(250%) invert(2) opacity(150%) sepia(300%)
                    hue-rotate(-90deg) blur() brightness() drop-shadow(#00ff00 1px 2px);
        }
        #invalid { filter: blur(-3px); }
        #prefixed { -webkit-filter: invert(100%); }
    "#;
    let (doc, styles) = parse_and_compute(html, css);

    let plain = query_selector(&doc, doc.root(), "#plain").unwrap().unwrap();
    let none = query_selector(&doc, doc.root(), "#none").unwrap().unwrap();
    let chain = query_selector(&doc, doc.root(), "#chain").unwrap().unwrap();
    let clamped = query_selector(&doc, doc.root(), "#clamped").unwrap().unwrap();
    let invalid = query_selector(&doc, doc.root(), "#invalid").unwrap().unwrap();
    let prefixed = query_selector(&doc, doc.root(), "#prefixed").unwrap().unwrap();

    // 0 B/elem lazy PaintExtra when unset or `none`.
    assert!(styles.get(plain).filter().is_none());
    assert!(styles.get(plain).paint.extra.is_initial());
    assert!(styles.get(none).filter().is_none());
    assert!(styles.get(none).paint.extra.is_initial());
    assert!(styles.get(invalid).filter().is_none());

    assert_eq!(
        styles.get(chain).filter().as_slice(),
        &[
            FilterFunction::Blur(10.0),
            FilterFunction::Brightness(1.5),
            FilterFunction::Contrast(0.8),
            FilterFunction::Grayscale(0.5),
            FilterFunction::HueRotate(90.0),
            FilterFunction::Invert(1.0),
            FilterFunction::Opacity(0.75),
            FilterFunction::Saturate(2.0),
            FilterFunction::Sepia(0.4),
            FilterFunction::DropShadow {
                dx: 2.0,
                dy: 4.0,
                blur: 6.0,
                color: Color::Rgba(Rgba::rgb(0xff, 0x00, 0x00)),
            },
        ]
    );

    assert_eq!(
        styles.get(clamped).filter().as_slice(),
        &[
            FilterFunction::Blur(0.0),
            FilterFunction::Grayscale(1.0),
            FilterFunction::Invert(1.0),
            FilterFunction::Opacity(1.0),
            FilterFunction::Sepia(1.0),
            FilterFunction::HueRotate(-90.0),
            FilterFunction::Blur(0.0),
            FilterFunction::Brightness(1.0),
            FilterFunction::DropShadow {
                dx: 1.0,
                dy: 2.0,
                blur: 0.0,
                color: Color::Rgba(Rgba::rgb(0x00, 0xff, 0x00)),
            },
        ]
    );

    assert_eq!(
        styles.get(prefixed).filter().as_slice(),
        &[FilterFunction::Invert(1.0)]
    );
}

#[test]
fn css_clip_path_parsing_and_computed_values() {
    let html = r#"<!doctype html>
        <div id="plain"></div>
        <div id="inset"></div>
        <div id="circle"></div>
        <div id="ellipse"></div>
        <div id="poly"></div>
        <div id="invalid"></div>
        <div id="prefixed"></div>
    "#;
    let css = r#"
        #inset { clip-path: inset(10px 20% round 4px 8px / 2px); }
        #circle { clip-path: circle(40% at 25px bottom); }
        #ellipse { clip-path: ellipse(farthest-side 30px at left top); }
        #poly { clip-path: polygon(evenodd, 0 0, 100% 0, 0 100%); }
        #invalid { clip-path: ellipse(10px); }
        #prefixed { -webkit-clip-path: circle(); }
    "#;
    let (doc, styles) = parse_and_compute(html, css);

    let plain = query_selector(&doc, doc.root(), "#plain").unwrap().unwrap();
    let inset = query_selector(&doc, doc.root(), "#inset").unwrap().unwrap();
    let circle = query_selector(&doc, doc.root(), "#circle").unwrap().unwrap();
    let ellipse = query_selector(&doc, doc.root(), "#ellipse").unwrap().unwrap();
    let poly = query_selector(&doc, doc.root(), "#poly").unwrap().unwrap();
    let invalid = query_selector(&doc, doc.root(), "#invalid").unwrap().unwrap();
    let prefixed = query_selector(&doc, doc.root(), "#prefixed").unwrap().unwrap();

    assert!(styles.get(plain).clip_path().is_none());
    assert!(styles.get(plain).paint.extra.is_initial());
    assert!(styles.get(invalid).clip_path().is_none());

    match styles.get(inset).clip_path().shape() {
        Some(BasicShape::Inset {
            top,
            right,
            bottom,
            left,
            round,
        }) => {
            assert_eq!(*top, LengthPercentage::Px(10.0));
            assert_eq!(*right, LengthPercentage::Percent(20.0));
            assert_eq!(*bottom, LengthPercentage::Px(10.0));
            assert_eq!(*left, LengthPercentage::Percent(20.0));
            let corners = round.as_ref().expect("round corners");
            assert_eq!(corners[0].horizontal, LengthPercentage::Px(4.0));
            assert_eq!(corners[0].vertical, LengthPercentage::Px(2.0));
            assert_eq!(corners[1].horizontal, LengthPercentage::Px(8.0));
            assert_eq!(corners[1].vertical, LengthPercentage::Px(2.0));
        }
        other => panic!("unexpected inset: {other:?}"),
    }

    assert_eq!(
        styles.get(circle).clip_path(),
        &ClipPath::Shape(Box::new(BasicShape::Circle {
            radius: ClipRadius::Length(LengthPercentage::Percent(40.0)),
            cx: LengthPercentage::Px(25.0),
            cy: LengthPercentage::Percent(100.0),
        }))
    );

    assert_eq!(
        styles.get(ellipse).clip_path(),
        &ClipPath::Shape(Box::new(BasicShape::Ellipse {
            rx: ClipRadius::FarthestSide,
            ry: ClipRadius::Length(LengthPercentage::Px(30.0)),
            cx: LengthPercentage::Percent(0.0),
            cy: LengthPercentage::Percent(0.0),
        }))
    );

    match styles.get(poly).clip_path().shape() {
        Some(BasicShape::Polygon { fill_rule, points }) => {
            assert_eq!(*fill_rule, ClipFillRule::EvenOdd);
            assert_eq!(
                &**points,
                &[
                    (LengthPercentage::Px(0.0), LengthPercentage::Px(0.0)),
                    (LengthPercentage::Percent(100.0), LengthPercentage::Px(0.0)),
                    (LengthPercentage::Px(0.0), LengthPercentage::Percent(100.0)),
                ]
            );
        }
        other => panic!("unexpected polygon: {other:?}"),
    }

    assert_eq!(
        styles.get(prefixed).clip_path(),
        &ClipPath::Shape(Box::new(BasicShape::Circle {
            radius: ClipRadius::ClosestSide,
            cx: LengthPercentage::Percent(50.0),
            cy: LengthPercentage::Percent(50.0),
        }))
    );
    // Keep atom import used if needed in future assertions.
    let _ = atom::SLOT;
}
