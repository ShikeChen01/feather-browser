//! Exact geometry for the worked cases of CSS 2.1: margin collapsing
//! (8.3.1), widths and heights (10.3, 10.6), floats (9.5), line boxes
//! (9.4.2, 10.8), absolute positioning (10.3.7, 10.6.4) and tables (17).
//!
//! Text is in Ahem at 20px with a line height of 20px: every glyph is a
//! square of 20px, 16px above the baseline and 4px below. The window is
//! 800 by 600 and `body` has no margin.

mod common;

use common::page;

#[track_caller]
fn same(actual: [f32; 4], expected: [f32; 4]) {
    for (a, e) in actual.iter().zip(&expected) {
        assert!(
            (a - e).abs() < 0.01,
            "expected {expected:?}, found {actual:?}"
        );
    }
}

// ----- 8.3.1 collapsing margins -----

#[test]
fn margins_of_siblings_collapse_to_the_larger() {
    let p = page(
        "div { height: 10px }",
        "<div style='margin-bottom:30px'></div><div id=b style='margin-top:20px'></div>",
    );
    same(p.at("b"), [0.0, 40.0, 800.0, 10.0]);
}

#[test]
fn negative_margins_are_deducted() {
    let p = page(
        "div { height: 10px }",
        "<div style='margin-bottom:30px'></div><div id=b style='margin-top:-10px'></div>\
         <div style='margin-bottom:-10px'></div><div id=c style='margin-top:-30px'></div>",
    );
    same(p.at("b"), [0.0, 30.0, 800.0, 10.0]);
    // b ends at 40, the next box at 50; -10 and -30 collapse to -30.
    same(p.at("c"), [0.0, 20.0, 800.0, 10.0]);
}

#[test]
fn a_first_child_margin_collapses_with_its_parent() {
    let p = page(
        "",
        "<div id=p style='margin-top:10px'><div id=c style='margin-top:30px;height:10px'></div></div>",
    );
    same(p.at("p"), [0.0, 30.0, 800.0, 10.0]);
    same(p.at("c"), [0.0, 30.0, 800.0, 10.0]);
}

#[test]
fn a_border_or_padding_keeps_margins_apart() {
    let p = page(
        "",
        "<div id=p style='margin-top:10px;border-top:1px solid'><div id=c style='margin-top:30px;height:10px'></div></div>\
         <div id=q style='margin-top:10px;padding-top:5px'><div id=d style='margin-top:30px;height:10px'></div></div>",
    );
    same(p.at("p"), [0.0, 10.0, 800.0, 41.0]);
    same(p.at("c"), [0.0, 41.0, 800.0, 10.0]);
    same(p.at("q"), [0.0, 61.0, 800.0, 45.0]);
    same(p.at("d"), [0.0, 96.0, 800.0, 10.0]);
}

#[test]
fn a_last_child_margin_collapses_with_an_auto_height_parent() {
    let p = page(
        "",
        "<div id=p><div style='height:10px;margin-bottom:30px'></div></div><div id=n style='height:5px'></div>\
         <div id=q style='height:50px'><div style='height:10px;margin-bottom:30px'></div></div><div id=m style='height:5px'></div>",
    );
    same(p.at("p"), [0.0, 0.0, 800.0, 10.0]);
    same(p.at("n"), [0.0, 40.0, 800.0, 5.0]);
    // With a height the parent's bottom margin edge is its own.
    same(p.at("q"), [0.0, 45.0, 800.0, 50.0]);
    same(p.at("m"), [0.0, 95.0, 800.0, 5.0]);
}

#[test]
fn margins_collapse_through_an_empty_block() {
    let p = page(
        "",
        "<div style='height:10px;margin-bottom:10px'></div>\
         <div id=e style='margin-top:20px;margin-bottom:40px'></div>\
         <div id=n style='height:10px'></div>",
    );
    same(p.at("n"), [0.0, 50.0, 800.0, 10.0]);
    // Its position is as if it had a bottom border: below its own top
    // margin collapsed with what is before it.
    same(p.at("e"), [0.0, 30.0, 800.0, 0.0]);
}

