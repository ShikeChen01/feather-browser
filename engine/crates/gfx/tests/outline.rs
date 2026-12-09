//! Shaped runs and glyph outlines (`Font::shape`, `Font::outline`): Ahem's
//! boxes as exact numbers, spacing, features, stretch, direction, fallback
//! and the limits.

use std::path::PathBuf;

use feather_gfx::{
    ErrorKind, Font, FontDesc, FontFeature, FontLibrary, FontStretch, InkBounds, MAX_RUN_FEATURES,
    PathCommand, RunOptions,
};

fn ahem_library() -> FontLibrary {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../conformance/wpt-css2/fonts/Ahem.ttf");
    let mut library = FontLibrary::new().unwrap();
    library
        .add_file(&path)
        .unwrap_or_else(|e| panic!("{}: {e} (run node conformance/fetch.mjs)", path.display()));
    library
}

fn ahem(library: &FontLibrary, size: f32) -> Font {
    Font::with_library(&FontDesc::new(&["Ahem"], size), library).unwrap()
}

/// The figures of an outline as lists of on-curve points.
fn figures(outline: &[PathCommand]) -> Vec<Vec<(f32, f32)>> {
    let mut out: Vec<Vec<(f32, f32)>> = Vec::new();
    for cmd in outline {
        match *cmd {
            PathCommand::MoveTo(x, y) => out.push(vec![(x, y)]),
            PathCommand::LineTo(x, y) | PathCommand::CubicTo(_, _, _, _, x, y) => {
                if let Some(f) = out.last_mut() {
                    f.push((x, y));
                }
            }
            PathCommand::Close => {}
        }
    }
    out
}

#[test]
fn ahem_x_is_its_em_box() {
    let library = ahem_library();
    for size in [10.0f32, 20.0, 50.0, 100.0] {
        let font = ahem(&library, size);
        let run = font.outline("X", &RunOptions::default()).unwrap();
        assert_eq!(run.width, size);
        assert_eq!(
            run.ink,
            Some(InkBounds {
                left: 0.0,
                top: -0.8 * size,
                right: size,
                bottom: 0.2 * size
            }),
            "{size}"
        );
        assert!(!run.truncated);
        let figs = figures(&run.outline);
        assert_eq!(figs.len(), 1, "one square");
        for &(x, y) in &figs[0] {
            assert!(x == 0.0 || x == size, "{x}");
            assert!(
                (y + 0.8 * size).abs() < 1e-3 || (y - 0.2 * size).abs() < 1e-3,
                "{y}"
            );
        }
        assert!(matches!(run.outline.last(), Some(PathCommand::Close)));
    }
}

#[test]
fn a_run_of_ahem_is_laid_out_glyph_after_glyph() {
    let library = ahem_library();
    let font = ahem(&library, 20.0);
    let run = font.outline("XpX", &RunOptions::default()).unwrap();
    assert_eq!(run.width, 60.0);
    let figs = figures(&run.outline);
    assert_eq!(figs.len(), 3);
    let lefts: Vec<f32> = figs
        .iter()
        .map(|f| f.iter().map(|p| p.0).fold(f32::INFINITY, f32::min))
        .collect();
    assert_eq!(lefts, [0.0, 20.0, 40.0]);
    // p is the part of the em box below the baseline.
    let p_top = figs[1].iter().map(|p| p.1).fold(f32::INFINITY, f32::min);
    assert!(p_top.abs() < 1e-3, "{p_top}");

    // Shape without the outline gives the same numbers.
    let shaped = font.shape("XpX", &RunOptions::default()).unwrap();
    assert_eq!(shaped.width, run.width);
    assert_eq!(shaped.ink, run.ink);
    assert!(shaped.outline.is_empty());
    assert_eq!(font.width("XpX").unwrap(), shaped.width);
}

#[test]
fn spaces_have_width_and_no_ink() {
    let library = ahem_library();
    let font = ahem(&library, 20.0);
    let run = font.outline("   ", &RunOptions::default()).unwrap();
    assert_eq!(run.width, 60.0);
    assert_eq!(run.ink, None);
    assert!(run.outline.is_empty());
    let empty = font.outline("", &RunOptions::default()).unwrap();
    assert_eq!((empty.width, empty.ink), (0.0, None));
    let zero = ahem(&library, 0.0)
        .outline("XX", &RunOptions::default())
        .unwrap();
    assert_eq!((zero.width, zero.ink), (0.0, None));
}

#[test]
fn letter_and_word_spacing_add_to_the_advances() {
    let library = ahem_library();
    let font = ahem(&library, 20.0);
    let letters = RunOptions {
        letter_spacing: 5.0,
        ..RunOptions::default()
    };
    let run = font.outline("XXX", &letters).unwrap();
    assert_eq!(run.width, 75.0);
    let lefts: Vec<f32> = figures(&run.outline)
        .iter()
        .map(|f| f.iter().map(|p| p.0).fold(f32::INFINITY, f32::min))
        .collect();
    assert_eq!(lefts, [0.0, 25.0, 50.0]);

    let words = RunOptions {
        word_spacing: 10.0,
        ..RunOptions::default()
    };
    assert_eq!(font.shape("X X X", &words).unwrap().width, 120.0);
    assert_eq!(font.shape("XXXXX", &words).unwrap().width, 100.0);
    let both = RunOptions {
        letter_spacing: 2.0,
        word_spacing: 10.0,
        ..RunOptions::default()
    };
    assert_eq!(font.shape("X X", &both).unwrap().width, 76.0);
    let negative = RunOptions {
        letter_spacing: -5.0,
        ..RunOptions::default()
    };
    assert_eq!(font.shape("XX", &negative).unwrap().width, 30.0);
}

