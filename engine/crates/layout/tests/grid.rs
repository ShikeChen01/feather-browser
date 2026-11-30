//! Exact geometry, painting-order, and robustness tests for CSS Grid Layout
//! Module Level 1.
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

// ----- Explicit tracks: px, %, fr, auto, minmax, fit-content, repeat -----

#[test]
fn explicit_px_percent_fr_and_gaps() {
    let p = page(
        ".g { display:grid; width:400px; grid-template-columns: 50px 25% 1fr 2fr; \
              grid-template-rows: 30px 40px; column-gap: 10px; row-gap: 20px; }",
        // 4 cols -> 3 gaps = 30px. Fixed: 50 + 25%*400(100) = 150. Remaining: 400 - 30 - 150 = 220?
        // Wait: 220 / 3 = 73.333... Let's pick width=430 for exact whole numbers!
        "<div id=g style='display:grid;width:430px;grid-template-columns:50px 20% 1fr 2fr;\
                          grid-template-rows:30px 40px;column-gap:10px;row-gap:20px'>\
           <div id=a></div><div id=b></div><div id=c></div><div id=d></div>\
           <div id=e></div><div id=f></div><div id=g2></div><div id=h></div>\
         </div>",
    );
    // width=430: 20% = 86, gaps = 30, fixed = 50+86=136, leftover = 430-30-136 = 264 -> 1fr=88, 2fr=176
    // col x: 0 (w=50), 60 (w=86), 156 (w=88), 254 (w=176)
    // row y: 0 (h=30), 50 (h=40), total h = 90
    same(p.at("g"), [0.0, 0.0, 430.0, 90.0]);
    same(p.at("a"), [0.0, 0.0, 50.0, 30.0]);
    same(p.at("b"), [60.0, 0.0, 86.0, 30.0]);
    same(p.at("c"), [156.0, 0.0, 88.0, 30.0]);
    same(p.at("d"), [254.0, 0.0, 176.0, 30.0]);
    same(p.at("e"), [0.0, 50.0, 50.0, 40.0]);
    same(p.at("h"), [254.0, 50.0, 176.0, 40.0]);
}

#[test]
fn minmax_fit_content_and_intrinsic_tracks() {
    let p = page(
        "",
        // 1) minmax(100px, 1fr) vs minmax(0, 1fr) on narrow container (150px)
        "<div style='display:grid;width:150px;grid-template-columns:minmax(100px,1fr) minmax(0,1fr);grid-template-rows:20px'>\
           <div id=m1></div><div id=m2></div>\
         </div>\
         <!-- 2) fit-content(100px): short text (40px), medium text (200px max, 60px min -> 100px), huge word (140px min -> 140px) -->\
         <div style='display:grid;width:500px;grid-template-columns:fit-content(100px) fit-content(100px) fit-content(100px);justify-content:start'>\
           <div id=fc1>XX</div>\
           <div id=fc2>XXX XXX XXX</div>\
           <div id=fc3>XXXXXXX</div>\
         </div>\
         <!-- 3) min-content, max-content, auto, and 1fr remaining -->\
         <div style='display:grid;width:400px;grid-template-columns:min-content max-content auto 1fr'>\
           <div id=k1>XX XXX</div>\
           <div id=k2>XX XX</div>\
           <div id=k3 style='width:50px;height:20px'></div>\
           <div id=k4></div>\
         </div>",
    );
    // 1) m1 gets min 100px, m2 gets remaining 50px
    same(p.at("m1"), [0.0, 0.0, 100.0, 20.0]);
    same(p.at("m2"), [100.0, 0.0, 50.0, 20.0]);

    // 2) fc1=40px, fc2=100px (capped from max-content 220px), fc3=140px (min-content > 100px)
    same(p.at("fc1"), [0.0, 20.0, 40.0, 60.0]);
    same(p.at("fc2"), [40.0, 20.0, 100.0, 60.0]);
    same(p.at("fc3"), [140.0, 20.0, 140.0, 60.0]);

    // 3) k1: min-content("XX XXX") = 60px; k2: max-content("XX XX") = 100px; k3: 50px; k4: 400-60-100-50 = 190px
    same(p.at("k1"), [0.0, 80.0, 60.0, 40.0]);
    same(p.at("k2"), [60.0, 80.0, 100.0, 40.0]);
    same(p.at("k3"), [160.0, 80.0, 50.0, 20.0]);
    same(p.at("k4"), [210.0, 80.0, 190.0, 40.0]);
}

#[test]
fn repeat_n_auto_fill_and_auto_fit() {
    let p = page(
        "",
        // 1) repeat(3, 40px 60px) -> 6 columns: 40,60,40,60,40,60
        "<div style='display:grid;width:300px;grid-template-columns:repeat(3,40px 60px);grid-template-rows:20px'>\
           <div id=r1></div><div id=r2></div><div id=r3></div><div id=r4></div><div id=r5></div><div id=r6></div>\
         </div>\
         <!-- 2) auto-fill: 350px width, gap 10px, minmax(100px, 1fr) -> fits 3 tracks (3*100+20=320<=350), only 2 items -> each 110px -->\
         <div style='display:grid;width:350px;column-gap:10px;grid-template-columns:repeat(auto-fill,minmax(100px,1fr));grid-template-rows:20px'>\
           <div id=af1></div><div id=af2></div>\
         </div>\
         <!-- 3) auto-fit: same container & 2 items -> 3rd empty track collapses -> 2 active tracks split 350-10=340 -> 170px each! -->\
         <div style='display:grid;width:350px;column-gap:10px;grid-template-columns:repeat(auto-fit,minmax(100px,1fr));grid-template-rows:20px'>\
           <div id=ft1></div><div id=ft2></div>\
         </div>",
    );
    same(p.at("r1"), [0.0, 0.0, 40.0, 20.0]);
    same(p.at("r2"), [40.0, 0.0, 60.0, 20.0]);
    same(p.at("r5"), [200.0, 0.0, 40.0, 20.0]);
    same(p.at("r6"), [240.0, 0.0, 60.0, 20.0]);

    // auto-fill: 3 tracks -> (350 - 20) / 3 = 110px each
    same(p.at("af1"), [0.0, 20.0, 110.0, 20.0]);
    same(p.at("af2"), [120.0, 20.0, 110.0, 20.0]);

    // auto-fit: 3rd track collapses -> 2 active tracks, 1 gap (10px) -> (350 - 10) / 2 = 170px each
    same(p.at("ft1"), [0.0, 40.0, 170.0, 20.0]);
    same(p.at("ft2"), [180.0, 40.0, 170.0, 20.0]);
}