#[test]
fn clearance_moves_a_box_below_the_float() {
    let p = page(
        ".f { float:left; width:50px; height:50px }",
        "<div class=f></div><div id=a style='clear:left;margin-top:10px;height:10px'></div>\
         <div class=f></div><div id=b style='clear:left;margin-top:70px;height:10px'></div>",
    );
    same(p.at("a"), [0.0, 50.0, 800.0, 10.0]);
    // The second float starts at 60; the margin alone puts b below it.
    same(p.at("b"), [0.0, 130.0, 800.0, 10.0]);
}

#[test]
fn formatting_context_roots_keep_their_margins_inside() {
    let p = page(
        "",
        "<div id=p style='overflow:hidden'><div style='margin:20px 0;height:10px'></div></div>\
         <div id=f style='float:left;margin-top:20px;width:10px;height:10px'></div>\
         <div id=i style='display:inline-block;margin-top:20px;width:10px;height:10px'></div>",
    );
    same(p.at("p"), [0.0, 0.0, 800.0, 50.0]);
    same(p.at("f"), [0.0, 70.0, 10.0, 10.0]);
    same(p.at("i"), [10.0, 70.0, 10.0, 10.0]);
}

#[test]
fn the_margin_of_a_child_collapses_with_the_margin_of_body() {
    let p = common::document(
        "<!DOCTYPE html><body style='margin:8px'><div id=a style='margin-top:20px;height:10px'></div>",
    );
    same(p.at("a"), [8.0, 20.0, 784.0, 10.0]);
}

// ----- 10.3.3 widths of blocks -----

#[test]
fn an_auto_width_fills_the_containing_block() {
    let p = page(
        "",
        "<div id=a style='margin:0 10px;border:5px solid;padding:5px;height:10px'></div>",
    );
    same(p.at("a"), [10.0, 0.0, 780.0, 30.0]);
}

#[test]
fn auto_margins_take_what_is_left() {
    let p = page(
        "div { width:100px; height:10px }",
        "<div id=a style='margin:0 auto'></div>\
         <div id=b style='margin-left:auto;margin-right:50px'></div>\
         <div id=c style='margin-left:50px;margin-right:50px'></div>\
         <div id=d style='width:1000px;margin:0 auto'></div>\
         <div dir=rtl style='width:auto'><div id=e style='margin-left:50px;margin-right:50px'></div></div>",
    );
    same(p.at("a"), [350.0, 0.0, 100.0, 10.0]);
    same(p.at("b"), [650.0, 10.0, 100.0, 10.0]);
    // Over-constrained: the margin at the end gives way.
    same(p.at("c"), [50.0, 20.0, 100.0, 10.0]);
    same(p.at("d"), [0.0, 30.0, 1000.0, 10.0]);
    same(p.at("e"), [650.0, 40.0, 100.0, 10.0]);
}

#[test]
fn minimum_and_maximum_widths() {
    let p = page(
        "div { height:10px }",
        "<div id=a style='max-width:200px;margin:0 auto'></div>\
         <div id=b style='width:100px;min-width:300px'></div>\
         <div id=c style='width:50%'></div>\
         <div id=d style='width:100px;padding:10px;border:5px solid;box-sizing:border-box'></div>\
         <div id=e style='padding-top:10%;height:0'></div>",
    );
    same(p.at("a"), [300.0, 0.0, 200.0, 10.0]);
    same(p.at("b"), [0.0, 10.0, 300.0, 10.0]);
    same(p.at("c"), [0.0, 20.0, 400.0, 10.0]);
    same(p.at("d"), [0.0, 30.0, 100.0, 30.0]);
    // Percentages of padding refer to the width, also at the top.
    same(p.at("e"), [0.0, 60.0, 800.0, 80.0]);
}

// ----- 10.6 heights -----