#[test]
fn right_to_left_runs_start_at_zero() {
    let font = Font::new(&FontDesc::new(&["Arial"], 20.0)).unwrap();
    for text in [
        "\u{5E9}\u{5DC}\u{5D5}\u{5DD}",
        "\u{633}\u{644}\u{627}\u{645}",
        "abc",
    ] {
        for rtl in [false, true] {
            let options = RunOptions {
                right_to_left: rtl,
                ..RunOptions::default()
            };
            let run = font.outline(text, &options).unwrap();
            let ink = run.ink.unwrap();
            assert!(run.width > 10.0, "{text}");
            assert!(
                ink.left >= -1.0 && ink.right <= run.width + 1.0,
                "{text} {rtl}: {ink:?} {}",
                run.width
            );
            assert!(ink.top < 0.0 && ink.top > -20.0, "{ink:?}");
            assert!(!run.outline.is_empty());
        }
    }
    // Mixed text: the base direction decides the order of the parts.
    let ltr = font
        .outline("ab \u{5E9}\u{5DC}", &RunOptions::default())
        .unwrap();
    let rtl = font
        .outline(
            "ab \u{5E9}\u{5DC}",
            &RunOptions {
                right_to_left: true,
                ..RunOptions::default()
            },
        )
        .unwrap();
    assert!((ltr.width - rtl.width).abs() < 0.01);
    let first_x = |run: &feather_gfx::ShapedRun| match run.outline.first() {
        Some(PathCommand::MoveTo(x, _)) => *x,
        _ => f32::NAN,
    };
    // Left to right, "ab" (the first figures drawn) starts the line; right
    // to left it ends it.
    assert!(first_x(&ltr) < ltr.width / 2.0, "{}", first_x(&ltr));
    assert!(first_x(&rtl) > rtl.width / 2.0, "{}", first_x(&rtl));
}

#[test]
fn kerning_and_ligatures_can_be_turned_off() {
    let font = Font::new(&FontDesc::new(&["Times New Roman"], 40.0)).unwrap();
    let kerned = font.shape("AVAVAV", &RunOptions::default()).unwrap().width;
    let plain = font
        .shape(
            "AVAVAV",
            &RunOptions {
                features: vec![FontFeature::new(*b"kern", 0)],
                ..RunOptions::default()
            },
        )
        .unwrap()
        .width;
    assert!(plain > kerned + 1.0, "kerned {kerned}, unkerned {plain}");

    let calibri = Font::new(&FontDesc::new(&["Calibri"], 40.0)).unwrap();
    let ligature = calibri.outline("ffi", &RunOptions::default()).unwrap();
    let separate = calibri
        .outline(
            "ffi",
            &RunOptions {
                features: vec![FontFeature::new(*b"liga", 0)],
                ..RunOptions::default()
            },
        )
        .unwrap();
    // The ligature draws one i dot: fewer figures.
    assert!(figures(&separate.outline).len() >= figures(&ligature.outline).len());
}

#[test]
fn stretch_picks_a_narrower_face() {
    // Bahnschrift has condensed and semi-condensed faces.
    let font = Font::new(&FontDesc::new(&["Bahnschrift"], 40.0)).unwrap();
    let normal = font.shape("Stretch", &RunOptions::default()).unwrap().width;
    let condensed = font
        .shape(
            "Stretch",
            &RunOptions {
                stretch: FontStretch::Condensed,
                ..RunOptions::default()
            },
        )
        .unwrap()
        .width;
    assert!(
        condensed < normal - 5.0,
        "normal {normal}, condensed {condensed}"
    );
}

#[test]
fn fallback_text_has_outlines() {
    let library = ahem_library();
    let font = ahem(&library, 20.0);
    let run = font
        .outline("X\u{4F60}\u{597D}X", &RunOptions::default())
        .unwrap();
    assert!(run.width > 60.0);
    assert!(
        figures(&run.outline).len() > 3,
        "the Chinese characters come from a fallback font"
    );
    let ink = run.ink.unwrap();
    assert_eq!(ink.left, 0.0);
    assert_eq!(ink.right, run.width);
}

#[test]
fn bad_options_are_errors() {
    let library = ahem_library();
    let font = ahem(&library, 20.0);
    let too_many = RunOptions {
        features: vec![FontFeature::new(*b"kern", 0); MAX_RUN_FEATURES + 1],
        ..RunOptions::default()
    };
    assert_eq!(
        font.shape("X", &too_many).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
    let nan = RunOptions {
        letter_spacing: f32::NAN,
        ..RunOptions::default()
    };
    assert_eq!(
        font.shape("X", &nan).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
    // Unknown features are accepted and do nothing.
    let unknown = RunOptions {
        features: vec![FontFeature::new(*b"zzzz", 1)],
        ..RunOptions::default()
    };
    assert_eq!(font.shape("XX", &unknown).unwrap().width, 40.0);
}

#[test]
fn long_runs_stay_within_the_outline_cap() {
    let font = Font::new(&FontDesc::new(&["Times New Roman"], 10.0)).unwrap();
    let text = "Bezier curves everywhere & more. ".repeat(600);
    let run = font.outline(&text, &RunOptions::default()).unwrap();
    assert!(!run.truncated);
    assert!(run.outline.len() > 10_000);
    assert!(run.outline.len() <= feather_gfx::MAX_OUTLINE_COMMANDS);
    assert!((run.width - font.width(&text).unwrap()).abs() < 0.5);
}