// ----- Named areas, named lines, negative indices, spans, implicit tracks -----

#[test]
fn template_areas_named_lines_negative_indices_and_spans() {
    let p = page(
        "#layout {\
           display: grid; width: 320px; gap: 10px;\
           grid-template-areas: 'head head' 'nav main' 'foot foot';\
           grid-template-columns: 100px 1fr;\
           grid-template-rows: 40px 80px 30px;\
         }\
         #head { grid-area: head }\
         #nav  { grid-area: nav }\
         #main { grid-area: main }\
         #foot { grid-area: foot }",
        "<div id=layout>\
           <div id=foot></div><div id=main></div><div id=nav></div><div id=head></div>\
         </div>\
         <!-- Named lines + negative index + span + implicit rows/cols -->\
         <div id=lines style='display:grid;width:300px;\
                             grid-template-columns:[start] 100px [mid] 100px [end];\
                             grid-template-rows:20px;\
                             grid-auto-rows:30px 50px;\
                             grid-auto-columns:40px'>\
           <div id=l1 style='grid-column: start / -1; grid-row: 1'></div>\
           <div id=l2 style='grid-column: mid / span 2; grid-row: 2'></div>\
           <div id=l3 style='grid-column: 1 / span 2; grid-row: 3'></div>\
         </div>",
    );
    // #layout: cols 100, 210 (gap 10); rows 40, 80, 30 (gaps 10, 10) -> total h = 170
    same(p.at("layout"), [0.0, 0.0, 320.0, 170.0]);
    same(p.at("head"), [0.0, 0.0, 320.0, 40.0]);
    same(p.at("nav"), [0.0, 50.0, 100.0, 80.0]);
    same(p.at("main"), [110.0, 50.0, 210.0, 80.0]);
    same(p.at("foot"), [0.0, 140.0, 320.0, 30.0]);

    // #lines starts at y=170:
    // cols: explicit [0]=100, [1]=100, implicit [2]=40 (from l2 `mid / span 2` -> col 1..3)
    // rows: explicit [0]=20, implicit [1]=30, implicit [2]=50
    same(p.at("l1"), [0.0, 170.0, 200.0, 20.0]);
    same(p.at("l2"), [100.0, 190.0, 140.0, 30.0]);
    same(p.at("l3"), [0.0, 220.0, 200.0, 50.0]);
}

#[test]
fn auto_flow_row_column_dense_and_order() {
    let p = page(
        ".g { display:grid; width:150px; grid-template-columns:repeat(3,50px); grid-auto-rows:20px; }",
        // 1) Row sparse: item 1 spans 2 cols in row 1 (cols 1-2), item 2 spans 2 cols -> wraps to row 2 (cols 1-2),
        //    item 3 (span 1) stays after cursor in row 2 col 3 (leaving row 1 col 3 empty!)
        "<div class=g>\
           <div id=s1 style='grid-column:span 2'></div>\
           <div id=s2 style='grid-column:span 2'></div>\
           <div id=s3></div>\
         </div>\
         <!-- 2) Row dense: item 3 backfills row 1 col 3! -->\
         <div class=g style='grid-auto-flow:row dense'>\
           <div id=d1 style='grid-column:span 2'></div>\
           <div id=d2 style='grid-column:span 2'></div>\
           <div id=d3></div>\
         </div>\
         <!-- 3) Column flow: 2 explicit rows (20px each), 4 items flow col-by-col -->\
         <div style='display:grid;width:200px;grid-template-rows:20px 20px;grid-auto-columns:40px;grid-auto-flow:column'>\
           <div id=c1></div><div id=c2></div><div id=c3></div><div id=c4></div>\
         </div>\
         <!-- 4) Column dense + order -->\
         <div style='display:grid;width:200px;grid-template-rows:repeat(3,20px);grid-auto-columns:40px;grid-auto-flow:column dense'>\
           <div id=cd1 style='grid-row:span 2;order:1'></div>\
           <div id=cd2 style='grid-row:span 2;order:2'></div>\
           <div id=cd3 style='order:3'></div>\
           <div id=cd0 style='order:-1'></div>\
         </div>",
    );
    // 1) Sparse row (y=0..40)
    same(p.at("s1"), [0.0, 0.0, 100.0, 20.0]);
    same(p.at("s2"), [0.0, 20.0, 100.0, 20.0]);
    same(p.at("s3"), [100.0, 20.0, 50.0, 20.0]);

    // 2) Dense row (y=40..80): d3 backfills (100, 40)
    same(p.at("d1"), [0.0, 40.0, 100.0, 20.0]);
    same(p.at("d2"), [0.0, 60.0, 100.0, 20.0]);
    same(p.at("d3"), [100.0, 40.0, 50.0, 20.0]);

    // 3) Column flow (y=80..120): c1=(0,80), c2=(0,100), c3=(40,80), c4=(40,100)
    same(p.at("c1"), [0.0, 80.0, 40.0, 20.0]);
    same(p.at("c2"), [0.0, 100.0, 40.0, 20.0]);
    same(p.at("c3"), [40.0, 80.0, 40.0, 20.0]);
    same(p.at("c4"), [40.0, 100.0, 40.0, 20.0]);

    // 4) Column dense + order (y=120..180):
    //    order -1 -> cd0 at col 0 row 0 (0, 120)
    //    order  1 -> cd1 (span 2) at col 0 rows 1-2 (0, 140, h=40)
    //    order  2 -> cd2 (span 2) at col 1 rows 0-1 (40, 120, h=40)
    //    order  3 -> cd3 (span 1) at col 1 row 2 (40, 160, h=20)
    same(p.at("cd0"), [0.0, 120.0, 40.0, 20.0]);
    same(p.at("cd1"), [0.0, 140.0, 40.0, 40.0]);
    same(p.at("cd2"), [40.0, 120.0, 40.0, 40.0]);
    same(p.at("cd3"), [40.0, 160.0, 40.0, 20.0]);
}