#[test]
fn heights() {
    let p = page(
        "",
        "<div id=a><div id=b style='height:50%'>X</div></div>\
         <div id=c style='height:100px'><div id=d style='height:50%'></div></div>\
         <div id=e style='min-height:30px'>X</div>\
         <div id=f style='max-height:10px'>X</div>\
         <div id=g><div style='float:left;width:10px;height:50px'></div></div>\
         <div id=h style='overflow:hidden;clear:left'><div style='float:left;width:10px;height:50px'></div></div>",
    );
    // A percentage of an unknown height is `auto`.
    same(p.at("b"), [0.0, 0.0, 800.0, 20.0]);
    same(p.at("d"), [0.0, 20.0, 800.0, 50.0]);
    same(p.at("e"), [0.0, 120.0, 800.0, 30.0]);
    same(p.at("f"), [0.0, 150.0, 800.0, 10.0]);
    // Floats do not make a block taller, unless it starts a block
    // formatting context (10.6.7).
    same(p.at("g"), [0.0, 160.0, 800.0, 0.0]);
    same(p.at("h"), [0.0, 210.0, 800.0, 50.0]);
}

// ----- 9.5 floats -----

#[test]
fn floats_go_side_by_side_and_then_below() {
    let p = page(
        "div { float:left; width:300px; height:50px }",
        "<div id=a></div><div id=b></div><div id=c></div><div id=d style='float:right;width:100px'></div>",
    );
    same(p.at("a"), [0.0, 0.0, 300.0, 50.0]);
    same(p.at("b"), [300.0, 0.0, 300.0, 50.0]);
    same(p.at("c"), [0.0, 50.0, 300.0, 50.0]);
    // Not above an earlier float (rule 5), at the right edge.
    same(p.at("d"), [700.0, 50.0, 100.0, 50.0]);
}

#[test]
fn floats_shrink_to_fit() {
    let p = page(
        "",
        "<div id=a style='float:left'>XXX</div>\
         <div style='width:100px;clear:left'><div id=b style='float:left'>XX XX XX</div></div>",
    );
    same(p.at("a"), [0.0, 0.0, 60.0, 20.0]);
    // Preferred 160, available 100: two lines.
    same(p.at("b"), [0.0, 20.0, 100.0, 40.0]);
}

#[test]
fn lines_are_shortened_by_floats() {
    let p = page(
        "",
        "<div style='width:200px'><div id=f style='float:left;width:100px;height:30px'></div>\
         <span id=s>XX XX XX XX XX</span></div>",
    );
    same(p.at("f"), [0.0, 0.0, 100.0, 30.0]);
    // 100px beside the float: "XX XX" on each of two lines, then the
    // full width below it.
    assert_eq!(
        p.rects("s"),
        vec![
            [100.0, 0.0, 100.0, 20.0],
            [100.0, 20.0, 100.0, 20.0],
            [0.0, 40.0, 40.0, 20.0]
        ]
    );
}

#[test]
fn a_float_after_text_goes_beside_it_or_below_the_line() {
    let p = page(
        "",
        "<div style='width:200px'><span id=s>XX</span><div id=f style='float:left;width:100px;height:30px'></div></div>\
         <div style='width:200px;clear:left'><span id=t>XXXXXXX</span><div id=g style='float:left;width:100px;height:30px'></div> <span id=u>X</span></div>",
    );
    same(p.at("f"), [0.0, 0.0, 100.0, 30.0]);
    same(p.at("s"), [100.0, 0.0, 40.0, 20.0]);
    // 140 of 200 taken: the float waits for the next line.
    same(p.at("t"), [0.0, 30.0, 140.0, 20.0]);
    same(p.at("g"), [0.0, 50.0, 100.0, 30.0]);
    same(p.at("u"), [160.0, 30.0, 20.0, 20.0]);
}

#[test]
fn clear_on_floats_and_boxes_beside_floats() {
    let p = page(
        ".f { float:left; width:100px; height:50px }",
        "<div class=f></div><div id=a class=f style='clear:left'></div>\
         <div id=b style='overflow:hidden;height:10px'></div>\
         <div id=c style='height:10px'>X</div>",
    );
    same(p.at("a"), [0.0, 50.0, 100.0, 50.0]);
    // A box that starts a formatting context stays out of the floats.
    same(p.at("b"), [100.0, 0.0, 700.0, 10.0]);
    // A plain block does not; its line does.
    same(p.at("c"), [0.0, 10.0, 800.0, 10.0]);
}

