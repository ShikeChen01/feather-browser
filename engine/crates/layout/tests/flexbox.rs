//! Exact geometry, painting-order, and robustness tests for CSS Flexible Box
//! Layout Module Level 1.
//!
//! Uses Ahem at 20px with line-height 1 (every glyph is 20x20px, 16px above
//! the baseline and 4px below) on an 800x600 viewport with `body { margin: 0 }`.

mod common;

use std::time::Instant;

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

fn support_img(name: &str) -> String {
    common::file_address(
        &common::engine_root()
            .join("conformance")
            .join("wpt-css2")
            .join("css")
            .join("CSS2")
            .join("support")
            .join(name),
    )
}

// ----- flex-direction & direction: rtl -----

#[test]
fn directions_row_column_and_reverse() {
    let p = page(
        ".f { display:flex; width:200px } .f > div { width:40px; height:30px }",
        "<div id=r class=f>\
           <div id=r1></div><div id=r2 style='margin-left:10px'></div>\
         </div>\
         <div id=rr class=f style='flex-direction:row-reverse'>\
           <div id=rr1 style='margin-right:10px'></div><div id=rr2></div>\
         </div>\
         <div id=c class=f style='flex-direction:column'>\
           <div id=c1 style='margin-bottom:10px'></div><div id=c2 style='margin-top:20px'></div>\
         </div>\
         <div id=cr class=f style='flex-direction:column-reverse;height:100px'>\
           <div id=cr1></div><div id=cr2 style='margin-bottom:10px'></div>\
         </div>",
    );
    // row
    same(p.at("r"), [0.0, 0.0, 200.0, 30.0]);
    same(p.at("r1"), [0.0, 0.0, 40.0, 30.0]);
    same(p.at("r2"), [50.0, 0.0, 40.0, 30.0]);
    // row-reverse (items flow right-to-left from x=200)
    same(p.at("rr"), [0.0, 30.0, 200.0, 30.0]);
    same(p.at("rr1"), [150.0, 30.0, 40.0, 30.0]);
    same(p.at("rr2"), [110.0, 30.0, 40.0, 30.0]);
    // column (vertical margins on flex items NEVER collapse: 10 + 20 = 30px gap)
    same(p.at("c"), [0.0, 60.0, 200.0, 90.0]);
    same(p.at("c1"), [0.0, 60.0, 40.0, 30.0]);
    same(p.at("c2"), [0.0, 120.0, 40.0, 30.0]);
    // column-reverse in 100px container (y=150..250): cr1 at bottom, cr2 above with 10px margin-bottom
    same(p.at("cr"), [0.0, 150.0, 200.0, 100.0]);
    same(p.at("cr1"), [0.0, 220.0, 40.0, 30.0]);
    same(p.at("cr2"), [0.0, 180.0, 40.0, 30.0]);
}

#[test]
fn rtl_writing_direction_on_row_and_column() {
    let p = page(
        ".f { display:flex; width:200px; direction:rtl } .f > div { width:40px; height:20px }",
        "<div class=f>\
           <div id=a></div><div id=b></div>\
         </div>\
         <div class=f style='flex-direction:row-reverse'>\
           <div id=c></div><div id=d></div>\
         </div>\
         <div class=f style='flex-direction:column;align-items:flex-start'>\
           <div id=e></div><div id=f style='align-self:flex-end'></div>\
         </div>",
    );
    // RTL row: main-start is right (x=200)
    same(p.at("a"), [160.0, 0.0, 40.0, 20.0]);
    same(p.at("b"), [120.0, 0.0, 40.0, 20.0]);
    // RTL row-reverse: double reversal -> main-start is left (x=0)
    same(p.at("c"), [0.0, 20.0, 40.0, 20.0]);
    same(p.at("d"), [40.0, 20.0, 40.0, 20.0]);
    // RTL column: cross-start is right, cross-end is left
    same(p.at("e"), [160.0, 40.0, 40.0, 20.0]);
    same(p.at("f"), [0.0, 60.0, 40.0, 20.0]);
}

// ----- flex-grow, flex-shrink, flex-basis & §9.7 freezing loop -----

#[test]
fn flex_grow_shrink_and_basis() {
    let p = page(
        ".f { display:flex; width:300px } .f > div { height:20px }",
        // 1) flex-grow 1 : 2 : 1 with flex: 1 (basis 0%)
        "<div class=f>\
           <div id=g1 style='flex:1'></div>\
           <div id=g2 style='flex:2'></div>\
           <div id=g3 style='flex:1'></div>\
         </div>\
         <!-- 2) fractional flex-grow sum < 1 (0.25 + 0.25 = 0.5 of 200px free space) -->\
         <div class=f>\
           <div id=fg1 style='flex:0.25 0 50px'></div>\
           <div id=fg2 style='flex:0.25 0 50px'></div>\
         </div>\
         <!-- 3) scaled flex-shrink: 200*1=200 vs 400*2=800 -> shrink -60 and -240 -->\
         <div class=f>\
           <div id=s1 style='flex:0 1 200px;min-width:0'></div>\
           <div id=s2 style='flex:0 2 400px;min-width:0'></div>\
         </div>\
         <!-- 4) flex-basis: px, %, calc, content, auto -->\
         <div class=f>\
           <div id=b1 style='flex:0 0 25%'></div>\
           <div id=b2 style='flex:0 0 calc(50% - 25px)'></div>\
           <div id=b3 style='flex:0 0 content;width:10px'>XX</div>\
           <div id=b4 style='flex:0 0 auto;width:60px'></div>\
         </div>",
    );
    same(p.at("g1"), [0.0, 0.0, 75.0, 20.0]);
    same(p.at("g2"), [75.0, 0.0, 150.0, 20.0]);
    same(p.at("g3"), [225.0, 0.0, 75.0, 20.0]);

    // 200px free space * 0.25 = 50px each -> 100px each
    same(p.at("fg1"), [0.0, 20.0, 100.0, 20.0]);
    same(p.at("fg2"), [100.0, 20.0, 100.0, 20.0]);

    same(p.at("s1"), [0.0, 40.0, 140.0, 20.0]);
    same(p.at("s2"), [140.0, 40.0, 160.0, 20.0]);

    // 25% of 300 = 75; calc = 125; content("XX") = 40 (ignores width:10px); auto->width = 60
    same(p.at("b1"), [0.0, 60.0, 75.0, 20.0]);
    same(p.at("b2"), [75.0, 60.0, 125.0, 20.0]);
    same(p.at("b3"), [200.0, 60.0, 40.0, 20.0]);
    same(p.at("b4"), [240.0, 60.0, 60.0, 20.0]);
}