// ----- Spanning item track sizing distribution (§11.5) -----

#[test]
fn spanning_item_distributes_space_across_auto_tracks() {
    let p = page(
        "",
        "<div style='display:grid;width:400px;grid-template-columns:auto auto;justify-content:start;column-gap:20px'>\
           <div id=sp style='grid-column:1 / 3;width:220px;height:20px'></div>\
           <div id=c1 style='height:20px'></div>\
           <div id=c2 style='height:20px'></div>\
         </div>",
    );
    // 220px spanning 2 auto cols with 20px gap -> 200px distributed equally -> 100px each
    same(p.at("sp"), [0.0, 0.0, 220.0, 20.0]);
    same(p.at("c1"), [0.0, 20.0, 100.0, 20.0]);
    same(p.at("c2"), [120.0, 20.0, 100.0, 20.0]);
}

// ----- Alignment: justify/align-items/self, justify/align-content, margin: auto -----

#[test]
fn alignment_items_self_content_and_auto_margins() {
    let p = page(
        "",
        // 1) justify-items / justify-self / align-items / align-self / margin: auto
        "<div style='display:grid;width:300px;height:100px;\
                     grid-template-columns:100px 100px 100px;grid-template-rows:100px;\
                     justify-items:center;align-items:end'>\
           <div id=i1 style='width:40px;height:20px'></div>\
           <div id=i2 style='width:40px;height:20px;justify-self:start;align-self:center'></div>\
           <div id=i3 style='width:40px;height:20px;margin:auto'></div>\
         </div>\
         <!-- 2) justify-content: space-between, align-content: space-evenly -->\
         <div style='display:grid;width:300px;height:140px;\
                     grid-template-columns:50px 50px 50px;grid-template-rows:20px 20px;\
                     justify-content:space-between;align-content:space-evenly'>\
           <div id=p1></div><div id=p2></div><div id=p3></div>\
           <div id=p4></div><div id=p5></div><div id=p6></div>\
         </div>\
         <!-- 3) align-content: stretch stretches auto rows to fill definite height -->\
         <div style='display:grid;width:100px;height:100px;grid-template-columns:100px;grid-template-rows:auto auto;align-content:stretch'>\
           <div id=st1></div><div id=st2></div>\
         </div>",
    );
    // 1) cell widths 100, height 100:
    //    i1: center x (30), end y (80)
    //    i2: start x (100), center y (40)
    //    i3: margin:auto -> center x (230), center y (40)
    same(p.at("i1"), [30.0, 80.0, 40.0, 20.0]);
    same(p.at("i2"), [100.0, 40.0, 40.0, 20.0]);
    same(p.at("i3"), [230.0, 40.0, 40.0, 20.0]);

    // 2) y=100..240 (h=140): space-between on 3x50px in 300px -> free=150 -> step=75 -> x=0, 125, 250
    //    space-evenly on 2x20px in 140px -> free=100 -> 3 gaps of 33.333 -> y = 133.333, 186.667
    same(p.at("p1"), [0.0, 100.0 + 100.0 / 3.0, 50.0, 20.0]);
    same(p.at("p2"), [125.0, 100.0 + 100.0 / 3.0, 50.0, 20.0]);
    same(p.at("p3"), [250.0, 100.0 + 100.0 / 3.0, 50.0, 20.0]);
    same(p.at("p4"), [0.0, 100.0 + 20.0 + 200.0 / 3.0, 50.0, 20.0]);

    // 3) y=240..340: two auto rows stretch to 50px each
    same(p.at("st1"), [0.0, 240.0, 100.0, 50.0]);
    same(p.at("st2"), [0.0, 290.0, 100.0, 50.0]);
}

#[test]
fn baseline_alignment_and_container_baseline() {
    let p = page(
        "",
        "<div style='display:grid;width:200px;grid-template-columns:100px 100px;align-items:baseline'>\
           <div id=b1 style='padding-top:20px'>X</div>\
           <div id=b2>X</div>\
         </div>",
    );
    // b1: padding-top 20 + ascent 16 = baseline at 36. b2: ascent 16 -> shifted down by 20px!
    same(p.at("b1"), [0.0, 0.0, 100.0, 40.0]);
    same(p.at("b2"), [100.0, 20.0, 100.0, 20.0]);
}