#[test]
fn a_float_is_not_above_the_block_before_it() {
    let p = page(
        "",
        "<div style='height:30px'></div><div id=f style='float:right;width:10px;height:10px;margin:5px'></div>",
    );
    same(p.at("f"), [785.0, 35.0, 10.0, 10.0]);
}

// ----- 9.4.2 and 10.8 line boxes -----

#[test]
fn lines_break_between_words() {
    let p = page(
        "",
        "<div id=d style='width:100px'><span id=s>XX XX XX</span></div>",
    );
    same(p.at("d"), [0.0, 0.0, 100.0, 40.0]);
    assert_eq!(
        p.rects("s"),
        vec![[0.0, 0.0, 100.0, 20.0], [0.0, 20.0, 40.0, 20.0]]
    );
    same(p.at("s"), [0.0, 0.0, 100.0, 40.0]);
}

#[test]
fn text_is_aligned_and_indented() {
    let p = page(
        "div { width:200px }",
        "<div style='text-align:right'><span id=a>XX</span></div>\
         <div style='text-align:center'><span id=b>XX</span></div>\
         <div style='text-indent:30px'><span id=c>XX</span></div>\
         <div style='text-align:justify'><span id=d>XX</span> <span id=e>XX</span> <span id=f>XXXXXXXXX XX</span></div>",
    );
    same(p.at("a"), [160.0, 0.0, 40.0, 20.0]);
    same(p.at("b"), [80.0, 20.0, 40.0, 20.0]);
    same(p.at("c"), [30.0, 40.0, 40.0, 20.0]);
    // "XX XX" and then a word too long to join them: the line is
    // stretched to 200px, the space takes the 120px that were left.
    same(p.at("d"), [0.0, 60.0, 40.0, 20.0]);
    same(p.at("e"), [160.0, 60.0, 40.0, 20.0]);
}

#[test]
fn line_height_and_the_strut() {
    let p = page(
        "",
        "<div id=a style='line-height:40px'><span id=s>X</span></div>\
         <div id=b><span id=t style='font-size:40px'>X</span><span id=u>X</span></div>\
         <div id=c style='line-height:0'><span id=v>X</span></div>",
    );
    same(p.at("a"), [0.0, 0.0, 800.0, 40.0]);
    // Half the leading above and below the 20px of the text.
    same(p.at("s"), [0.0, 10.0, 20.0, 20.0]);
    // 40px text with line-height 1 (40px): ascent 32, descent 8. The
    // strut and the small text sit on the same baseline.
    same(p.at("b"), [0.0, 40.0, 800.0, 40.0]);
    same(p.at("t"), [0.0, 40.0, 40.0, 40.0]);
    same(p.at("u"), [40.0, 56.0, 20.0, 20.0]);
    same(p.at("c"), [0.0, 80.0, 800.0, 0.0]);
    same(p.at("v"), [0.0, 70.0, 20.0, 20.0]);
}

#[test]
fn vertical_alignment_of_inline_blocks() {
    let p = page(
        "i { display:inline-block; width:10px; height:40px }",
        "<div id=a><span id=s>X</span><i id=i></i></div>\
         <div id=b><span id=t>X</span><i id=j style='vertical-align:top'></i></div>\
         <div id=c><span id=u>X</span><i id=k style='vertical-align:middle'></i></div>\
         <div id=d><span id=v>X</span><i id=l style='vertical-align:bottom'></i></div>\
         <div id=e><span id=w>X</span><i id=m style='vertical-align:10px'></i></div>",
    );
    // An empty inline-block stands on the baseline with its bottom edge.
    same(p.at("a"), [0.0, 0.0, 800.0, 44.0]);
    same(p.at("i"), [20.0, 0.0, 10.0, 40.0]);
    same(p.at("s"), [0.0, 24.0, 20.0, 20.0]);
    same(p.at("b"), [0.0, 44.0, 800.0, 40.0]);
    same(p.at("t"), [0.0, 44.0, 20.0, 20.0]);
    // Middle: its centre half an x-height (8px in Ahem) above the
    // baseline, so 28px of it are above the baseline and 12px below.
    same(p.at("c"), [0.0, 84.0, 800.0, 40.0]);
    same(p.at("u"), [0.0, 96.0, 20.0, 20.0]);
    same(p.at("d"), [0.0, 124.0, 800.0, 40.0]);
    // A box at the bottom that is taller than the rest grows the line
    // upwards: the text stays at the bottom.
    same(p.at("v"), [0.0, 144.0, 20.0, 20.0]);
    same(p.at("e"), [0.0, 164.0, 800.0, 54.0]);
    same(p.at("m"), [20.0, 164.0, 10.0, 40.0]);
}