#[test]
fn freezing_loop_min_max_and_auto_minimum_size() {
    let p = page(
        ".f { display:flex; width:300px } .f > div { height:20px }",
        // 1) Grow with max-width freeze redistributing to siblings:
        //    A capped at 50; remaining 250 split 1:2 -> B=83.33, C=166.67.
        "<div class=f>\
           <div id=m1 style='flex:1;max-width:50px'></div>\
           <div id=m2 style='flex:1'></div>\
           <div id=m3 style='flex:2'></div>\
         </div>\
         <!-- 2) Shrink with min-width freeze redistributing deficit: -->\
         <!--    3 items of basis 200 (sum 600, deficit -300). A has min-width:150 -> freezes at 150, -->\
         <!--    remaining 150 split equally between B and C -> 75 each! -->\
         <div class=f>\
           <div id=k1 style='flex:0 1 200px;min-width:150px'></div>\
           <div id=k2 style='flex:0 1 200px;min-width:0'></div>\
           <div id=k3 style='flex:0 1 200px;min-width:0'></div>\
         </div>\
         <!-- 3) Automatic minimum size (min-width:auto) vs overflow:hidden vs min-width:0 -->\
         <div class=f style='width:120px'>\
           <div id=a1 style='flex:1'>XXXX</div>\
           <div id=a2 style='flex:1'>XX</div>\
         </div>\
         <div class=f style='width:120px'>\
           <div id=o1 style='flex:1;overflow:hidden'>XXXX</div>\
           <div id=o2 style='flex:1;min-width:0'>XXXX</div>\
         </div>",
    );
    same(p.at("m1"), [0.0, 0.0, 50.0, 20.0]);
    same(p.at("m2"), [50.0, 0.0, 83.33, 20.0]);
    same(p.at("m3"), [133.33, 0.0, 166.67, 20.0]);

    same(p.at("k1"), [0.0, 20.0, 150.0, 20.0]);
    same(p.at("k2"), [150.0, 20.0, 75.0, 20.0]);
    same(p.at("k3"), [225.0, 20.0, 75.0, 20.0]);

    // "XXXX" has min-content 80px -> auto minimum freezes a1 at 80px, a2 gets 40px
    same(p.at("a1"), [0.0, 40.0, 80.0, 20.0]);
    same(p.at("a2"), [80.0, 40.0, 40.0, 20.0]);
    // overflow:hidden & min-width:0 disable automatic minimum size -> 60px each
    same(p.at("o1"), [0.0, 60.0, 60.0, 20.0]);
    same(p.at("o2"), [60.0, 60.0, 60.0, 20.0]);
}

#[test]
fn box_sizing_and_column_flexing() {
    let p = page(
        "",
        "<div style='display:flex;width:220px;padding:10px;box-sizing:border-box'>\
           <div id=bx1 style='flex:0 0 100px;padding:10px;border:5px solid;box-sizing:border-box;height:40px'></div>\
           <div id=bx2 style='flex:1;height:40px'></div>\
         </div>\
         <div id=col style='display:flex;flex-direction:column;width:100px;height:200px'>\
           <div id=cf1 style='flex:1'></div>\
           <div id=cf2 style='flex:3'></div>\
         </div>\
         <!-- height:auto with min-height:120px grows flex:1 child -->\
         <div id=colmin style='display:flex;flex-direction:column;width:100px;min-height:120px'>\
           <div id=cm1 style='flex:1;height:20px'></div>\
         </div>",
    );
    // Container content width = 200; bx1 border-box = 100, bx2 = 100
    same(p.at("bx1"), [10.0, 10.0, 100.0, 40.0]);
    same(p.at("bx2"), [110.0, 10.0, 100.0, 40.0]);

    // Column flexing in 200px height: 50px + 150px
    same(p.at("cf1"), [0.0, 60.0, 100.0, 50.0]);
    same(p.at("cf2"), [0.0, 110.0, 100.0, 150.0]);

    same(p.at("colmin"), [0.0, 260.0, 100.0, 120.0]);
    same(p.at("cm1"), [0.0, 260.0, 100.0, 120.0]);
}

// ----- flex-wrap & multi-line align-content -----

#[test]
fn wrap_wrap_reverse_and_align_content() {
    let p = page(
        ".f { display:flex; flex-wrap:wrap; width:200px } .f > div { width:120px; height:30px }",
        // 1) wrap with height:auto
        "<div id=w1 class=f>\
           <div id=w1a></div><div id=w1b></div>\
         </div>\
         <!-- 2) wrap-reverse with height:auto (line 1 at bottom, line 2 at top) -->\
         <div id=w2 class=f style='flex-wrap:wrap-reverse'>\
           <div id=w2a style='height:20px'></div><div id=w2b style='height:40px'></div>\
         </div>\
         <!-- 3) align-content: stretch (default) splits 120px across 2 lines -> 60px each -->\
         <div class=f style='height:120px'>\
           <div id=ac_st1 style='height:auto'>X</div>\
           <div id=ac_st2 style='height:auto'>X</div>\
         </div>\
         <!-- 4) align-content: space-between in 120px -->\
         <div class=f style='height:120px;align-content:space-between'>\
           <div id=ac_sb1></div><div id=ac_sb2></div>\
         </div>\
         <!-- 5) align-content: space-around in 120px (free 60 -> 15, 30, 15) -->\
         <div class=f style='height:120px;align-content:space-around'>\
           <div id=ac_sa1></div><div id=ac_sa2></div>\
         </div>\
         <!-- 6) align-content: space-evenly in 120px (free 60 -> 20, 20, 20) -->\
         <div class=f style='height:120px;align-content:space-evenly'>\
           <div id=ac_se1></div><div id=ac_se2></div>\
         </div>\
         <!-- 7) align-content: center & flex-end -->\
         <div class=f style='height:120px;align-content:center'>\
           <div id=ac_c1></div><div id=ac_c2></div>\
         </div>\
         <div class=f style='height:120px;align-content:flex-end'>\
           <div id=ac_e1></div><div id=ac_e2></div>\
         </div>",
    );
    same(p.at("w1"), [0.0, 0.0, 200.0, 60.0]);
    same(p.at("w1a"), [0.0, 0.0, 120.0, 30.0]);
    same(p.at("w1b"), [0.0, 30.0, 120.0, 30.0]);

    // w2 starts at y=60, total height 60: line 1 (h=20) at y=100, line 2 (h=40) at y=60
    same(p.at("w2"), [0.0, 60.0, 200.0, 60.0]);
    same(p.at("w2a"), [0.0, 100.0, 120.0, 20.0]);
    same(p.at("w2b"), [0.0, 60.0, 120.0, 40.0]);

    // align-content: stretch at y=120..240
    same(p.at("ac_st1"), [0.0, 120.0, 120.0, 60.0]);
    same(p.at("ac_st2"), [0.0, 180.0, 120.0, 60.0]);

    // space-between at y=240..360
    same(p.at("ac_sb1"), [0.0, 240.0, 120.0, 30.0]);
    same(p.at("ac_sb2"), [0.0, 330.0, 120.0, 30.0]);

    // space-around at y=360..480: y+15 and y+75
    same(p.at("ac_sa1"), [0.0, 375.0, 120.0, 30.0]);
    same(p.at("ac_sa2"), [0.0, 435.0, 120.0, 30.0]);

    // space-evenly at y=480..600: y+20 and y+70
    same(p.at("ac_se1"), [0.0, 500.0, 120.0, 30.0]);
    same(p.at("ac_se2"), [0.0, 550.0, 120.0, 30.0]);

    // center at y=600..720: y+30 and y+60
    same(p.at("ac_c1"), [0.0, 630.0, 120.0, 30.0]);
    same(p.at("ac_c2"), [0.0, 660.0, 120.0, 30.0]);

    // flex-end at y=720..840: y+60 and y+90
    same(p.at("ac_e1"), [0.0, 780.0, 120.0, 30.0]);
    same(p.at("ac_e2"), [0.0, 810.0, 120.0, 30.0]);
}

