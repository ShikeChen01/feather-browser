//! Geometry tests for CSS Writing Modes 3 and CSS Logical 1: vertical
//! block flow, vertical lines, orthogonal flows, the principal writing
//! mode, `text-combine-upright`, logical properties, and flex and grid
//! containers in vertical writing modes.
//!
//! Uses Ahem at 20px with line-height 1 (every glyph is 20x20px) on an
//! 800x600 viewport with `body { margin: 0 }`.

mod common;

use common::page;

#[track_caller]
fn same(actual: [f32; 4], expected: [f32; 4]) {
    for (a, e) in actual.iter().zip(&expected) {
        assert!(
            (a - e).abs() < 0.05,
            "expected {expected:?}, found {actual:?}"
        );
    }
}

#[test]
fn vertical_rl_stacks_blocks_from_the_right() {
    let p = page(
        "",
        "<div style='writing-mode:vertical-rl;width:200px;height:100px'>\
           <div id=b style='width:40px'></div><div id=c style='width:60px'></div>\
         </div>",
    );
    same(p.at("b"), [160.0, 0.0, 40.0, 100.0]);
    same(p.at("c"), [100.0, 0.0, 60.0, 100.0]);
}

#[test]
fn vertical_lr_stacks_blocks_from_the_left() {
    let p = page(
        "",
        "<div style='writing-mode:vertical-lr;width:200px;height:100px'>\
           <div id=b style='width:40px'></div><div id=c style='width:60px'></div>\
         </div>",
    );
    same(p.at("b"), [0.0, 0.0, 40.0, 100.0]);
    same(p.at("c"), [40.0, 0.0, 60.0, 100.0]);
}

#[test]
fn vertical_lines_run_down_and_wrap_leftwards() {
    // Two lines of 20px each: the first at the right edge.
    let p = page(
        "",
        "<div id=a style='writing-mode:vertical-rl;height:80px'>\
           <span id=s>XX</span> XX</div>",
    );
    same(p.at("a"), [0.0, 0.0, 40.0, 80.0]);
    same(p.at("s"), [20.0, 0.0, 20.0, 40.0]);
}

#[test]
fn orthogonal_flow_shrinks_to_fit_its_content() {
    // A vertical box in a horizontal parent: its inline size (height) is
    // fit-content within the initial containing block's height (§7.3).
    let p = page(
        "",
        "<div id=v style='writing-mode:vertical-rl'>XX XX</div><div id=after></div>",
    );
    same(p.at("v"), [0.0, 0.0, 20.0, 100.0]);
    same(p.at("after"), [0.0, 100.0, 800.0, 0.0]);
}

#[test]
fn orthogonal_flow_wraps_at_the_initial_containing_block() {
    // 40 glyphs and spaces do not fit 600px: the lines wrap at the
    // viewport's height.
    let text = "XXXX ".repeat(40);
    let p = page(
        "",
        &format!("<div id=v style='writing-mode:vertical-lr'>{text}</div>"),
    );
    let v = p.at("v");
    assert!((v[3] - 600.0).abs() < 0.05 || v[3] < 600.0, "{v:?}");
    assert!(v[2] >= 40.0, "the text should wrap into columns: {v:?}");
}

#[test]
fn logical_margins_follow_the_writing_mode() {
    let p = page(
        "",
        "<div style='writing-mode:vertical-rl;width:100px;height:100px'>\
           <div id=m style='margin-inline-start:10px;margin-block-start:5px;width:20px'></div>\
         </div>",
    );
    same(p.at("m"), [75.0, 10.0, 20.0, 90.0]);
}

#[test]
fn logical_sizes_follow_the_writing_mode() {
    let p = page(
        "",
        "<div id=v style='writing-mode:vertical-lr;inline-size:70px;block-size:30px'></div>\
         <div id=h style='inline-size:70px;block-size:30px'></div>",
    );
    same(p.at("v"), [0.0, 0.0, 30.0, 70.0]);
    same(p.at("h"), [0.0, 70.0, 70.0, 30.0]);
}