// ----- inline-grid, nested grid/flex, replaced <img>, anonymous items -----

#[test]
fn inline_grid_intrinsic_sizing_and_nested_grid_flex() {
    let p = page(
        "",
        // 1) inline-grid with 1fr 2fr: col 1 has 50px, col 2 has 60px -> fr = max(50/1, 60/2) = 50 -> cols 50 + 100 + gap 10 = 160px!
        "<div style='font-size:0'>\
           <div id=ig style='display:inline-grid;grid-template-columns:1fr 2fr;column-gap:10px;font-size:20px'>\
             <div id=ig1 style='width:50px;height:20px'></div>\
             <div id=ig2 style='width:60px;height:20px'></div>\
           </div>\
           <div id=after style='display:inline-block;width:20px;height:20px'></div>\
         </div>\
         <!-- 2) Grid inside Flex, and Flex inside Grid -->\
         <div style='display:flex;width:300px'>\
           <div id=ginf style='display:grid;flex:1;grid-template-columns:1fr 1fr;gap:10px'>\
             <div id=gf1 style='height:30px'></div>\
             <div id=gf2 style='display:flex;justify-content:center;align-items:center'>\
               <div id=fing style='width:20px;height:10px'></div>\
             </div>\
           </div>\
         </div>",
    );
    same(p.at("ig"), [0.0, 0.0, 160.0, 20.0]);
    same(p.at("ig1"), [0.0, 0.0, 50.0, 20.0]);
    same(p.at("ig2"), [60.0, 0.0, 60.0, 20.0]);
    same(p.at("after"), [160.0, 0.0, 20.0, 20.0]);

    // Grid inside 300px flex -> cols (300 - 10) / 2 = 145px each; gf2 is flex at x=155, w=145, h=30;
    // fing (20x10) centered inside gf2 -> x = 155 + 62.5 = 217.5, y = 20 + 10 = 30
    same(p.at("ginf"), [0.0, 20.0, 300.0, 30.0]);
    same(p.at("gf1"), [0.0, 20.0, 145.0, 30.0]);
    same(p.at("gf2"), [155.0, 20.0, 145.0, 30.0]);
    same(p.at("fing"), [217.5, 30.0, 20.0, 10.0]);
}

#[test]
fn replaced_img_and_anonymous_items_ignore_whitespace() {
    let img = support_img("swatch-green.png"); // 15x15
    let p = page(
        "",
        &format!(
            "<!-- 1) img with normal alignment keeps natural 15x15; explicit stretch stretches; width:100% keeps aspect ratio -->\
             <div style='display:grid;width:300px;grid-template-columns:100px 100px 100px;grid-template-rows:60px'>\
               <img id=img1 src='{img}'>\
               <img id=img2 src='{img}' style='justify-self:stretch;align-self:stretch'>\
               <img id=img3 src='{img}' style='width:40px'>\
             </div>\
             <!-- 2) Anonymous text items (whitespace-only text between items is ignored!) -->\
             <div id=anon style='display:grid;width:200px;grid-template-columns:100px 100px'>\
               \n   <div id=a1 style='height:20px'></div>   \n   XX   \n   <div id=a2 style='height:20px'></div>   \n\
             </div>"
        ),
    );
    same(p.at("img1"), [0.0, 0.0, 15.0, 15.0]);
    same(p.at("img2"), [100.0, 0.0, 100.0, 60.0]);
    same(p.at("img3"), [200.0, 0.0, 40.0, 40.0]);

    // a1 is col 1 row 1, anonymous "XX" is col 2 row 1, a2 is col 1 row 2 (whitespace ignored!)
    same(p.at("a1"), [0.0, 60.0, 100.0, 20.0]);
    same(p.at("a2"), [0.0, 80.0, 100.0, 20.0]);
    same(p.at("anon"), [0.0, 60.0, 200.0, 40.0]);
}

// ----- Out-of-flow abspos children & paint order / z-index stacking contexts -----

#[test]
fn abspos_grid_area_containing_block_and_paint_order() {
    let p = page(
        "",
        // 1) Positioned grid container: abspos child placed into col 2 / row 2 with inset: 5px
        "<div style='position:relative;display:grid;width:200px;grid-template-columns:80px 120px;grid-template-rows:40px 60px'>\
           <div id=abs1 style='position:absolute;grid-column:2/3;grid-row:2/3;top:5px;right:5px;bottom:5px;left:5px'></div>\
           <div id=abs2 style='position:absolute;width:20px;height:20px;justify-self:center;align-self:center'></div>\
         </div>\
         <!-- 2) Order-modified paint order + static z-index stacking context on grid items -->\
         <div style='display:grid;width:100px;grid-template-columns:100px;grid-template-rows:40px'>\
           <div style='grid-area:1/1;order:2;background:#ff0000'></div>\
           <div style='grid-area:1/1;order:1;background:#00ff00'></div>\
         </div>\
         <div style='display:grid;width:100px;grid-template-columns:100px;grid-template-rows:40px'>\
           <div style='grid-area:1/1;z-index:2;background:#0000ff'></div>\
           <div style='grid-area:1/1;z-index:1;background:#ff0000'></div>\
         </div>",
    );
    // abs1 CB is col 2 (x=80..200) x row 2 (y=40..100) -> inset 5px => (85, 45, 110, 50)
    same(p.at("abs1"), [85.0, 45.0, 110.0, 50.0]);
    // abs2 static center in 200x100 => (90, 40, 20, 20)
    same(p.at("abs2"), [90.0, 40.0, 20.0, 20.0]);

    // First overlap (y=100..140): order:2 (red) paints AFTER order:1 (green) -> pixel is red!
    assert_eq!(p.pixel(50, 120), [255, 0, 0]);
    // Second overlap (y=140..180): z-index:2 (blue) paints AFTER z-index:1 (red) -> pixel is blue!
    assert_eq!(p.pixel(50, 160), [0, 0, 255]);
}