#[test]
fn column_wrap_and_wrap_reverse() {
    let p = page(
        ".f { display:flex; flex-direction:column; width:200px; height:100px } \
         .f > div { width:40px; height:60px }",
        "<div class=f style='flex-wrap:wrap;align-content:flex-start'>\
           <div id=cw1></div><div id=cw2></div>\
         </div>\
         <div class=f style='flex-wrap:wrap-reverse;align-content:flex-start'>\
           <div id=cr1></div><div id=cr2></div>\
         </div>",
    );
    // column wrap: col 1 at x=0, col 2 at x=40
    same(p.at("cw1"), [0.0, 0.0, 40.0, 60.0]);
    same(p.at("cw2"), [40.0, 0.0, 40.0, 60.0]);
    // column wrap-reverse: col 1 at x=160, col 2 at x=120
    same(p.at("cr1"), [160.0, 100.0, 40.0, 60.0]);
    same(p.at("cr2"), [120.0, 100.0, 40.0, 60.0]);
}

// ----- justify-content (all values + negative free space overflow) -----

#[test]
fn justify_content_all_values_and_overflow() {
    let p = page(
        ".f { display:flex; width:200px } .f > div { width:40px; height:10px; flex-shrink:0 }",
        "<div class=f style='justify-content:flex-start'><div id=fs1></div><div id=fs2></div></div>\
         <div class=f style='justify-content:flex-end'><div id=fe1></div><div id=fe2></div></div>\
         <div class=f style='justify-content:center'><div id=c1></div><div id=c2></div></div>\
         <div class=f style='justify-content:space-between'><div id=sb1></div><div id=sb2></div><div id=sb3></div></div>\
         <div class=f style='justify-content:space-around'><div id=sa1></div><div id=sa2></div></div>\
         <div class=f style='justify-content:space-evenly'><div id=se1></div><div id=se2></div></div>\
         <!-- start / end / left / right with row-reverse -->\
         <div class=f style='flex-direction:row-reverse;justify-content:start'><div id=rs1></div></div>\
         <div class=f style='flex-direction:row-reverse;justify-content:right'><div id=rr1></div></div>\
         <div class=f style='flex-direction:row-reverse;justify-content:left'><div id=rl1></div></div>\
         <!-- Overflow (negative free space = -40): space-between -> flex-start, space-around/evenly -> center -->\
         <div class=f style='width:100px;justify-content:space-between'><div id=osb style='width:140px'></div></div>\
         <div class=f style='width:100px;justify-content:space-around'><div id=osa style='width:140px'></div></div>\
         <div class=f style='width:100px;justify-content:space-evenly'><div id=ose style='width:140px'></div></div>\
         <div class=f style='width:100px;justify-content:flex-end'><div id=ofe style='width:140px'></div></div>",
    );
    same(p.at("fs1"), [0.0, 0.0, 40.0, 10.0]);
    same(p.at("fs2"), [40.0, 0.0, 40.0, 10.0]);

    same(p.at("fe1"), [120.0, 10.0, 40.0, 10.0]);
    same(p.at("fe2"), [160.0, 10.0, 40.0, 10.0]);

    same(p.at("c1"), [60.0, 20.0, 40.0, 10.0]);
    same(p.at("c2"), [100.0, 20.0, 40.0, 10.0]);

    // 3 items * 40 = 120, free = 80 -> gap 40
    same(p.at("sb1"), [0.0, 30.0, 40.0, 10.0]);
    same(p.at("sb2"), [80.0, 30.0, 40.0, 10.0]);
    same(p.at("sb3"), [160.0, 30.0, 40.0, 10.0]);

    // 2 items * 40 = 80, free = 120 -> 30, 60, 30
    same(p.at("sa1"), [30.0, 40.0, 40.0, 10.0]);
    same(p.at("sa2"), [130.0, 40.0, 40.0, 10.0]);

    // 2 items * 40 = 80, free = 120 -> 40, 40, 40
    same(p.at("se1"), [40.0, 50.0, 40.0, 10.0]);
    same(p.at("se2"), [120.0, 50.0, 40.0, 10.0]);

    // row-reverse + start (writing-mode start = left), right = 160, left = 0
    same(p.at("rs1"), [0.0, 60.0, 40.0, 10.0]);
    same(p.at("rr1"), [160.0, 70.0, 40.0, 10.0]);
    same(p.at("rl1"), [0.0, 80.0, 40.0, 10.0]);

    // Overflow negative free space (-40)
    same(p.at("osb"), [0.0, 90.0, 140.0, 10.0]);
    same(p.at("osa"), [-20.0, 100.0, 140.0, 10.0]);
    same(p.at("ose"), [-20.0, 110.0, 140.0, 10.0]);
    same(p.at("ofe"), [-40.0, 120.0, 140.0, 10.0]);
}

// ----- align-items & align-self (incl. baseline & stretch + % child height) -----