#[test]
fn forced_breaks_and_white_space() {
    let p = page(
        "",
        "<div id=a>X<br>X</div>\
         <div id=b style='width:50px;white-space:nowrap'><span id=s>XX XX XX</span></div>\
         <div id=c style='white-space:pre'><span id=t>X  X\nX</span></div>\
         <div id=d>  <span id=u>X</span>   <span id=v>X</span>  </div>",
    );
    same(p.at("a"), [0.0, 0.0, 800.0, 40.0]);
    same(p.at("s"), [0.0, 40.0, 160.0, 20.0]);
    same(p.at("c"), [0.0, 60.0, 800.0, 40.0]);
    assert_eq!(
        p.rects("t"),
        vec![[0.0, 60.0, 80.0, 20.0], [0.0, 80.0, 20.0, 20.0]]
    );
    // Spaces collapse to one between the words and to none at the ends.
    same(p.at("u"), [0.0, 100.0, 20.0, 20.0]);
    same(p.at("v"), [40.0, 100.0, 20.0, 20.0]);
    same(p.at("d"), [0.0, 100.0, 800.0, 20.0]);
}

#[test]
fn inline_boxes_with_edges() {
    let p = page(
        "",
        "<div style='margin-top:20px'><span id=a style='padding:5px;border:2px solid;margin:0 3px'>X</span><span id=b>X</span></div>\
         <div><span id=c style='letter-spacing:5px'>XXX</span><span id=d style='position:relative;left:10px;top:5px'>X</span><span id=e>X</span></div>",
    );
    // Padding and borders do not change the line; margins move things
    // sideways.
    same(p.at("a"), [3.0, 13.0, 34.0, 34.0]);
    same(p.at("b"), [40.0, 20.0, 20.0, 20.0]);
    same(p.at("c"), [0.0, 40.0, 75.0, 20.0]);
    same(p.at("d"), [85.0, 45.0, 20.0, 20.0]);
    same(p.at("e"), [95.0, 40.0, 20.0, 20.0]);
}

// ----- 10.3.7, 10.6.4 absolute positioning -----

#[test]
fn absolutely_positioned_boxes() {
    let p = page(
        ".cb { position:relative; width:200px; height:100px; border:5px solid; padding:10px; margin:20px } \
         .cb div { position:absolute }",
        "<div class=cb>\
           <div id=a style='left:10px;right:20px;top:5px;bottom:15px'></div>\
           <div id=b style='left:0;right:0;top:0;bottom:0;width:50px;height:20px;margin:auto'></div>\
           <div id=c style='left:10px;right:10px;width:50px;top:0'>X</div>\
           <div id=d style='right:10px;width:50px;bottom:0;height:10px'></div>\
           <div id=e style='top:0;left:0;width:50%;height:50%'></div>\
           <div id=f>XX</div>\
         </div>\
         <div id=g style='position:fixed;right:0;bottom:0;width:10px;height:10px'></div>",
    );
    // The containing block is the padding box: 220 by 120 at 25,25.
    same(p.at("a"), [35.0, 30.0, 190.0, 100.0]);
    same(p.at("b"), [110.0, 75.0, 50.0, 20.0]);
    // Over-constrained: `right` gives way.
    same(p.at("c"), [35.0, 25.0, 50.0, 20.0]);
    same(p.at("d"), [185.0, 135.0, 50.0, 10.0]);
    same(p.at("e"), [25.0, 25.0, 110.0, 60.0]);
    // Everything `auto`: the static position, shrunk to fit.
    same(p.at("f"), [35.0, 35.0, 40.0, 20.0]);
    same(p.at("g"), [790.0, 590.0, 10.0, 10.0]);
}

