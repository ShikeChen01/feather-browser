//! Parsing and computed-value tests for modern visual CSS properties:
//! `background-size`, `background-origin`, `background-clip`, linear & radial
//! gradients, `box-shadow`, `transform`, `transform-origin`, and `position: sticky`.

mod common;

use common::*;
use feather_style::{
    BackgroundBox, BackgroundImage, BackgroundPosition, BackgroundSize, BoxShadow, Color,
    ColorStop, ComputedStyle, Gradient, GradientDirection, LengthPercentage as LP,
    LengthPercentageAuto as LPA, LinearGradient, Position, RadialExtent, RadialGradient,
    RadialShape, RadialSize, Rgba, TransformOp, TransformOrigin,
};

fn styled(declarations: &str) -> ComputedStyle {
    let page = page(
        "<div id=t>x</div>",
        &format!("#t {{ {declarations} }}"),
    );
    page.style("#t").clone()
}

#[test]
fn background_size_origin_clip_longhands_and_shorthand() {
    // Initial values leave PaintExtra unallocated.
    let init = styled("");
    assert_eq!(init.background_size(), &BackgroundSize::AUTO);
    assert_eq!(init.background_origin(), BackgroundBox::PaddingBox);
    assert_eq!(init.background_clip(), BackgroundBox::BorderBox);
    assert!(init.paint.extra.is_initial());

    // Standalone longhands.
    let s = styled("background-size: cover; background-origin: content-box; background-clip: padding-box");
    assert_eq!(s.background_size(), &BackgroundSize::Cover);
    assert_eq!(s.background_origin(), BackgroundBox::ContentBox);
    assert_eq!(s.background_clip(), BackgroundBox::PaddingBox);

    let s = styled("background-size: contain");
    assert_eq!(s.background_size(), &BackgroundSize::Contain);

    // 1-value size sets width, height is auto.
    let s = styled("background-size: 50%");
    assert_eq!(
        s.background_size(),
        &BackgroundSize::Size(LPA::Percent(50.0), LPA::Auto)
    );
    let s = styled("background-size: 2em 40px");
    assert_eq!(
        s.background_size(),
        &BackgroundSize::Size(LPA::Px(32.0), LPA::Px(40.0))
    );
    // Negative size is invalid.
    assert_eq!(styled("background-size: -10px").background_size(), &BackgroundSize::AUTO);

    // Shorthand: 1 box sets BOTH origin and clip; 2 boxes set origin then clip.
    let s1 = styled("background: url(a.png) center / cover content-box red");
    assert_eq!(s1.background_size(), &BackgroundSize::Cover);
    assert_eq!(s1.background_origin(), BackgroundBox::ContentBox);
    assert_eq!(s1.background_clip(), BackgroundBox::ContentBox);

    let s2 = styled("background: url(a.png) left top / 80px 40% border-box padding-box");
    assert_eq!(
        s2.background_size(),
        &BackgroundSize::Size(LPA::Px(80.0), LPA::Percent(40.0))
    );
    assert_eq!(s2.background_origin(), BackgroundBox::BorderBox);
    assert_eq!(s2.background_clip(), BackgroundBox::PaddingBox);

    // Shorthand resets size/origin/clip to initial when omitted.
    let s3 = styled("background-size: cover; background-clip: content-box; background: #fafafa");
    assert_eq!(s3.background_size(), &BackgroundSize::AUTO);
    assert_eq!(s3.background_origin(), BackgroundBox::PaddingBox);
    assert_eq!(s3.background_clip(), BackgroundBox::BorderBox);
    assert!(s3.paint.extra.is_initial());
}