#[test]
fn align_items_align_self_and_baseline() {
    let p = page(
        ".f { display:flex; width:300px; height:100px }",
        "<div class=f style='align-items:center'>\
           <div id=s1 style='width:30px;height:20px'></div>\
           <div id=s2 style='width:30px;align-self:stretch'></div>\
           <div id=s3 style='width:30px;height:20px;align-self:flex-start'></div>\
           <div id=s4 style='width:30px;height:20px;align-self:flex-end'></div>\
           <div id=s5 style='width:30px;align-self:stretch;max-height:60px'><div id=s5c style='height:50%'></div></div>\
         </div>\
         <!-- Baseline alignment: 40px Ahem (ascent 32, descent 8) + 20px Ahem (ascent 16, descent 4) + empty 20px box -->\
         <div id=bl class=f style='height:auto;align-items:baseline'>\
           <div id=bl1 style='font-size:40px'>X</div>\
           <div id=bl2 style='font-size:20px'>X</div>\
           <div id=bl3 style='width:20px;height:20px'></div>\
         </div>\
         <!-- Single-line min-height clamps line cross size -->\
         <div style='display:flex;min-height:80px;align-items:center'>\
           <div id=mh style='width:20px;height:20px'></div>\
         </div>",
    );
    same(p.at("s1"), [0.0, 40.0, 30.0, 20.0]);
    same(p.at("s2"), [30.0, 0.0, 30.0, 100.0]);
    same(p.at("s3"), [60.0, 0.0, 30.0, 20.0]);
    same(p.at("s4"), [90.0, 80.0, 30.0, 20.0]);
    // s5 stretched to max-height 60; child height:50% resolves to 30px (Flexbox §9.8)
    same(p.at("s5"), [120.0, 0.0, 30.0, 60.0]);
    same(p.at("s5c"), [120.0, 0.0, 30.0, 30.0]);

    // Baseline alignment at y=100: shared baseline is at 100 + 32 = 132
    // bl1 (ascent 32): y = 100; bl2 (ascent 16): y = 116; bl3 (empty h=20, baseline at bottom 20): y = 112
    same(p.at("bl"), [0.0, 100.0, 300.0, 40.0]);
    same(p.at("bl1"), [0.0, 100.0, 40.0, 40.0]);
    same(p.at("bl2"), [40.0, 116.0, 20.0, 20.0]);
    same(p.at("bl3"), [60.0, 112.0, 20.0, 20.0]);

    // Single-line min-height 80px at y=140 -> centered 20px item at y=170
    same(p.at("mh"), [0.0, 170.0, 20.0, 20.0]);
}

// ----- margin: auto on both axes -----

#[test]
fn margin_auto_centering_and_pushing() {
    let p = page(
        ".f { display:flex; width:200px; height:100px }",
        // 1) margin: auto centers both axes
        "<div class=f>\
           <div id=c style='width:40px;height:20px;margin:auto'></div>\
         </div>\
         <!-- 2) margin-left: auto pushes trailing items to the right (overrides justify-content) -->\
         <div class=f style='height:30px;justify-content:center'>\
           <div id=p1 style='width:30px;height:10px'></div>\
           <div id=p2 style='width:30px;height:10px;margin-left:auto'></div>\
           <div id=p3 style='width:30px;height:10px'></div>\
         </div>\
         <!-- 3) cross margin-top:auto pushes to bottom (overrides align-items:stretch) -->\
         <div class=f style='height:80px;align-items:stretch'>\
           <div id=b1 style='width:40px;height:20px;margin-top:auto'></div>\
           <div id=b2 style='width:40px;margin:auto 0'>X</div>\
         </div>",
    );
    same(p.at("c"), [80.0, 40.0, 40.0, 20.0]);

    same(p.at("p1"), [0.0, 100.0, 30.0, 10.0]);
    same(p.at("p2"), [140.0, 100.0, 30.0, 10.0]);
    same(p.at("p3"), [170.0, 100.0, 30.0, 10.0]);

    // y=130..210: b1 at bottom (190), b2 centered vertically (160, height 20, NOT stretched)
    same(p.at("b1"), [0.0, 190.0, 40.0, 20.0]);
    same(p.at("b2"), [40.0, 160.0, 40.0, 20.0]);
}

// ----- row-gap & column-gap -----

#[test]
fn row_gap_and_column_gap() {
    let p = page(
        "",
        // 1) Row nowrap with column-gap & flex:1 (gap subtracted before growing!)
        "<div style='display:flex;width:220px;column-gap:10px'>\
           <div id=rg1 style='flex:1;height:20px'></div>\
           <div id=rg2 style='flex:1;height:20px'></div>\
           <div id=rg3 style='flex:1;height:20px'></div>\
         </div>\
         <!-- 2) Row wrap with gap shorthand (row-gap:15px, column-gap:10px) -->\
         <div id=wg style='display:flex;flex-wrap:wrap;width:100px;gap:15px 10px'>\
           <div id=w1 style='width:45px;height:20px'></div>\
           <div id=w2 style='width:45px;height:20px'></div>\
           <div id=w3 style='width:45px;height:20px'></div>\
         </div>\
         <!-- 3) Column with row-gap -->\
         <div id=cg style='display:flex;flex-direction:column;width:100px;row-gap:12px'>\
           <div id=c1 style='height:20px'></div>\
           <div id=c2 style='height:20px'></div>\
           <div id=c3 style='height:20px'></div>\
         </div>",
    );
    // 220 - 2*10 = 200 / 3 = 66.67 each
    same(p.at("rg1"), [0.0, 0.0, 66.67, 20.0]);
    same(p.at("rg2"), [76.67, 0.0, 66.67, 20.0]);
    same(p.at("rg3"), [153.33, 0.0, 66.67, 20.0]);

    // 45 + 10 + 45 = 100 fits on line 1; w3 wraps to line 2 with row-gap 15
    same(p.at("wg"), [0.0, 20.0, 100.0, 55.0]);
    same(p.at("w1"), [0.0, 20.0, 45.0, 20.0]);
    same(p.at("w2"), [55.0, 20.0, 45.0, 20.0]);
    same(p.at("w3"), [0.0, 55.0, 45.0, 20.0]);

    // Column with row-gap 12: total height 20+12+20+12+20 = 84
    same(p.at("cg"), [0.0, 75.0, 100.0, 84.0]);
    same(p.at("c1"), [0.0, 75.0, 100.0, 20.0]);
    same(p.at("c2"), [0.0, 107.0, 100.0, 20.0]);
    same(p.at("c3"), [0.0, 139.0, 100.0, 20.0]);
}

// ----- order reordering & painting order (incl. static z-index) -----