#[test]
fn body_writing_mode_sets_the_principal_writing_mode() {
    let p = page(
        "body { writing-mode: vertical-rl; }",
        "<div id=d style='width:50px;height:50px'></div>",
    );
    same(p.at("d"), [750.0, 0.0, 50.0, 50.0]);
}

#[test]
fn text_combine_upright_takes_one_em() {
    let p = page(
        "",
        "<div style='writing-mode:vertical-rl;height:200px'>\
           <span id=t style='text-combine-upright:all'>123</span>X</div>",
    );
    let t = p.at("t");
    same([0.0, t[1], t[2], t[3]], [0.0, 0.0, 20.0, 20.0]);
}

#[test]
fn row_flex_in_vertical_rl_runs_downwards() {
    let p = page(
        "",
        "<div style='writing-mode:vertical-rl;display:flex;height:100px;width:50px'>\
           <div id=f1 style='height:30px'></div><div id=f2 style='flex:1'></div>\
         </div>",
    );
    same(p.at("f1"), [0.0, 0.0, 50.0, 30.0]);
    same(p.at("f2"), [0.0, 30.0, 50.0, 70.0]);
}

#[test]
fn grid_columns_in_vertical_lr_are_rows_on_the_page() {
    let p = page(
        "",
        "<div style='writing-mode:vertical-lr;display:grid;width:100px;height:200px;\
                     grid-template-columns:30px 40px;grid-template-rows:60px'>\
           <div id=a></div><div id=b></div>\
         </div>",
    );
    same(p.at("a"), [0.0, 0.0, 60.0, 30.0]);
    same(p.at("b"), [0.0, 30.0, 60.0, 40.0]);
}

#[test]
fn vertical_inline_blocks_without_baselines_centre_on_the_line() {
    // In vertical text the line's baseline is central: two inline boxes
    // with no baseline of their own share their centre line.
    let p = page(
        "",
        "<div style='writing-mode:vertical-rl;width:100px;height:100px;line-height:0'>\
           <span id=a style='display:inline-block;width:100px;height:50px'></span>\
           <span id=b style='display:inline-flex'><div style='width:100px;height:50px'></div></span>\
         </div>",
    );
    same(p.at("a"), [0.0, 0.0, 100.0, 50.0]);
    same(p.at("b"), [0.0, 50.0, 100.0, 50.0]);
}

#[test]
fn horizontal_pages_have_no_vertical_state() {
    // A page without vertical text keeps its old geometry exactly.
    let p = page(
        "",
        "<div id=a style='width:100px;height:40px;margin-inline-start:10px'></div>",
    );
    same(p.at("a"), [10.0, 0.0, 100.0, 40.0]);
}

#[test]
fn text_combine_upright_digits_combines_short_digit_runs() {
    let p = page(
        "",
        "<div style='writing-mode:vertical-rl;height:400px'>\
           <span id=two style='text-combine-upright:digits'>12</span>\
           <span id=three style='text-combine-upright:digits 2'>123</span>\
           <span id=word style='text-combine-upright:digits 4'>ab</span>X</div>",
    );
    let two = p.at("two");
    assert!((two[3] - 20.0).abs() < 0.05, "{two:?}");
    // Longer than the limit, or not digits: set as usual.
    let three = p.at("three");
    assert!((three[3] - 60.0).abs() < 0.05, "{three:?}");
    let word = p.at("word");
    assert!((word[3] - 40.0).abs() < 0.05, "{word:?}");
}