#[test]
fn linear_and_repeating_linear_gradients() {
    let grad = |decl: &str| -> LinearGradient {
        match &styled(decl).paint.background_image {
            BackgroundImage::Gradient(g) => match &**g {
                Gradient::Linear(lg) => lg.clone(),
                other => panic!("expected linear gradient, got {other:?}"),
            },
            other => panic!("expected gradient, got {other:?}"),
        }
    };

    // Default direction is 180deg (to bottom).
    let g = grad("background-image: linear-gradient(red, blue)");
    assert!(!g.repeating);
    assert_eq!(g.direction, GradientDirection::Angle(180.0));
    assert_eq!(
        &*g.stops,
        &[
            ColorStop { color: Color::Rgba(RED), position: None },
            ColorStop { color: Color::Rgba(BLUE), position: None },
        ]
    );

    // Angles in deg, rad, grad, turn.
    assert_eq!(
        grad("background-image: linear-gradient(45deg, red, blue)").direction,
        GradientDirection::Angle(45.0)
    );
    let rad_dir = grad("background-image: linear-gradient(3.14159265rad, red, blue)").direction;
    match rad_dir {
        GradientDirection::Angle(deg) => assert_close(deg, 180.0),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        grad("background-image: linear-gradient(100grad, red, blue)").direction,
        GradientDirection::Angle(90.0)
    );
    assert_eq!(
        grad("background-image: linear-gradient(0.25turn, red, blue)").direction,
        GradientDirection::Angle(90.0)
    );

    // Side and corner keywords.
    assert_eq!(
        grad("background-image: linear-gradient(to top, red, blue)").direction,
        GradientDirection::Angle(0.0)
    );
    assert_eq!(
        grad("background-image: linear-gradient(to right, red, blue)").direction,
        GradientDirection::Angle(90.0)
    );
    assert_eq!(
        grad("background-image: linear-gradient(to left, red, blue)").direction,
        GradientDirection::Angle(270.0)
    );
    assert_eq!(
        grad("background-image: linear-gradient(to top right, red, blue)").direction,
        GradientDirection::ToCorner { x: 1, y: -1 }
    );
    assert_eq!(
        grad("background-image: linear-gradient(to left bottom, red, blue)").direction,
        GradientDirection::ToCorner { x: -1, y: 1 }
    );

    // Repeating linear gradient with explicit px and % stops + double-position stop.
    let g = grad("background: repeating-linear-gradient(90deg, red 0px 10px, blue 20%, green 2em)");
    assert!(g.repeating);
    assert_eq!(g.stops.len(), 4);
    assert_eq!(g.stops[0].position, Some(LP::Px(0.0)));
    assert_eq!(g.stops[1].position, Some(LP::Px(10.0)));
    assert_eq!(g.stops[2].position, Some(LP::Percent(20.0)));
    assert_eq!(g.stops[3].position, Some(LP::Px(32.0)));

    // Invalid gradients are rejected.
    assert_eq!(
        styled("background-image: linear-gradient(red)").paint.background_image,
        BackgroundImage::None
    );
    assert_eq!(
        styled("background-image: linear-gradient(to sideways, red, blue)").paint.background_image,
        BackgroundImage::None
    );
}

#[test]
fn radial_and_repeating_radial_gradients() {
    let grad = |decl: &str| -> RadialGradient {
        match &styled(decl).paint.background_image {
            BackgroundImage::Gradient(g) => match &**g {
                Gradient::Radial(rg) => rg.clone(),
                other => panic!("expected radial gradient, got {other:?}"),
            },
            other => panic!("expected gradient, got {other:?}"),
        }
    };

    // Default: ellipse farthest-corner at 50% 50%.
    let g = grad("background-image: radial-gradient(red, blue)");
    assert!(!g.repeating);
    assert_eq!(g.shape, RadialShape::Ellipse);
    assert_eq!(g.size, RadialSize::Extent(RadialExtent::FarthestCorner));
    assert_eq!(
        g.position,
        BackgroundPosition {
            x: LP::Percent(50.0),
            y: LP::Percent(50.0),
        }
    );

    // Circle with extent and position.
    let g = grad("background-image: radial-gradient(circle closest-side at left 10px top 20px, red 0%, green 50%, blue 100%)");
    assert_eq!(g.shape, RadialShape::Circle);
    assert_eq!(g.size, RadialSize::Extent(RadialExtent::ClosestSide));
    assert_eq!(
        g.position,
        BackgroundPosition {
            x: LP::Px(10.0),
            y: LP::Px(20.0),
        }
    );
    assert_eq!(g.stops.len(), 3);

    // Explicit circle radius & explicit ellipse radii.
    let g = grad("background-image: repeating-radial-gradient(25px at center, red, blue 10px)");
    assert!(g.repeating);
    assert_eq!(g.shape, RadialShape::Circle);
    assert_eq!(g.size, RadialSize::CircleRadius(25.0));

    let g = grad("background-image: radial-gradient(ellipse 50px 30% at right bottom, red, blue)");
    assert_eq!(g.shape, RadialShape::Ellipse);
    assert_eq!(g.size, RadialSize::EllipseRadii(LP::Px(50.0), LP::Percent(30.0)));
    assert_eq!(
        g.position,
        BackgroundPosition {
            x: LP::Percent(100.0),
            y: LP::Percent(100.0),
        }
    );

    // Mismatched shape and explicit radii are invalid.
    assert_eq!(
        styled("background-image: radial-gradient(circle 10px 20px, red, blue)")
            .paint
            .background_image,
        BackgroundImage::None
    );
    assert_eq!(
        styled("background-image: radial-gradient(ellipse 10px, red, blue)")
            .paint
            .background_image,
        BackgroundImage::None
    );
}