#[test]
fn order_reordering_and_paint_order() {
    let p = page(
        "",
        // Layout order: d (-1), a (0), c (0, tie keeps DOM order), b (2)
        "<div style='display:flex;width:200px'>\
           <div id=a style='width:30px;height:20px'></div>\
           <div id=b style='width:30px;height:20px;order:2'></div>\
           <div id=c style='width:30px;height:20px;order:0'></div>\
           <div id=d style='width:30px;height:20px;order:-1'></div>\
         </div>\
         <!-- Paint order: first DOM child has order:2 (red) and overlaps order:1 (blue) -> red MUST paint on top -->\
         <div style='display:flex;width:100px'>\
           <div style='order:2;width:40px;height:40px;background:#ff0000;margin-left:-20px'></div>\
           <div style='order:1;width:40px;height:40px;background:#0000ff'></div>\
         </div>\
         <!-- Static z-index on flex item creates stacking context (Flexbox §5.4): green z-index:1 paints over red order:2 -->\
         <div style='display:flex;width:100px'>\
           <div style='order:2;width:40px;height:40px;background:#ff0000;margin-left:-20px'></div>\
           <div style='order:1;z-index:1;width:40px;height:40px;background:#00ff00'></div>\
         </div>",
    );
    same(p.at("d"), [0.0, 0.0, 30.0, 20.0]);
    same(p.at("a"), [30.0, 0.0, 30.0, 20.0]);
    same(p.at("c"), [60.0, 0.0, 30.0, 20.0]);
    same(p.at("b"), [90.0, 0.0, 30.0, 20.0]);

    // Overlap region of second row is x=20..40, y=20..60: red (order:2) on top of blue (order:1)
    assert_eq!(p.pixel(30, 40), [255, 0, 0]);
    // Overlap region of third row is x=20..40, y=60..100: green (z-index:1) on top of red (order:2)
    assert_eq!(p.pixel(30, 80), [0, 255, 0]);
}

// ----- inline-flex, baselines, nested flex, anonymous items, float/visibility -----

#[test]
fn inline_flex_shrink_to_fit_and_baseline() {
    let p = page(
        "",
        "<div>\
           <span id=txt>X</span>\
           <div id=if1 style='display:inline-flex;column-gap:10px'>\
             <div style='width:30px;height:20px'>X</div>\
             <div style='width:50px;height:20px'>X</div>\
           </div>\
         </div>\
         <!-- inline-flex with padding-top aligns its first flex item's baseline with sibling text -->\
         <div>\
           <span id=t2>X</span>\
           <div id=if2 style='display:inline-flex;padding-top:10px'>\
             <div id=if2a>X</div>\
           </div>\
         </div>\
         <!-- inline-flex column shrinks to max child width; first item (h=10) sets baseline at 10 -> y = 50 + (16 - 10) = 56 -->\
         <div>\
           <div id=ifcol style='display:inline-flex;flex-direction:column'>\
             <div style='width:40px;height:10px'></div>\
             <div style='width:90px;height:15px'></div>\
           </div>\
           <div id=ifcol_top style='display:inline-flex;flex-direction:column;vertical-align:top'>\
             <div style='width:40px;height:10px'></div>\
             <div style='width:90px;height:15px'></div>\
           </div>\
         </div>\
         <!-- inline-flex wrap inside narrow container shrinks to max-content capped at available width -->\
         <div style='width:120px'>\
           <div id=ifwrap style='display:inline-flex;flex-wrap:wrap;column-gap:10px'>\
             <div style='width:70px;height:20px'></div>\
             <div style='width:70px;height:20px'></div>\
           </div>\
         </div>",
    );
    // Shrink-to-fit: 30 + 10 + 50 = 90
    same(p.at("txt"), [0.0, 0.0, 20.0, 20.0]);
    same(p.at("if1"), [20.0, 0.0, 90.0, 20.0]);

    // Second line starts at y=20; if2 has padding-top:10, so if2a baseline is at if2.y + 10 + 16.
    // t2 baseline must equal if2a baseline -> t2 sits 10px below line top (y=30), if2 at y=20!
    same(p.at("if2"), [20.0, 20.0, 20.0, 30.0]);
    same(p.at("if2a"), [20.0, 30.0, 20.0, 20.0]);
    same(p.at("t2"), [0.0, 30.0, 20.0, 20.0]);

    // First flex item has synthesized baseline 10px; aligned to 16px strut ascent -> y = 56
    same(p.at("ifcol"), [0.0, 56.0, 90.0, 25.0]);
    same(p.at("ifcol_top"), [90.0, 50.0, 90.0, 25.0]);
    // Line 3 height is max(31 from ifcol 6+25, 25 from ifcol_top) = 31 -> y=81; ifwrap clamped to 120px and wraps to 2 lines (40px)
    same(p.at("ifwrap"), [0.0, 81.0, 120.0, 40.0]);
}

#[test]
fn nested_flex_containers() {
    let p = page(
        "",
        "<div style='display:flex;width:400px;height:100px'>\
           <div id=left style='display:flex;flex-direction:column;flex:1;justify-content:space-between'>\
             <div id=lt style='height:20px'></div>\
             <div id=lb style='height:20px'></div>\
           </div>\
           <div id=right style='display:flex;flex:1;justify-content:center;align-items:center'>\
             <div id=rc style='width:50px;height:40px'></div>\
           </div>\
         </div>",
    );
    same(p.at("left"), [0.0, 0.0, 200.0, 100.0]);
    same(p.at("lt"), [0.0, 0.0, 200.0, 20.0]);
    same(p.at("lb"), [0.0, 80.0, 200.0, 20.0]);
    same(p.at("right"), [200.0, 0.0, 200.0, 100.0]);
    same(p.at("rc"), [275.0, 30.0, 50.0, 40.0]);
}

#[test]
fn anonymous_flex_items_and_whitespace_dropping() {
    let p = page(
        "",
        // Whitespace-only text between and around flex items MUST NOT create flex items or gaps.
        "<div id=f1 style='display:flex;width:200px;justify-content:space-between'>\n   \
           <div id=a style='width:40px;height:20px'></div>\n   \
           <div id=b style='width:40px;height:20px'></div>\n   \
         </div>\
         <!-- Non-whitespace bare text becomes an anonymous flex item! -->\
         <div id=f2 style='display:flex;width:200px;justify-content:space-between'>\
           XX\
           <div id=c style='width:40px;height:20px'></div>\
         </div>\
         <!-- Bare text only inside a flex container is centered as an anonymous flex item -->\
         <div id=f3 style='display:flex;width:200px;height:60px;justify-content:center;align-items:center'>\
           <span style='display:contents'>XX</span>\
         </div>",
    );
    same(p.at("a"), [0.0, 0.0, 40.0, 20.0]);
    same(p.at("b"), [160.0, 0.0, 40.0, 20.0]);

    // Anonymous text "XX" is at x=0 (40px wide), div #c is at x=160
    same(p.at("c"), [160.0, 20.0, 40.0, 20.0]);
    same(p.at("f2"), [0.0, 20.0, 200.0, 20.0]);
    same(p.at("f3"), [0.0, 40.0, 200.0, 60.0]);
}