#[test]
fn baseline_shim_expands_auto_row_height() {
    let p = page(
        "",
        "<div id=g style='display:grid;width:200px;grid-template-columns:100px 100px;align-items:baseline'>\
           <div id=a style='padding-top:20px'>X</div>\
           <div id=b style='padding-bottom:30px'>X</div>\
         </div>",
    );
    // a: padding-top 20 + Ahem 20 (baseline at 36, descent 4) -> height 40
    // b: Ahem 20 + padding-bottom 30 (baseline at 16, descent 34) -> shifted down by 20 -> bottom at 70!
    // Row height must expand to max_ascent (36) + max_descent (34) = 70!
    same(p.at("g"), [0.0, 0.0, 200.0, 70.0]);
    same(p.at("a"), [0.0, 0.0, 100.0, 40.0]);
    same(p.at("b"), [100.0, 20.0, 100.0, 50.0]);
}

#[test]
fn rtl_grid_columns_spanning_and_alignment() {
    let p = page(
        "",
        "<div style='display:grid;direction:rtl;width:300px;grid-template-columns:60px 80px 160px;grid-template-rows:20px 20px'>\
           <div id=c1 style='width:20px;justify-self:start'></div>\
           <div id=c2 style='width:20px;justify-self:end'></div>\
           <div id=c3 style='width:20px;justify-self:left'></div>\
           <div id=sp style='grid-column:1 / 3;grid-row:2'></div>\
         </div>",
    );
    // RTL: col 0 is x=240..300 (w=60), col 1 is x=160..240 (w=80), col 2 is x=0..160 (w=160)
    // c1: start in RTL = right edge of col 0 -> x=280
    // c2: end in RTL = left edge of col 1 -> x=160
    // c3: physical left of col 2 -> x=0
    // sp: spans col 0 and col 1 -> x=160..300 (w=140)
    same(p.at("c1"), [280.0, 0.0, 20.0, 20.0]);
    same(p.at("c2"), [160.0, 0.0, 20.0, 20.0]);
    same(p.at("c3"), [0.0, 0.0, 20.0, 20.0]);
    same(p.at("sp"), [160.0, 20.0, 140.0, 20.0]);
}

#[test]
fn negative_implicit_tracks_and_reversed_or_equal_lines() {
    let p = page(
        "",
        "<div style='display:grid;width:300px;grid-template-columns:100px 100px;grid-auto-columns:50px 70px;grid-auto-rows:20px'>\
           <!-- Explicit lines: 1, 2, 3 (-3, -2, -1). Line -4 is signed track -1 -> last auto-col = 70px! -->\
           <div id=neg style='grid-column:-4 / -3;grid-row:1'></div>\
           <!-- Reversed 3 / 2 swaps to 2 / 3 (explicit col 2 -> shifted col index 2, x=70+100=170, w=100) -->\
           <div id=rev style='grid-column:3 / 2;grid-row:1'></div>\
           <!-- Equal 1 / 1 drops end -> span 1 starting at explicit col 1 (shifted index 1, x=70, w=100) -->\
           <div id=eq style='grid-column:1 / 1;grid-row:2'></div>\
         </div>",
    );
    same(p.at("neg"), [0.0, 0.0, 70.0, 20.0]);
    same(p.at("rev"), [170.0, 0.0, 100.0, 20.0]);
    same(p.at("eq"), [70.0, 20.0, 100.0, 20.0]);
}

#[test]
fn fractional_fr_below_one_and_auto_min_in_fr() {
    let p = page(
        "",
        // 1) 0.25fr 0.25fr in 400px -> sum < 1 so 1fr = 400 -> 100px each
        "<div style='display:grid;width:400px;grid-template-columns:0.25fr 0.25fr;grid-template-rows:20px'>\
           <div id=f1></div><div id=f2></div>\
         </div>\
         <!-- 2) 1fr 1fr in 100px: default min-width:auto keeps 80px unbreakable word in col 1; min-width:0 lets col 1 shrink to 50px -->\
         <div style='display:grid;width:100px;grid-template-columns:1fr 1fr'>\
           <div id=am1>XXXX</div><div id=am2></div>\
         </div>\
         <div style='display:grid;width:100px;grid-template-columns:1fr 1fr'>\
           <div id=z1 style='min-width:0'>XXXX</div><div id=z2></div>\
         </div>",
    );
    same(p.at("f1"), [0.0, 0.0, 100.0, 20.0]);
    same(p.at("f2"), [100.0, 0.0, 100.0, 20.0]);

    same(p.at("am1"), [0.0, 20.0, 80.0, 20.0]);
    same(p.at("am2"), [80.0, 20.0, 20.0, 20.0]);

    same(p.at("z1"), [0.0, 40.0, 50.0, 20.0]);
    same(p.at("z2"), [50.0, 40.0, 50.0, 20.0]);
}

