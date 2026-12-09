//! CSS Grid Level 1 property parsing, shorthands, validation, cascade, and
//! memory-overhead tests.

mod common;

use std::sync::Arc;

use common::page;
use feather_style::{
    ComputedStyle, Display, FontFamily, FontMetrics, FontStyle, GridArea, GridAutoFlow, GridLine,
    GridTemplateAreas, LengthPercentage, MAX_GRID_REPEAT, Options, RepeatCount, SheetRef,
    TrackBreadth, TrackListItem, TrackSize, Viewport, compute_with, property_names, supports,
};

fn styled(declarations: &str) -> ComputedStyle {
    page("<div id=x></div>", &format!("#x {{ {declarations} }}"))
        .style("#x")
        .clone()
}

#[test]
fn property_names_include_all_grid_properties() {
    let names = property_names();
    for expected in [
        "grid",
        "grid-area",
        "grid-auto-columns",
        "grid-auto-flow",
        "grid-auto-rows",
        "grid-column",
        "grid-column-end",
        "grid-column-start",
        "grid-row",
        "grid-row-end",
        "grid-row-start",
        "grid-template",
        "grid-template-areas",
        "grid-template-columns",
        "grid-template-rows",
    ] {
        assert!(
            names.contains(&expected),
            "missing `{expected}` from property_names()"
        );
    }
}

#[test]
fn template_tracks_and_line_names() {
    let s = styled(
        "display: grid; \
         font-size: 20px; \
         grid-template-columns: [start a] 100px 25% [mid] 1fr minmax(2em, max-content) fit-content(50%) auto min-content [end]; \
         grid-template-rows: calc(10px + 20%) 0 2.5fr",
    );
    assert_eq!(s.display(), Display::Grid);
    let cols = s.grid_template_columns().template().expect("cols");
    assert_eq!(cols.items.len(), 7);
    assert_eq!(cols.line_names.len(), 8);
    assert_eq!(&*cols.line_names[0], &[Arc::from("start"), Arc::from("a")]);
    assert!(cols.line_names[1].is_empty());
    assert_eq!(&*cols.line_names[2], &[Arc::from("mid")]);
    assert_eq!(&*cols.line_names[7], &[Arc::from("end")]);

    assert_eq!(
        cols.items[0],
        TrackListItem::Track(TrackSize::Breadth(TrackBreadth::Length(
            LengthPercentage::Px(100.0)
        )))
    );
    assert_eq!(
        cols.items[1],
        TrackListItem::Track(TrackSize::Breadth(TrackBreadth::Length(
            LengthPercentage::Percent(25.0)
        )))
    );
    assert_eq!(
        cols.items[2],
        TrackListItem::Track(TrackSize::Breadth(TrackBreadth::Fr(1.0)))
    );
    assert_eq!(
        cols.items[3],
        TrackListItem::Track(TrackSize::MinMax(
            TrackBreadth::Length(LengthPercentage::Px(40.0)),
            TrackBreadth::MaxContent
        ))
    );
    assert_eq!(
        cols.items[4],
        TrackListItem::Track(TrackSize::FitContent(LengthPercentage::Percent(50.0)))
    );
    assert_eq!(cols.items[5], TrackListItem::Track(TrackSize::AUTO));
    assert_eq!(
        cols.items[6],
        TrackListItem::Track(TrackSize::Breadth(TrackBreadth::MinContent))
    );

    let rows = s.grid_template_rows().template().expect("rows");
    assert_eq!(rows.items.len(), 3);
    assert!(matches!(
        rows.items[0],
        TrackListItem::Track(TrackSize::Breadth(TrackBreadth::Length(
            LengthPercentage::Calc(_)
        )))
    ));
    assert_eq!(
        rows.items[1],
        TrackListItem::Track(TrackSize::Breadth(TrackBreadth::Length(
            LengthPercentage::Px(0.0)
        )))
    );
    assert_eq!(
        rows.items[2],
        TrackListItem::Track(TrackSize::Breadth(TrackBreadth::Fr(2.5)))
    );

    // `none` resets to GridTrackList::None.
    let reset = styled("grid-template-columns: 100px; grid-template-columns: none");
    assert!(reset.grid_template_columns().is_none());
}