#[test]
fn replaced_img_flex_items() {
    let img100 = support_img("100x100-lime.png");
    let img50 = support_img("50x50-green.png");
    let p = page(
        "",
        &format!(
            "<div style='display:flex;width:300px;align-items:flex-start'>\
               <img id=i1 src='{img100}'>\
               <img id=i2 src='{img50}' style='width:80px'>\
               <img id=i3 src='{img100}' style='height:40px;aspect-ratio:2/1'>\
             </div>\
             <!-- Stretched replaced item in definite-height single-line row keeps ratio via §9.2.3.B -->\
             <div style='display:flex;width:300px;height:60px'>\
               <img id=i4 src='{img100}'>\
             </div>\
             <!-- Flexing replaced item scales cross axis by aspect ratio when align-items:flex-start -->\
             <div style='display:flex;width:200px;align-items:flex-start'>\
               <img id=i5 src='{img100}' style='flex:1;min-width:0;aspect-ratio:2/1'>\
             </div>"
        ),
    );
    same(p.at("i1"), [0.0, 0.0, 100.0, 100.0]);
    same(p.at("i2"), [100.0, 0.0, 80.0, 80.0]);
    same(p.at("i3"), [180.0, 0.0, 80.0, 40.0]);

    // Definite cross height 60px + ratio 1:1 -> 60x60
    same(p.at("i4"), [0.0, 100.0, 60.0, 60.0]);

    // Flexed to width 200px + aspect-ratio 2/1 -> 200x100
    same(p.at("i5"), [0.0, 160.0, 200.0, 100.0]);
}

#[test]
fn abspos_children_inside_flex_container() {
    let p = page(
        ".f { display:flex; position:relative; width:200px; height:100px }",
        // Abspos child does not create gaps or affect flex items; static position follows justify-content & align-items
        "<div class=f style='justify-content:center;align-items:center;column-gap:20px'>\
           <div id=item1 style='width:50px;height:20px'></div>\
           <div id=abs_c style='position:absolute;width:40px;height:20px'></div>\
           <div id=abs_end style='position:absolute;width:30px;height:10px;align-self:flex-end'></div>\
           <div id=abs_exp style='position:absolute;left:5px;top:7px;width:20px;height:20px'></div>\
           <div id=item2 style='width:50px;height:20px'></div>\
         </div>\
         <!-- flex-end + flex-end static position -->\
         <div class=f style='justify-content:flex-end;align-items:flex-end'>\
           <div id=abs_br style='position:absolute;width:40px;height:30px'></div>\
         </div>",
    );
    // item1 (50) + gap (20) + item2 (50) = 120, centered in 200 -> x=40 and x=110 (abspos didn't add a gap!)
    same(p.at("item1"), [40.0, 40.0, 50.0, 20.0]);
    same(p.at("item2"), [110.0, 40.0, 50.0, 20.0]);
    // abs_c centered in 200x100 -> (80, 40)
    same(p.at("abs_c"), [80.0, 40.0, 40.0, 20.0]);
    // abs_end horizontally centered (85), vertically flex-end (90)
    same(p.at("abs_end"), [85.0, 90.0, 30.0, 10.0]);
    // abs_exp uses explicit offsets
    same(p.at("abs_exp"), [5.0, 7.0, 20.0, 20.0]);
    // abs_br at bottom-right of second container (y=100..200)
    same(p.at("abs_br"), [160.0, 170.0, 40.0, 30.0]);
}

#[test]
fn float_clear_and_visibility_collapse_on_flex_items() {
    let p = page(
        "",
        "<div style='display:flex;width:200px'>\
           <div id=fl1 style='float:right;width:40px;height:20px;background:#00ff00'></div>\
           <div id=fl2 style='float:left;clear:both;width:40px;height:20px;visibility:collapse;background:#ff0000'></div>\
           <div id=fl3 style='width:40px;height:20px;background:#0000ff'></div>\
         </div>",
    );
    // float and clear have NO effect on flex items -> laid out left-to-right at 0, 40, 80
    same(p.at("fl1"), [0.0, 0.0, 40.0, 20.0]);
    same(p.at("fl2"), [40.0, 0.0, 40.0, 20.0]);
    same(p.at("fl3"), [80.0, 0.0, 40.0, 20.0]);
    // visibility: collapse is not painted (white canvas shows through at x=60, y=10)
    assert_eq!(p.pixel(20, 10), [0, 255, 0]);
    assert_eq!(p.pixel(60, 10), [255, 255, 255]);
    assert_eq!(p.pixel(100, 10), [0, 0, 255]);
}