#[test]
fn relative_positioning_leaves_the_flow_alone() {
    let p = page(
        "div { height:10px }",
        "<div id=a style='position:relative;left:10px;top:20px'></div><div id=b></div>\
         <div id=c style='position:relative;right:10px;bottom:5px'></div>",
    );
    same(p.at("a"), [10.0, 20.0, 800.0, 10.0]);
    same(p.at("b"), [0.0, 10.0, 800.0, 10.0]);
    same(p.at("c"), [-10.0, 15.0, 800.0, 10.0]);
}

// ----- 17 tables -----

#[test]
fn a_table_with_separated_borders() {
    let p = page(
        "table { border-spacing:2px } td { padding:0; width:50px; height:30px }",
        "<table id=t><tr id=r><td id=a></td><td id=b></td></tr><tr><td id=c colspan=2></td></tr></table>",
    );
    same(p.at("t"), [0.0, 0.0, 106.0, 66.0]);
    same(p.at("a"), [2.0, 2.0, 50.0, 30.0]);
    same(p.at("b"), [54.0, 2.0, 50.0, 30.0]);
    same(p.at("c"), [2.0, 34.0, 102.0, 30.0]);
    same(p.at("r"), [2.0, 2.0, 102.0, 30.0]);
}

#[test]
fn a_table_with_collapsed_borders() {
    let p = page(
        "table { border-collapse:collapse } td { padding:0; width:50px; height:30px; border:2px solid }",
        "<table id=t><tr><td id=a></td><td id=b></td></tr></table>",
    );
    // Each border is shared: half of it belongs to each cell, the outer
    // halves to the table.
    same(p.at("t"), [0.0, 0.0, 106.0, 34.0]);
    same(p.at("a"), [1.0, 1.0, 52.0, 32.0]);
    same(p.at("b"), [53.0, 1.0, 52.0, 32.0]);
}

#[test]
fn table_widths_and_cell_alignment() {
    let p = page(
        "table { border-spacing:0 } td { padding:0 }",
        "<table id=t style='width:400px'><tr><td id=a>XX</td><td id=b>XXXXXX</td></tr></table>\
         <table><tr><td style='height:100px'></td><td id=c style='vertical-align:middle'><span id=s>X</span></td>\
         <td style='vertical-align:bottom'><span id=u>X</span></td><td style='vertical-align:top'><span id=v>X</span></td></tr></table>\
         <table id=w><caption id=k>XX XX XX XX</caption><tr><td>XX</td></tr></table>",
    );
    // Extra width is shared in proportion to what the columns hold.
    same(p.at("a"), [0.0, 0.0, 100.0, 20.0]);
    same(p.at("b"), [100.0, 0.0, 300.0, 20.0]);
    same(p.at("s"), [0.0, 60.0, 20.0, 20.0]);
    same(p.at("u"), [20.0, 100.0, 20.0, 20.0]);
    same(p.at("v"), [40.0, 20.0, 20.0, 20.0]);
    // A caption is as wide as the table, which is at least as wide as
    // the caption's longest word; the table's box includes it.
    same(p.at("k"), [0.0, 120.0, 40.0, 80.0]);
    same(p.at("w"), [0.0, 120.0, 40.0, 100.0]);
}

// ----- 12.5 lists -----

#[test]
fn list_items_and_their_markers() {
    let p = page(
        "ul { margin:0; padding-left:40px }",
        "<ul><li id=a><span id=s>X</span></li><li id=b style='list-style-position:inside'><span id=t>X</span></li></ul>",
    );
    // An outside marker takes no room in the item.
    same(p.at("a"), [40.0, 0.0, 760.0, 20.0]);
    same(p.at("s"), [40.0, 0.0, 20.0, 20.0]);
    // An inside marker is the first thing on the line.
    let t = p.at("t");
    assert!(t[0] > 40.0 && t[1] == 20.0, "{t:?}");
}