#[test]
fn repeat_fixed_auto_fill_auto_fit_and_capping() {
    let s = styled(
        "grid-template-columns: [outer] repeat(3, [a] 10px [b] 1fr [c]) repeat(100000, 1fr); \
         grid-template-rows: 20px repeat(auto-fill, [r] minmax(50px, 1fr)) 10%",
    );
    let cols = s.grid_template_columns().template().expect("cols");
    assert_eq!(cols.items.len(), 2);
    match &cols.items[0] {
        TrackListItem::Repeat(rep) => {
            assert_eq!(rep.count, RepeatCount::Count(3));
            assert_eq!(rep.tracks.len(), 2);
            assert_eq!(rep.line_names.len(), 3);
            assert_eq!(&*rep.line_names[0], &[Arc::from("a")]);
            assert_eq!(&*rep.line_names[1], &[Arc::from("b")]);
            assert_eq!(&*rep.line_names[2], &[Arc::from("c")]);
        }
        other => panic!("expected repeat, got {other:?}"),
    }
    match &cols.items[1] {
        TrackListItem::Repeat(rep) => {
            assert_eq!(rep.count, RepeatCount::Count(MAX_GRID_REPEAT));
        }
        other => panic!("expected capped repeat, got {other:?}"),
    }

    let rows = s.grid_template_rows().template().expect("rows");
    assert_eq!(rows.items.len(), 3);
    assert!(matches!(
        rows.items[1],
        TrackListItem::Repeat(ref r) if r.count == RepeatCount::AutoFill
    ));

    let af = styled("grid-template-columns: repeat(auto-fit, minmax(auto, 100px))");
    let af_t = af.grid_template_columns().template().expect("auto-fit");
    assert!(matches!(
        af_t.items[0],
        TrackListItem::Repeat(ref r) if r.count == RepeatCount::AutoFit
    ));
}

#[test]
fn invalid_track_lists_are_dropped() {
    for bad in [
        "grid-template-columns: -10px",
        "grid-template-columns: -1fr",
        "grid-template-columns: minmax(1fr, 100px)",
        "grid-template-columns: minmax(100px)",
        "grid-template-columns: minmax(100px, 200px, 300px)",
        "grid-template-columns: fit-content(1fr)",
        "grid-template-columns: fit-content(-10px)",
        "grid-template-columns: repeat(0, 100px)",
        "grid-template-columns: repeat(-2, 100px)",
        "grid-template-columns: repeat(1.5, 100px)",
        "grid-template-columns: repeat(2, )",
        "grid-template-columns: repeat(2, [a])",
        "grid-template-columns: repeat(2, repeat(2, 10px))",
        "grid-template-columns: repeat(auto-fill, 1fr)",
        "grid-template-columns: repeat(auto-fit, auto)",
        "grid-template-columns: repeat(auto-fill, minmax(min-content, max-content))",
        "grid-template-columns: repeat(auto-fill, fit-content(100px))",
        "grid-template-columns: repeat(auto-fill, 100px) repeat(auto-fit, 100px)",
        "grid-template-columns: repeat(auto-fill, 100px) 1fr",
        "grid-template-columns: [a]",
        "grid-template-columns: [a] [b] 100px",
        "grid-template-columns: [span] 100px",
        "grid-template-columns: [auto] 100px",
        "grid-template-columns: [123] 100px",
        "grid-template-columns: none 100px",
        "grid-auto-rows: repeat(2, 10px)",
        "grid-auto-columns: [a] 10px",
        "grid-auto-rows: -5px",
    ] {
        let s = styled(&format!("grid-template-columns: 50px; grid-auto-rows: 20px; grid-auto-columns: 30px; {bad}"));
        if bad.starts_with("grid-template-columns:") {
            assert_eq!(
                s.grid_template_columns().template().expect(bad).items.len(),
                1,
                "invalid `{bad}` was not dropped"
            );
        } else if bad.starts_with("grid-auto-rows:") {
            assert_eq!(
                s.grid_auto_rows().as_slice(),
                &[TrackSize::Breadth(TrackBreadth::Length(
                    LengthPercentage::Px(20.0)
                ))],
                "invalid `{bad}` was not dropped"
            );
        } else {
            assert_eq!(
                s.grid_auto_columns().as_slice(),
                &[TrackSize::Breadth(TrackBreadth::Length(
                    LengthPercentage::Px(30.0)
                ))],
                "invalid `{bad}` was not dropped"
            );
        }
    }
}