#[test]
fn extra_edge_cases_abspos_flex_container_relpos_items_pseudo_table_overflow() {
    let p = page(
        "#pf::before { content:'X'; width:30px } #pf::after { content:'X'; width:30px }",
        // 1) flex:1 (basis 0%) in height:auto column container resolves as content, NOT 0
        "<div id=colauto style='display:flex;flex-direction:column;width:100px'>\
           <div id=ca1 style='flex:1'>X</div>\
           <div id=ca2 style='flex:1'>X<br>X</div>\
         </div>\
         <!-- 2) Flex container itself is position:absolute with top/bottom stretched height -->\
         <div style='position:relative;width:200px;height:100px'>\
           <div id=af style='position:absolute;top:10px;bottom:10px;left:20px;display:flex;align-items:center'>\
             <div id=afc style='width:40px;height:20px'></div>\
           </div>\
         </div>\
         <!-- 3) ::before and ::after become flex items -->\
         <div id=pf style='display:flex;width:100px;justify-content:space-between'>\
           <div id=pfm style='width:20px;height:20px'></div>\
         </div>\
         <!-- 4) position:relative flex item with abspos child moves together -->\
         <div style='display:flex;width:200px'>\
           <div style='width:50px;height:20px'></div>\
           <div id=rel style='position:relative;left:10px;top:5px;width:50px;height:20px'>\
             <div id=rel_abs style='position:absolute;right:0;bottom:0;width:10px;height:10px'></div>\
           </div>\
         </div>\
         <!-- 5) Table flex item & flex container margins do not collapse with items -->\
         <div id=mfc style='display:flex;margin-top:10px'>\
           <div id=mfi style='margin-top:20px;width:30px;height:10px'></div>\
           <table id=tbl style='border-spacing:0'><tr><td style='padding:0;width:40px;height:20px'></td></tr></table>\
         </div>\
         <!-- 6) overflow:hidden clips overflowing flex item -->\
         <div style='display:flex;width:40px;height:20px;overflow:hidden;background:#0000ff'>\
           <div style='flex-shrink:0;width:80px;height:20px;background:#ff0000'></div>\
         </div>",
    );
    // 1) height:auto column with flex:1 -> content heights 20 + 40 = 60
    same(p.at("colauto"), [0.0, 0.0, 100.0, 60.0]);
    same(p.at("ca1"), [0.0, 0.0, 100.0, 20.0]);
    same(p.at("ca2"), [0.0, 20.0, 100.0, 40.0]);

    // 2) abspos flex container at y=60+10=70, h=80, shrink-to-fit w=40; child centered at y=70+30=100
    same(p.at("af"), [20.0, 70.0, 40.0, 80.0]);
    same(p.at("afc"), [20.0, 100.0, 40.0, 20.0]);

    // 3) ::before (30) + #pfm (20) + ::after (30) in 100px space-between -> gaps 10 -> #pfm at x=40
    same(p.at("pfm"), [40.0, 160.0, 20.0, 20.0]);

    // 4) rel item at (50+10, 180+5) = (60, 185); its bottom-right abspos child at (100, 195)
    same(p.at("rel"), [60.0, 185.0, 50.0, 20.0]);
    same(p.at("rel_abs"), [100.0, 195.0, 10.0, 10.0]);

    // 5) mfc margin-top 10 (y=210), mfi margin-top 20 inside (y=230), table at x=30, y=210
    same(p.at("mfc"), [0.0, 210.0, 800.0, 30.0]);
    same(p.at("mfi"), [0.0, 230.0, 30.0, 10.0]);
    same(p.at("tbl"), [30.0, 210.0, 40.0, 30.0]);

    // 6) overflow:hidden at y=240..260 clips red child past x=40 -> x=20 is red, x=60 is white
    assert_eq!(p.pixel(20, 250), [255, 0, 0]);
    assert_eq!(p.pixel(60, 250), [255, 255, 255]);
}

// ----- Hostile / Robustness tests -----

#[test]
fn hostile_nested_flex_and_many_items_and_extreme_values() {
    // 1) 100 nested flex containers (row, column, and alternating row/column with flex:1)
    for pattern in ["row", "column", "alt"] {
        let mut html = String::from("<!DOCTYPE html><body style='margin:0'>");
        for i in 0..100 {
            let dir = match pattern {
                "row" => "row",
                "column" => "column",
                _ if i % 2 == 0 => "row",
                _ => "column",
            };
            let height = if i == 0 { ";height:400px" } else { "" };
            html.push_str(&format!(
                "<div style='display:flex;flex-direction:{dir};flex:1{height}'>"
            ));
        }
        html.push_str("ok");
        for _ in 0..100 {
            html.push_str("</div>");
        }
        let started = Instant::now();
        let laid = common::document(&html);
        assert!(
            started.elapsed().as_secs() < 5,
            "100 nested {pattern} flex containers took {:?}",
            started.elapsed()
        );
        let (w, h) = laid.rendered.layout.size();
        assert!(w.is_finite() && h.is_finite());
        let dump = laid.dump();
        assert!(!dump.contains("NaN") && !dump.contains("inf"));
    }

    // 2) 2,000 flex items in one container (nowrap + wrap)
    for wrap in ["nowrap", "wrap"] {
        let mut html = format!(
            "<!DOCTYPE html><body style='margin:0'><div style='display:flex;flex-wrap:{wrap};gap:2px'>"
        );
        for i in 0..2_000 {
            let ord = (i % 7) - 3;
            html.push_str(&format!(
                "<div style='flex:1 1 20px;order:{ord};height:10px'></div>"
            ));
        }
        html.push_str("</div>");
        let started = Instant::now();
        let laid = common::document(&html);
        assert!(
            started.elapsed().as_secs() < 5,
            "2000 flex items ({wrap}) took {:?}",
            started.elapsed()
        );
        let (w, h) = laid.rendered.layout.size();
        assert!(w.is_finite() && h.is_finite());
    }

    // 3) Extreme / huge / zero / negative / NaN-like values
    let hostile = "<!DOCTYPE html><body>\
        <div style='display:flex;gap:1e30px 1e30px'>\
          <div style='flex-grow:1e38;flex-shrink:1e38;flex-basis:1e30px'>a</div>\
          <div style='flex-grow:1e38;flex-shrink:0;flex-basis:calc(1px / 0)'>b</div>\
          <div style='flex-grow:0;flex-shrink:1e38;flex-basis:calc(0px / 0)'>c</div>\
          <div style='flex-grow:-5;flex-shrink:-5;flex-basis:-100px;order:2147483647'>d</div>\
          <div style='flex:1 1 1000000%;order:-2147483648;margin:-1e20px'>e</div>\
        </div>\
        <div style='display:inline-flex;flex-direction:column;flex-wrap:wrap-reverse;height:calc(0px / 0)'>\
          <div style='flex:1e38 1e38 0'>x</div>\
          <div style='flex:1e38 1e38 1e30px'>y</div>\
        </div>";
    let laid = common::document(hostile);
    let (w, h) = laid.rendered.layout.size();
    assert!(w.is_finite() && h.is_finite());
    let dump = laid.dump();
    assert!(!dump.contains("NaN") && !dump.contains("inf"), "{dump}");
}

// ----- intrinsic sizes (§9.9), tables and aspect ratios as items -----

#[test]
fn sizing_keywords_and_column_wrap_intrinsic_width() {
    let p = page(
        ".item { min-height:0; flex:0 0 100px; width:50px }",
        "<div id=mc style='width:max-content'><div style='width:70px;height:10px'></div></div>\
         <div id=nc style='width:min-content'>xx xxx</div>\
         <div id=fc style='width:fit-content'>xx xxx</div>\
         <div id=cw style='display:flex;flex-flow:column wrap;height:100px;width:max-content;column-gap:10px'>\
           <div class=item></div><div class=item></div>\
         </div>\
         <div id=cwm style='display:flex;flex-flow:column wrap;max-height:100px;width:max-content'>\
           <div class=item></div><div class=item></div><div class=item></div>\
         </div>",
    );
    same(p.at("mc"), [0.0, 0.0, 70.0, 10.0]);
    same(p.at("nc"), [0.0, 10.0, 60.0, 40.0]);
    same(p.at("fc"), [0.0, 50.0, 120.0, 20.0]);
    // Two columns of one 50px item each, 10px apart.
    same(p.at("cw"), [0.0, 70.0, 110.0, 100.0]);
    // max-height breaks lines too: three columns.
    same(p.at("cwm"), [0.0, 170.0, 150.0, 100.0]);
}