#[test]
fn ch_is_the_upright_zero_advance_in_upright_vertical_text() {
    // Arial's 0 is about half an em wide; set upright it takes the font's
    // em box as layout sets it, the rounded ascent plus the rounded
    // descent (the viewer's `FontMetrics::upright_zero_advance`).
    let arial = feather_gfx::Font::new(&feather_gfx::FontDesc::new(&["Arial"], 20.0))
        .expect("Arial")
        .metrics();
    let upright = arial.ascent.round() + arial.descent.round();
    let p = page(
        "div { font: 20px Arial; }",
        "<div id=upright style='writing-mode:vertical-rl;text-orientation:upright;width:5ch'></div>\
         <div id=mixed style='writing-mode:vertical-rl;width:5ch'></div>\
         <div id=horizontal style='width:5ch'></div>",
    );
    same(p.at("upright"), [0.0, 0.0, 5.0 * upright, 0.0]);
    let mixed = p.at("mixed")[2];
    let horizontal = p.at("horizontal")[2];
    assert!(mixed < 70.0 && (mixed - horizontal).abs() < 0.05, "{mixed} {horizontal}");
}

#[test]
fn containment_stops_the_body_writing_mode_propagating() {
    let propagated = common::document(&format!(
        "<!DOCTYPE html><style>@font-face {{ font-family: Ahem; src: url(\"{}\"); }}\
         html {{ font: 20px/1 Ahem; }} body {{ margin: 0; writing-mode: vertical-rl; }}</style>\
         <body><span id=s>X</span>",
        common::ahem()
    ));
    // The viewport is vertical-rl: the body's line is at its right.
    same(propagated.at("s"), [780.0, 0.0, 20.0, 20.0]);
    for contained in ["html { contain: paint; }", "body { contain: layout; }"] {
        let p = common::document(&format!(
            "<!DOCTYPE html><style>@font-face {{ font-family: Ahem; src: url(\"{}\"); }}\
             html {{ font: 20px/1 Ahem; }} body {{ margin: 0; writing-mode: vertical-rl; }}\
             {contained}</style><body><span id=s>X</span>",
            common::ahem()
        ));
        // A horizontal viewport: the body is an orthogonal flow at its left.
        let s = p.at("s");
        assert!(s[0] < 1.0, "{contained}: {s:?}");
    }
}

#[test]
fn orthogonal_table_cells_align_in_their_own_block_axis() {
    let p = page(
        "table { writing-mode: vertical-lr; border-spacing: 0; } \
         td { writing-mode: horizontal-tb; block-size: 3em; padding: 0; }",
        "<table><tr>\
           <td id=top style='vertical-align:top'><span id=a>X</span></td>\
           <td id=middle style='vertical-align:middle'><span id=b>X</span></td>\
           <td id=bottom style='vertical-align:bottom'><span id=c>X</span></td>\
         </tr></table>",
    );
    for (cell, text, offset) in [("top", "a", 0.0), ("middle", "b", 20.0), ("bottom", "c", 40.0)] {
        let td = p.at(cell);
        let span = p.at(text);
        assert!((td[3] - 60.0).abs() < 0.05, "{cell}: {td:?}");
        assert!((span[1] - td[1] - offset).abs() < 0.05, "{cell}: {td:?} {span:?}");
        assert!((span[0] - td[0]).abs() < 0.05, "{cell}: {td:?} {span:?}");
    }
}

#[test]
fn text_combine_upright_leaves_letter_spacing_out() {
    // Writing Modes 3 §9.1.2: the composition ignores letter spacing, so
    // two Ahem squares 40px wide are squeezed into the 20px em box and
    // fill it, from its left edge to its right.
    let p = page(
        "",
        "<div style='writing-mode:vertical-lr;height:200px;color:black'>\
           <span id=t style='text-combine-upright:all;letter-spacing:10px'>XX</span></div>",
    );
    let t = p.at("t");
    same([t[0], t[1], 0.0, t[3]], [0.0, 0.0, 0.0, 20.0]);
    assert_eq!(p.pixel(1, 10), [0, 0, 0]);
    assert_eq!(p.pixel(18, 10), [0, 0, 0]);
}