#[test]
fn grid_template_areas_valid_and_invalid() {
    let s = styled(r#"grid-template-areas: "head head" "nav main" "... foot""#);
    let data = s.grid_template_areas().data().expect("areas");
    assert_eq!((data.rows, data.cols), (3, 2));
    assert_eq!(
        &*data.areas,
        &[
            GridArea {
                name: Arc::from("head"),
                row_start: 0,
                row_end: 1,
                col_start: 0,
                col_end: 2,
            },
            GridArea {
                name: Arc::from("nav"),
                row_start: 1,
                row_end: 2,
                col_start: 0,
                col_end: 1,
            },
            GridArea {
                name: Arc::from("main"),
                row_start: 1,
                row_end: 2,
                col_start: 1,
                col_end: 2,
            },
            GridArea {
                name: Arc::from("foot"),
                row_start: 2,
                row_end: 3,
                col_start: 1,
                col_end: 2,
            },
        ]
    );

    // Null-only grid is valid.
    let dots = styled(r#"grid-template-areas: ". .." "... .""#);
    let dots_data = dots.grid_template_areas().data().expect("dots");
    assert_eq!((dots_data.rows, dots_data.cols), (2, 2));
    assert!(dots_data.areas.is_empty());

    // Invalid areas must be dropped.
    for bad in [
        r#"grid-template-areas: """#,
        r#"grid-template-areas: "   ""#,
        r#"grid-template-areas: "a b" "a""#,          // unequal columns
        r#"grid-template-areas: "a a" "a b""#,        // L-shape
        r#"grid-template-areas: "a b a""#,            // disconnected horizontal
        r#"grid-template-areas: "a" "b" "a""#,        // disconnected vertical
        r#"grid-template-areas: "a! b""#,             // trash token
        r#"grid-template-areas: "a, b""#,             // comma trash token
    ] {
        let kept = styled(&format!(r#"grid-template-areas: "ok"; {bad}"#));
        let d = kept.grid_template_areas().data().expect(bad);
        assert_eq!(d.areas.len(), 1, "invalid `{bad}` was not dropped");
        assert_eq!(&*d.areas[0].name, "ok");
    }
}

#[test]
fn grid_auto_flow_and_auto_tracks() {
    assert_eq!(styled("grid-auto-flow: row").grid_auto_flow(), GridAutoFlow::Row);
    assert_eq!(
        styled("grid-auto-flow: column").grid_auto_flow(),
        GridAutoFlow::Column
    );
    assert_eq!(
        styled("grid-auto-flow: dense").grid_auto_flow(),
        GridAutoFlow::RowDense
    );
    assert_eq!(
        styled("grid-auto-flow: row dense").grid_auto_flow(),
        GridAutoFlow::RowDense
    );
    assert_eq!(
        styled("grid-auto-flow: dense row").grid_auto_flow(),
        GridAutoFlow::RowDense
    );
    assert_eq!(
        styled("grid-auto-flow: column dense").grid_auto_flow(),
        GridAutoFlow::ColumnDense
    );
    assert_eq!(
        styled("grid-auto-flow: dense column").grid_auto_flow(),
        GridAutoFlow::ColumnDense
    );
    // Invalid flow values dropped.
    for bad in ["row column", "dense dense", "row dense row", "auto", "none"] {
        let s = styled(&format!("grid-auto-flow: column; grid-auto-flow: {bad}"));
        assert_eq!(s.grid_auto_flow(), GridAutoFlow::Column, "bad `{bad}`");
    }

    let auto = styled("grid-auto-rows: 40px minmax(10px, 1fr); grid-auto-columns: auto");
    assert_eq!(auto.grid_auto_rows().as_slice().len(), 2);
    assert_eq!(auto.grid_auto_columns().as_slice(), &[TrackSize::AUTO]);
}

#[test]
fn grid_placement_lines_and_shorthands() {
    let s = styled(
        "grid-column-start: 2; \
         grid-column-end: -1; \
         grid-row-start: span 3; \
         grid-row-end: 2 header",
    );
    assert_eq!(
        s.grid_column_start(),
        &GridLine::Line {
            index: 2,
            name: None
        }
    );
    assert_eq!(
        s.grid_column_end(),
        &GridLine::Line {
            index: -1,
            name: None
        }
    );
    assert_eq!(
        s.grid_row_start(),
        &GridLine::Span {
            count: 3,
            name: None
        }
    );
    assert_eq!(
        s.grid_row_end(),
        &GridLine::Line {
            index: 2,
            name: Some(Arc::from("header"))
        }
    );

    // Alternative token orders for `<grid-line>`.
    assert_eq!(
        styled("grid-column-start: foo -3").grid_column_start(),
        &GridLine::Line {
            index: -3,
            name: Some(Arc::from("foo"))
        }
    );
    assert_eq!(
        styled("grid-column-start: span foo").grid_column_start(),
        &GridLine::Span {
            count: 1,
            name: Some(Arc::from("foo"))
        }
    );
    assert_eq!(
        styled("grid-column-start: span 2 foo").grid_column_start(),
        &GridLine::Span {
            count: 2,
            name: Some(Arc::from("foo"))
        }
    );
    assert_eq!(
        styled("grid-column-start: span foo 2").grid_column_start(),
        &GridLine::Span {
            count: 2,
            name: Some(Arc::from("foo"))
        }
    );
    assert_eq!(
        styled("grid-column-start: 2 foo span").grid_column_start(),
        &GridLine::Span {
            count: 2,
            name: Some(Arc::from("foo"))
        }
    );

    // `grid-column` & `grid-row` omission rules.
    let named_col = styled("grid-column: main");
    assert_eq!(named_col.grid_column_start(), &GridLine::Area(Arc::from("main")));
    assert_eq!(named_col.grid_column_end(), &GridLine::Area(Arc::from("main")));

    let int_col = styled("grid-column: 2");
    assert_eq!(
        int_col.grid_column_start(),
        &GridLine::Line {
            index: 2,
            name: None
        }
    );
    assert_eq!(int_col.grid_column_end(), &GridLine::Auto);

    let span_col = styled("grid-column: 1 / span 2");
    assert_eq!(
        span_col.grid_column_start(),
        &GridLine::Line {
            index: 1,
            name: None
        }
    );
    assert_eq!(
        span_col.grid_column_end(),
        &GridLine::Span {
            count: 2,
            name: None
        }
    );

    // `grid-area` 1-, 2-, 3-, 4-value forms.
    let ga1 = styled("grid-area: header");
    assert_eq!(ga1.grid_row_start(), &GridLine::Area(Arc::from("header")));
    assert_eq!(ga1.grid_column_start(), &GridLine::Area(Arc::from("header")));
    assert_eq!(ga1.grid_row_end(), &GridLine::Area(Arc::from("header")));
    assert_eq!(ga1.grid_column_end(), &GridLine::Area(Arc::from("header")));

    let ga1_num = styled("grid-area: 2");
    assert_eq!(
        ga1_num.grid_row_start(),
        &GridLine::Line {
            index: 2,
            name: None
        }
    );
    assert_eq!(ga1_num.grid_column_start(), &GridLine::Auto);
    assert_eq!(ga1_num.grid_row_end(), &GridLine::Auto);
    assert_eq!(ga1_num.grid_column_end(), &GridLine::Auto);

    let ga2 = styled("grid-area: r / c");
    assert_eq!(ga2.grid_row_start(), &GridLine::Area(Arc::from("r")));
    assert_eq!(ga2.grid_column_start(), &GridLine::Area(Arc::from("c")));
    assert_eq!(ga2.grid_row_end(), &GridLine::Area(Arc::from("r")));
    assert_eq!(ga2.grid_column_end(), &GridLine::Area(Arc::from("c")));

    let ga4 = styled("grid-area: 1 / 2 / span 3 / -1");
    assert_eq!(ga4.grid_row_start(), &GridLine::Line { index: 1, name: None });
    assert_eq!(ga4.grid_column_start(), &GridLine::Line { index: 2, name: None });
    assert_eq!(ga4.grid_row_end(), &GridLine::Span { count: 3, name: None });
    assert_eq!(ga4.grid_column_end(), &GridLine::Line { index: -1, name: None });

    // Invalid grid lines dropped.
    for bad in [
        "0",
        "0 foo",
        "span",
        "span 0",
        "span -1",
        "span -2 foo",
        "span span",
        "2 span foo",
        "foo span 2",
        "auto 1",
        "1 auto",
        "1.5",
        "10px",
    ] {
        let kept = styled(&format!("grid-column-start: 3; grid-column-start: {bad}"));
        assert_eq!(
            kept.grid_column_start(),
            &GridLine::Line {
                index: 3,
                name: None
            },
            "invalid `{bad}` was not dropped"
        );
    }
}

#[test]
fn grid_template_and_grid_shorthands() {
    let gt1 = styled("grid-template: 100px 1fr / 200px auto");
    assert_eq!(gt1.grid_template_rows().template().unwrap().items.len(), 2);
    assert_eq!(gt1.grid_template_columns().template().unwrap().items.len(), 2);
    assert_eq!(gt1.grid_template_areas(), &GridTemplateAreas::None);

    let gt_areas = styled(
        r#"grid-template: [top] "a a" 50px [mid] [mid2] "b c" 1fr [bot] / 100px 200px"#,
    );
    let rows = gt_areas.grid_template_rows().template().expect("rows");
    assert_eq!(rows.items.len(), 2);
    assert_eq!(&*rows.line_names[0], &[Arc::from("top")]);
    assert_eq!(&*rows.line_names[1], &[Arc::from("mid"), Arc::from("mid2")]);
    assert_eq!(&*rows.line_names[2], &[Arc::from("bot")]);
    let cols = gt_areas.grid_template_columns().template().expect("cols");
    assert_eq!(cols.items.len(), 2);
    let areas = gt_areas.grid_template_areas().data().expect("areas");
    assert_eq!((areas.rows, areas.cols), (2, 2));

    let g_flow = styled("grid: auto-flow dense 40px / 1fr 2fr");
    assert!(g_flow.grid_template_rows().is_none());
    assert_eq!(g_flow.grid_template_columns().template().unwrap().items.len(), 2);
    assert_eq!(g_flow.grid_auto_flow(), GridAutoFlow::RowDense);
    assert_eq!(
        g_flow.grid_auto_rows().as_slice(),
        &[TrackSize::Breadth(TrackBreadth::Length(
            LengthPercentage::Px(40.0)
        ))]
    );

    let g_col_flow = styled("grid: 100px / auto-flow 50px");
    assert_eq!(g_col_flow.grid_template_rows().template().unwrap().items.len(), 1);
    assert!(g_col_flow.grid_template_columns().is_none());
    assert_eq!(g_col_flow.grid_auto_flow(), GridAutoFlow::Column);
    assert_eq!(
        g_col_flow.grid_auto_columns().as_slice(),
        &[TrackSize::Breadth(TrackBreadth::Length(
            LengthPercentage::Px(50.0)
        ))]
    );
}

#[test]
fn supports_var_and_font_metrics_in_grid() {
    assert!(supports("grid-template-columns: repeat(3, minmax(0, 1fr))"));
    assert!(supports("grid-template-areas: 'a b' 'c d'"));
    assert!(supports("grid-area: header"));
    assert!(!supports("grid-template-columns: repeat(auto-fill, 1fr)"));
    assert!(!supports("grid-template-areas: 'a a' 'a b'"));
    assert!(!supports("grid-column-start: 0"));

    let p = page(
        "<div id=g><div id=i></div></div>",
        ":root { --cols: repeat(2, 80px); --col: 1 / span 2; } \
         #g { display: grid; grid-template-columns: var(--cols); } \
         #i { grid-column: var(--col); }",
    );
    assert_eq!(
        p.style("#g")
            .grid_template_columns()
            .template()
            .unwrap()
            .items
            .len(),
        1
    );
    assert_eq!(
        p.style("#i").grid_column_end(),
        &GridLine::Span {
            count: 2,
            name: None
        }
    );

    // FontMetrics (`ex`/`ch`) inside `grid-template-columns` & `grid-auto-rows`.
    struct FixedMetrics;
    impl FontMetrics for FixedMetrics {
        fn metrics(&self, _: &[FontFamily], _: f32, _: u16, _: FontStyle) -> Option<(f32, f32)> {
            Some((12.0, 10.0))
        }
    }
    let doc = feather_html::parse_document("<!doctype html><div id=m></div>");
    let sheet = feather_css::parse_stylesheet(
        "#m { grid-template-columns: 3ex 5ch; grid-auto-rows: 2ch; }",
    );
    let styles = compute_with(
        &doc,
        &[SheetRef::new(&sheet)],
        &Viewport::new(800.0, 600.0),
        &Options::new().with_font_metrics(&FixedMetrics),
    );
    let node = feather_style::query_selector(&doc, doc.root(), "#m")
        .unwrap()
        .unwrap();
    let s = styles.get(node);
    let cols = s.grid_template_columns().template().unwrap();
    assert_eq!(
        cols.items[0],
        TrackListItem::Track(TrackSize::Breadth(TrackBreadth::Length(
            LengthPercentage::Px(36.0)
        )))
    );
    assert_eq!(
        cols.items[1],
        TrackListItem::Track(TrackSize::Breadth(TrackBreadth::Length(
            LengthPercentage::Px(50.0)
        )))
    );
    assert_eq!(
        s.grid_auto_rows().as_slice(),
        &[TrackSize::Breadth(TrackBreadth::Length(
            LengthPercentage::Px(20.0)
        ))]
    );
}

#[test]
fn non_grid_elements_pay_zero_extra_allocation() {
    assert_eq!(size_of::<ComputedStyle>(), 10 * size_of::<usize>());
    let p = page(
        "<div id=a><p id=b>hello</p></div><div id=g></div>",
        "#a { display: flex; gap: 10px } #g { display: grid; grid-template-columns: 1fr 1fr }",
    );
    assert!(p.style("#a").flex.grid.is_initial());
    assert!(p.style("#b").flex.grid.is_initial());
    assert!(!p.style("#g").flex.grid.is_initial());

    // Resetting grid property returns to initial & shares initial Flex group.
    let p2 = page(
        "<div id=r></div><div id=plain></div>",
        "#r { grid-column-start: 2; grid-column-start: initial; }",
    );
    assert!(p2.style("#r").flex.grid.is_initial());
    assert!(Arc::ptr_eq(&p2.style("#r").flex, &p2.style("#plain").flex));
}

// ----- CSS Grid Level 2: subgrid -----

#[test]
fn subgrid_with_line_names_and_repeats() {
    let s = styled(
        "grid-template-columns: subgrid [a] [b c] repeat(2, [d]) [e]; \
         grid-template-rows: subgrid repeat(auto-fill, [x] [y])",
    );
    let cols = s.grid_template_columns().subgrid().expect("subgrid columns");
    let names: Vec<Vec<&str>> = cols
        .names
        .iter()
        .map(|list| list.iter().map(|n| &**n).collect())
        .collect();
    assert_eq!(names, vec![vec!["a"], vec!["b", "c"], vec!["d"], vec!["d"], vec!["e"]]);
    assert!(cols.fill.is_none());
    assert!(s.grid_template_columns().template().is_none());
    let rows = s.grid_template_rows().subgrid().expect("subgrid rows");
    assert!(rows.names.is_empty());
    let (at, unit) = rows.fill.as_ref().expect("auto-fill");
    assert_eq!(*at, 0);
    assert_eq!(unit.len(), 2);
    // Auto-fill repeats whole units over the lines left, then pads.
    let expanded = rows.expand(5);
    assert_eq!(expanded.len(), 5);
    assert_eq!(&*expanded[0][0], "x");
    assert_eq!(&*expanded[3][0], "y");
    assert!(expanded[4].is_empty());

    let bare = styled("grid-template-columns: subgrid");
    assert!(bare.grid_template_columns().subgrid().expect("bare").names.is_empty());
    // Through the shorthands.
    let both = styled("grid: subgrid / subgrid [a]");
    assert!(both.grid_template_rows().subgrid().is_some());
    assert!(both.grid_template_columns().subgrid().is_some());
    let template = styled("grid-template: subgrid [r] / 10px 20px");
    assert!(template.grid_template_rows().subgrid().is_some());
    assert!(template.grid_template_columns().template().is_some());
}

#[test]
fn invalid_subgrids_are_dropped() {
    for bad in [
        "subgrid 10px",
        "subgrid [a] 1fr",
        "subgrid repeat(auto-fill, [a]) repeat(auto-fill, [b])",
        "subgrid repeat(0, [a])",
        "subgrid repeat(2, 10px)",
        "subgrid subgrid",
        "[a] subgrid",
    ] {
        let s = styled(&format!("grid-template-columns: 5px; grid-template-columns: {bad}"));
        assert!(
            s.grid_template_columns().subgrid().is_none(),
            "`{bad}` should be dropped"
        );
        assert!(s.grid_template_columns().template().is_some(), "`{bad}`");
    }
    // `grid-auto-*` and `grid-template-areas` never take it.
    let s = styled("grid-auto-columns: subgrid");
    assert!(s.grid_template_columns().subgrid().is_none());
}