#[test]
fn empty_explicit_grid_margins_float_ignored_and_percent_rows() {
    let p = page(
        "",
        // 1) Empty grid with explicit fixed rows + row-gap still has height 40 + 10 + 60 = 110
        "<div id=empty style='display:grid;width:200px;grid-template-rows:40px 60px;row-gap:10px'></div>\
         <!-- 2) Margins never collapse between grid container & items, or between items; float is ignored -->\
         <div id=mc style='display:grid;width:200px;margin-top:10px;grid-template-columns:200px'>\
           <div id=m1 style='float:right;margin-top:20px;margin-bottom:15px;height:20px'></div>\
           <div id=m2 style='margin-top:25px;height:20px'></div>\
         </div>\
         <!-- 3) Percentage row tracks: definite height resolves %, auto height treats % as auto -->\
         <div style='display:grid;width:100px;height:200px;grid-template-columns:100px;grid-template-rows:25% 50%'>\
           <div id=pr1></div><div id=pr2></div>\
         </div>\
         <div id=prauto style='display:grid;width:100px;grid-template-columns:100px;grid-template-rows:50% 50%'>\
           <div id=pa1 style='height:30px'></div><div id=pa2 style='height:40px'></div>\
         </div>",
    );
    same(p.at("empty"), [0.0, 0.0, 200.0, 110.0]);

    // mc at y=120 (110 + margin-top 10): m1 at y=140 (120+20, float ignored -> x=0, w=200),
    // m2 row starts at 120+20+20+15 = 175 -> m2 at y=200 (175+25), total mc h = 55 + 45 = 100
    same(p.at("mc"), [0.0, 120.0, 200.0, 100.0]);
    same(p.at("m1"), [0.0, 140.0, 200.0, 20.0]);
    same(p.at("m2"), [0.0, 200.0, 200.0, 20.0]);

    // pr1: y=220, h=50; pr2: y=270, h=100
    same(p.at("pr1"), [0.0, 220.0, 100.0, 50.0]);
    same(p.at("pr2"), [0.0, 270.0, 100.0, 100.0]);

    // prauto: y=420, h=70
    same(p.at("prauto"), [0.0, 420.0, 100.0, 70.0]);
    same(p.at("pa1"), [0.0, 420.0, 100.0, 30.0]);
    same(p.at("pa2"), [0.0, 450.0, 100.0, 40.0]);
}

#[test]
fn shorthands_border_box_percent_padding_pseudos_and_overflow_clip() {
    let p = page(
        "#ps::before { content: ''; display: block; height: 20px; }\
         #ps::after  { content: ''; display: block; height: 20px; }",
        // 1) grid-template areas shorthand + border-box + % padding against grid area width (100px -> 10px pad)
        "<div style='display:grid;width:300px;grid-template:\"a b\" 40px / 100px 200px'>\
           <div id=bb style='grid-area:a;padding:10%;box-sizing:border-box'></div>\
           <div id=rel style='grid-area:b;position:relative;left:15px;top:5px'></div>\
         </div>\
         <!-- 2) ::before and ::after become grid items -->\
         <div id=ps style='display:grid;width:300px;grid-template-columns:100px 100px 100px'>\
           <div id=mid style='height:20px'></div>\
         </div>\
         <!-- 3) overflow:hidden clips overflowing grid item -->\
         <div style='display:grid;width:40px;height:20px;overflow:hidden;grid-template-columns:80px;grid-template-rows:20px'>\
           <div style='background:#ff0000'></div>\
         </div>",
    );
    same(p.at("bb"), [0.0, 0.0, 100.0, 40.0]);
    same(p.at("rel"), [115.0, 5.0, 200.0, 40.0]);
    // ::before is col 1 (0..100), #mid is col 2 (100..200), ::after is col 3 (200..300)
    same(p.at("mid"), [100.0, 40.0, 100.0, 20.0]);
    // overflow:hidden at y=60..80 clips red past x=40
    assert_eq!(p.pixel(20, 70), [255, 0, 0]);
    assert_eq!(p.pixel(60, 70), [255, 255, 255]);
}

// ----- Hostile / Robustness tests -----

#[test]
fn hostile_grid_inputs_do_not_panic_hang_or_oom() {
    // 1) Huge grid-column, huge repeat(), extreme/NaN lengths
    let hostile = "<!DOCTYPE html><body style='margin:0'>\
        <div style='display:grid;grid-template-columns:repeat(100000,1fr);gap:1e30px 1e30px'>\
          <div style='grid-column:999999999;grid-row:999999999'>a</div>\
          <div style='grid-column:-999999999 / 999999999;grid-row:span 999999'>b</div>\
          <div style='grid-column:1 / span 50000;width:calc(1px / 0);height:calc(0px / 0)'>c</div>\
        </div>\
        <div style='display:grid;width:500px;grid-template-columns:repeat(auto-fill,0px);grid-auto-rows:calc(1px / 0)'>\
          <div>x</div><div>y</div>\
        </div>\
        <div style='display:inline-grid;grid-template-columns:0fr 1e38fr minmax(0,1e38fr)'>\
          <div>1</div><div>2</div><div>3</div>\
        </div>";
    let started = Instant::now();
    let laid = common::document(hostile);
    assert!(
        started.elapsed().as_secs() < 5,
        "hostile grid took {:?}",
        started.elapsed()
    );
    let (w, h) = laid.rendered.layout.size();
    assert!(w.is_finite() && h.is_finite());
    let dump = laid.dump();
    assert!(!dump.contains("NaN") && !dump.contains("inf"), "{dump}");

    // 2) 2,000 items in a dense auto-placed grid
    let mut many = String::from(
        "<!DOCTYPE html><body style='margin:0'>\
         <div style='display:grid;grid-template-columns:repeat(10,1fr);grid-auto-flow:row dense;gap:2px'>",
    );
    for i in 0..2_000 {
        let span = if i % 5 == 0 { "grid-column:span 2;" } else { "" };
        let ord = (i % 7) - 3;
        many.push_str(&format!("<div style='{span}order:{ord};height:10px'></div>"));
    }
    many.push_str("</div>");
    let started = Instant::now();
    let laid = common::document(&many);
    assert!(
        started.elapsed().as_secs() < 5,
        "2000-item dense grid took {:?}",
        started.elapsed()
    );
    let (w, h) = laid.rendered.layout.size();
    assert!(w.is_finite() && h.is_finite() && h >= 2000.0);

    // 3) 60 nested grids (with 1fr + auto rows)
    let mut nested = String::from("<!DOCTYPE html><body style='margin:0'>");
    for _ in 0..60 {
        nested.push_str("<div style='display:grid;grid-template-columns:1fr;grid-template-rows:auto'>");
    }
    nested.push_str("ok");
    for _ in 0..60 {
        nested.push_str("</div>");
    }
    let started = Instant::now();
    let laid = common::document(&nested);
    assert!(
        started.elapsed().as_secs() < 5,
        "60 nested grids took {:?}",
        started.elapsed()
    );
    let (w, h) = laid.rendered.layout.size();
    assert!(w.is_finite() && h.is_finite());
}