#[test]
fn box_shadow_parsing_and_currentcolor() {
    assert!(styled("box-shadow: none").box_shadows().is_empty());

    let s = styled("color: blue; box-shadow: 2px 4px, inset -1px 3px 6px 2px red, rgba(0, 255, 0, 0.5) 1em 2em 4px inset");
    let shadows = s.box_shadows();
    assert_eq!(shadows.len(), 3);
    assert_eq!(
        shadows[0],
        BoxShadow {
            offset_x: 2.0,
            offset_y: 4.0,
            blur: 0.0,
            spread: 0.0,
            color: Color::CurrentColor,
            inset: false,
        }
    );
    assert_eq!(shadows[0].color.resolve(s.color()), BLUE);
    assert_eq!(
        shadows[1],
        BoxShadow {
            offset_x: -1.0,
            offset_y: 3.0,
            blur: 6.0,
            spread: 2.0,
            color: Color::Rgba(RED),
            inset: true,
        }
    );
    assert_eq!(
        shadows[2],
        BoxShadow {
            offset_x: 16.0,
            offset_y: 32.0,
            blur: 4.0,
            spread: 0.0,
            color: Color::Rgba(Rgba::new(0, 255, 0, 128)),
            inset: true,
        }
    );

    // Negative blur radius is invalid; single length is invalid.
    assert!(styled("box-shadow: 2px 2px -4px red").box_shadows().is_empty());
    assert!(styled("box-shadow: 2px red").box_shadows().is_empty());
}

#[test]
fn transform_and_transform_origin() {
    let init = styled("");
    assert!(init.transform().is_none());
    assert_eq!(init.transform_origin(), &TransformOrigin::INITIAL);

    let s = styled(
        "transform: translate(10px, 50%) translateX(2em) translateY(-5px) \
                    scale(2) scale(1.5, 50%) scaleX(3) scaleY(0.5) \
                    rotate(90deg) skew(45deg, 0) skewX(0.25turn) skewY(100grad) \
                    matrix(1, 0, 0, 1, 10, 20); \
         transform-origin: top left",
    );
    let ops = s.transform().as_slice();
    assert_eq!(ops.len(), 12);
    assert_eq!(ops[0], TransformOp::Translate(LP::Px(10.0), LP::Percent(50.0)));
    assert_eq!(ops[1], TransformOp::Translate(LP::Px(32.0), LP::Px(0.0)));
    assert_eq!(ops[2], TransformOp::Translate(LP::Px(0.0), LP::Px(-5.0)));
    assert_eq!(ops[3], TransformOp::Scale(2.0, 2.0));
    assert_eq!(ops[4], TransformOp::Scale(1.5, 0.5));
    assert_eq!(ops[5], TransformOp::Scale(3.0, 1.0));
    assert_eq!(ops[6], TransformOp::Scale(1.0, 0.5));
    match ops[7] {
        TransformOp::Rotate(rad) => assert_close(rad, std::f32::consts::FRAC_PI_2),
        ref other => panic!("{other:?}"),
    }
    match ops[8] {
        TransformOp::Skew(ax, ay) => {
            assert_close(ax, std::f32::consts::FRAC_PI_4);
            assert_close(ay, 0.0);
        }
        ref other => panic!("{other:?}"),
    }
    match ops[9] {
        TransformOp::Skew(ax, ay) => {
            assert_close(ax, std::f32::consts::FRAC_PI_2);
            assert_close(ay, 0.0);
        }
        ref other => panic!("{other:?}"),
    }
    match ops[10] {
        TransformOp::Skew(ax, ay) => {
            assert_close(ax, 0.0);
            assert_close(ay, std::f32::consts::FRAC_PI_2);
        }
        ref other => panic!("{other:?}"),
    }
    assert_eq!(ops[11], TransformOp::Matrix([1.0, 0.0, 0.0, 1.0, 10.0, 20.0]));

    assert_eq!(
        s.transform_origin(),
        &TransformOrigin {
            x: LP::Percent(0.0),
            y: LP::Percent(0.0),
        }
    );

    // Transform-origin 1-value and 2-value + optional 3rd Z length.
    assert_eq!(
        styled("transform-origin: bottom").transform_origin(),
        &TransformOrigin {
            x: LP::Percent(50.0),
            y: LP::Percent(100.0),
        }
    );
    assert_eq!(
        styled("transform-origin: 12px 34% 5px").transform_origin(),
        &TransformOrigin {
            x: LP::Px(12.0),
            y: LP::Percent(34.0),
        }
    );
    assert!(styled("transform: none").transform().is_none());
    assert!(styled("transform: bogus(10px)").transform().is_none());
}

#[test]
fn position_sticky_flags() {
    let s = styled("position: sticky; top: 10px");
    assert_eq!(s.layout.position, Position::Sticky);
    assert!(s.is_positioned());
    assert!(!s.is_out_of_flow_positioned());
}