#[test]
fn row_contributions_clamp_by_a_definite_flex_basis() {
    // §9.9.3: an item that cannot grow contributes at most its flex basis.
    let p = page(
        "",
        "<div style='width:0'>\
           <div id=f style='display:flex;float:left;height:20px'>\
             <div style='flex:0 1 100px;min-width:0'><div style='width:200px'></div></div>\
           </div>\
         </div>\
         <div style='clear:both;width:40px'>\
           <div id=n style='display:inline-flex;height:10px'>\
             <div style='width:40px'></div><div style='width:20px;margin-left:-40px'></div><div style='width:20px'></div>\
           </div>\
         </div>",
    );
    same(p.at("f"), [0.0, 0.0, 100.0, 20.0]);
    // A negative margin takes from the sum: 40 - 20 + 20 = 40.
    assert!((p.at("n")[2] - 40.0).abs() < 0.05, "{:?}", p.at("n"));
}

#[test]
fn tables_as_flex_items() {
    let p = page(
        "",
        "<div style='display:flex;width:100px'>\
           <div id=t1 style='display:table;width:10px;max-width:10px;height:30px'>\
             <div style='width:100px;height:10px'></div>\
           </div>\
         </div>\
         <div style='display:flex'>\
           <div id=t2 style='display:table;border:10px solid;height:50px;flex:0 0 80px'>\
             <div style='display:table-caption;height:10px;border:10px solid'></div>\
           </div>\
         </div>\
         <div style='display:flex;flex-direction:column;width:100px;height:100px'>\
           <div id=t3 style='display:table;flex-grow:1;border-spacing:0'>\
             <div style='display:table-caption;height:10px'></div>\
             <div style='display:table-cell'></div>\
           </div>\
         </div>",
    );
    // Never narrower than its contents, whatever max-width says.
    same(p.at("t1"), [0.0, 0.0, 100.0, 30.0]);
    // The basis is the table box's content box; the caption comes on top.
    same(p.at("t2"), [0.0, 30.0, 100.0, 100.0]);
    // Grown to fill the column, caption included.
    same(p.at("t3"), [0.0, 130.0, 100.0, 100.0]);
}

#[test]
fn aspect_ratio_items_and_containers() {
    let p = page(
        "",
        "<div id=c style='display:flex;width:400px;aspect-ratio:2/1'><div></div></div>\
         <div id=i style='display:inline-flex;height:100px;vertical-align:top'>\
           <div id=ii style='aspect-ratio:1/1;margin:10px;padding:3px;border:7px solid'></div>\
         </div>\
         <div style='display:flex;width:100px'>\
           <div id=r style='aspect-ratio:1/2;max-height:100px;flex:1'></div>\
         </div>",
    );
    same(p.at("c"), [0.0, 0.0, 400.0, 200.0]);
    // Stretched to 80px tall, so 80px wide by its ratio.
    same(p.at("i"), [0.0, 200.0, 100.0, 100.0]);
    same(p.at("ii"), [10.0, 210.0, 80.0, 80.0]);
    // Its height comes from its width and stops at max-height.
    same(p.at("r"), [0.0, 300.0, 100.0, 100.0]);
}

#[test]
fn table_items_with_percentages() {
    let p = page(
        "",
        "<div style='display:flex;width:300px'>\
           <div id=a><div style='display:table;table-layout:fixed;width:100%;height:30px'></div></div>\
           <div id=b><div style='display:table;table-layout:fixed;width:100%;height:30px'></div></div>\
         </div>\
         <div style='display:flex;width:100px;align-items:flex-start'>\
           <table id=t style='flex:1 0 auto;font-size:10px' cellpadding=0 cellspacing=0><tr>\
             <td style='width:100%'>X</td><td>X</td></tr></table>\
         </div>",
    );
    // A fixed-layout table with a percentage width wants all the room
    // there is: the items share the line as two `width: 100%` boxes would.
    same(p.at("a"), [0.0, 0.0, 150.0, 30.0]);
    same(p.at("b"), [150.0, 0.0, 150.0, 30.0]);
    // A 100% cell does not make the item's basis millions of pixels.
    same(p.at("t"), [0.0, 30.0, 100.0, 10.0]);
}

#[test]
fn aspect_ratio_width_from_a_definite_height() {
    let p = page(
        "",
        "<div id=i style='display:inline-block;vertical-align:top'><div id=b style='height:20px;aspect-ratio:1/1'></div></div>\
         <div style='display:block'>\
           <div id=f style='display:inline-flex;vertical-align:top'><div id=fi style='height:20px;aspect-ratio:1/1;font-size:10px'>XXX X</div></div>\
         </div>\
         <div id=w style='height:20px;aspect-ratio:2/1'></div>\
         <div id=k style='height:20px;aspect-ratio:1/1;width:max-content;font-size:10px'>XXX X</div>",
    );
    // An inline-block shrinks to the ratio's width, not the contents'.
    same(p.at("i"), [0.0, 0.0, 20.0, 20.0]);
    same(p.at("b"), [0.0, 0.0, 20.0, 20.0]);
    // Never below the min-content width (30px of "XXX").
    same(p.at("fi"), [0.0, 20.0, 30.0, 20.0]);
    // A block with a definite height takes its width from the ratio.
    same(p.at("w"), [0.0, 40.0, 40.0, 20.0]);
    same(p.at("k"), [0.0, 60.0, 30.0, 20.0]);
}

#[test]
fn baseline_of_a_clipping_block_inside_an_item() {
    // A block with `overflow: hidden` inside a flex item keeps its first
    // baseline for baseline alignment (only an inline-block's last
    // baseline is its bottom margin edge).
    let p = page(
        "",
        "<div style='display:flex;align-items:baseline'>\
           <span id=s>XX</span>\
           <div id=d><div style='overflow:hidden;height:40px'>YY</div></div>\
         </div>",
    );
    same(p.at("s"), [0.0, 0.0, 40.0, 20.0]);
    same(p.at("d"), [40.0, 0.0, 40.0, 40.0]);
}