// ----- absolutely positioned boxes and fixed-size grid areas -----

#[test]
fn abspos_static_position_and_descendant_grid_areas() {
    let p = page(
        ".g { display:grid; grid:40px / 20px 40px; border:2px solid; padding:3px; width:60px }",
        "<div class=g style='position:relative'>\
           <div id=a style='position:absolute;width:10px;height:10px;justify-self:normal'></div>\
         </div>\
         <div class=g>\
           <div id=b style='position:absolute;width:10px;height:10px;align-self:end'></div>\
         </div>\
         <div class=g style='position:relative'>\
           <div><div id=d style='position:absolute;grid-column:2;left:0;right:0;height:5px'></div></div>\
         </div>",
    );
    // Its static position is the padding box when the grid holds it...
    same(p.at("a"), [2.0, 2.0, 10.0, 10.0]);
    // ...and the content box otherwise (end of the 40px content height).
    same(p.at("b"), [5.0, 85.0, 10.0, 10.0]);
    // A descendant's containing block is its grid area (§9.1): column line
    // 2 to the `auto` end line, which is the padding edge; `top: auto` keeps
    // its static position, inside the padding of the third grid.
    same(p.at("d"), [25.0, 105.0, 43.0, 5.0]);
}

#[test]
fn fixed_rows_make_item_heights_definite_for_column_sizing() {
    let p = page(
        "",
        "<div id=g style='display:inline-grid;grid-template-rows:100px;vertical-align:top'>\
           <div id=r style='aspect-ratio:1/1;height:100%'></div>\
         </div><br>\
         <div id=h style='display:inline-grid;grid-template-rows:50px;height:100px;vertical-align:top'>\
           <div style='height:100%'><canvas width=20 height=10 style='height:100%;display:block'></canvas></div>\
         </div>",
    );
    same(p.at("g"), [0.0, 0.0, 100.0, 100.0]);
    same(p.at("r"), [0.0, 0.0, 100.0, 100.0]);
    assert!((p.at("h")[2] - 100.0).abs() < 0.05, "{:?}", p.at("h"));
    // Stretched to a fixed row, the height gives the width through the ratio.
    let p = page(
        "",
        "<div style='display:grid;grid:50px / 200px'>           <div id=s style='aspect-ratio:2/1;align-self:stretch'></div>         </div>",
    );
    same(p.at("s"), [0.0, 0.0, 100.0, 50.0]);
}

// ----- CSS Grid Level 2: subgrid -----

#[test]
fn subgrid_takes_its_parent_tracks_and_gaps() {
    let p = page(
        "",
        "<div style='display:grid;width:200px;grid-template-columns:50px 100px 30px;column-gap:10px'>\
           <div id=s style='display:grid;grid-column:1/4;grid-template-columns:subgrid'>\
             <div id=a>X</div><div id=b>X</div><div id=c>X</div><div id=d>X</div>\
           </div>\
         </div>",
    );
    same(p.at("s"), [0.0, 0.0, 200.0, 40.0]);
    same(p.at("a"), [0.0, 0.0, 50.0, 20.0]);
    same(p.at("b"), [60.0, 0.0, 100.0, 20.0]);
    same(p.at("c"), [170.0, 0.0, 30.0, 20.0]);
    // No implicit columns in a subgridded axis: the fourth item wraps.
    same(p.at("d"), [0.0, 20.0, 50.0, 20.0]);
}

#[test]
fn subgrid_items_size_the_parent_tracks() {
    let p = page(
        "",
        "<div id=g style='display:inline-grid;grid-template-columns:auto auto'>\
           <div style='display:grid;grid-column:span 2;grid-template-columns:subgrid;padding-left:10px'>\
             <div id=a>XX</div><div id=b>XXX</div>\
           </div>\
         </div>",
    );
    // The first column holds the subgrid's padding and its first item.
    same(p.at("g"), [0.0, 0.0, 110.0, 20.0]);
    same(p.at("a"), [10.0, 0.0, 40.0, 20.0]);
    same(p.at("b"), [50.0, 0.0, 60.0, 20.0]);
}

#[test]
fn subgrid_line_names_and_nested_subgrids() {
    let p = page(
        "",
        "<div style='display:grid;width:200px;grid-template-columns:30px 40px 50px'>\
           <div style='display:grid;grid-column:1/4;grid-template-columns:subgrid [x] [y] [z]'>\
             <div id=named style='grid-column:y/z'>X</div>\
             <div style='display:grid;grid-row:2;grid-column:2/4;grid-template-columns:subgrid'>\
               <div id=inner style='grid-column:2'>X</div>\
             </div>\
           </div>\
         </div>",
    );
    same(p.at("named"), [30.0, 0.0, 40.0, 20.0]);
    same(p.at("inner"), [70.0, 20.0, 50.0, 20.0]);
}

#[test]
fn orthogonal_subgrid_takes_parent_columns_as_its_rows() {
    // A vertical-lr subgrid's rows run along its parent's columns; its
    // own columns (down the page) are its own 8px tracks.
    let p = page(
        "",
        "<div style='display:inline-grid;vertical-align:top;grid-template-columns:[a] 15px [b] 20px [c] 25px'>\
           <div style='display:grid;grid-column:1/4;writing-mode:vertical-lr;\
                       grid-template-rows:subgrid;grid-auto-columns:8px;grid-auto-flow:column'>\
             <div id=x style='grid-row:c;writing-mode:horizontal-tb'></div>\
             <div id=y style='grid-row:b;writing-mode:horizontal-tb'></div>\
             <div id=z style='grid-row:a / span 9;writing-mode:horizontal-tb'></div>\
           </div>\
         </div>",
    );
    same(p.at("x"), [35.0, 0.0, 25.0, 8.0]);
    same(p.at("y"), [15.0, 8.0, 20.0, 8.0]);
    // No implicit tracks: the span is clamped to the three it has.
    same(p.at("z"), [0.0, 16.0, 60.0, 8.0]);

    // vertical-rl: its first row is the parent's last column.
    let p = page(
        "",
        "<div style='display:inline-grid;vertical-align:top;grid-template-columns:15px 20px 25px'>\
           <div style='display:grid;grid-column:1/4;writing-mode:vertical-rl;\
                       grid-template-rows:subgrid;grid-auto-columns:8px'>\
             <div id=x style='grid-row:1;writing-mode:horizontal-tb'></div>\
             <div id=y style='grid-row:3;writing-mode:horizontal-tb'></div>\
           </div>\
         </div>",
    );
    same(p.at("x"), [35.0, 0.0, 25.0, 8.0]);
    same(p.at("y"), [0.0, 0.0, 15.0, 8.0]);
}

#[test]
fn clamped_subgrid_items_do_not_share_a_cell() {
    // Lines past the subgrid's span are clamped before auto-placement,
    // so the second item, clamped onto the first's track, moves on.
    let p = page(
        "",
        "<div style='display:grid;grid-template-columns:20px 20px;grid-auto-rows:10px'>\
           <div style='display:grid;grid-column:1/3;grid-row:1/4;grid-template-columns:subgrid;\
                       grid-template-rows:subgrid'>\
             <div id=a style='grid-column:2'></div>\
             <div id=b style='grid-column:5'></div>\
           </div>\
         </div>",
    );
    same(p.at("a"), [20.0, 0.0, 20.0, 10.0]);
    same(p.at("b"), [20.0, 10.0, 20.0, 10.0]);
}

#[test]
fn abspos_in_subgrid_ends_at_its_content_edge() {
    // The subgrid's end padding is more than its last track holds: its
    // last line is its content edge, not past it.
    let p = page(
        "",
        "<div style='display:grid;grid-template-columns:repeat(3,30px)'>\
           <div style='position:relative;display:grid;grid-column:1/4;grid-template-columns:subgrid;\
                       padding-right:40px;height:10px'>\
             <div id=x style='position:absolute;top:0;left:0;right:0;grid-column:1/-1;height:5px'></div>\
           </div>\
         </div>",
    );
    same(p.at("x"), [0.0, 0.0, 50.0, 5.0]);
}

#[test]
fn table_items_do_not_take_percentage_inflated_widths() {
    // A cell of width 100% beside another makes a table "infinitely" wide
    // when it fills its own line, but adds nothing of that to an item's
    // max-content contribution.
    let p = page(
        "",
        "<div style='display:grid;width:100px;grid-template-columns:auto 1fr'>\
           <table id=t cellpadding=0 cellspacing=0 style='font-size:10px'><tr>\
             <td style='width:100%'>X</td><td>X</td></tr></table>\
           <div id=rest></div>\
         </div>",
    );
    same(p.at("t"), [0.0, 0.0, 20.0, 10.0]);
}

#[test]
fn contained_grids_are_not_subgrids() {
    for style in ["contain: paint", "contain: layout", "container-type: inline-size"] {
        let p = page(
            "",
            &format!(
                "<div style='display:grid;width:200px;grid-template-columns:50px 50px'>\
                   <div style='display:grid;grid-column:1/3;grid-template-columns:subgrid;{style}'>\
                     <div id=a>X</div><div id=b>X</div>\
                   </div>\
                 </div>"
            ),
        );
        // `subgrid` is then `none`: one implicit column, as wide as the grid.
        same(p.at("a"), [0.0, 0.0, 100.0, 20.0]);
        same(p.at("b"), [0.0, 20.0, 100.0, 20.0]);
    }
}

#[test]
fn hostile_subgrids_do_not_panic_or_recurse() {
    // Subgrids nested far deeper than the limit, each spanning its parent.
    let depth = 200;
    let mut body = String::from("<div style='display:grid;grid-template-columns:repeat(3,10px)'>");
    for _ in 0..depth {
        body.push_str(
            "<div style='display:grid;grid-column:1/-1;grid-template-columns:subgrid;\
             grid-template-rows:subgrid;padding:1px'>",
        );
    }
    body.push_str("<div id=deep>X</div>");
    for _ in 0..=depth {
        body.push_str("</div>");
    }
    let started = Instant::now();
    let p = page("", &body);
    assert!(p.rect("deep").is_some());
    assert!(started.elapsed().as_secs() < 20);
}
