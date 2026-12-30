// Copyright 2026 the Resvg Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use usvg::{AnimationKind, Transform, TransformFunction};

use super::{group, parse};

fn transform_of(body: &str) -> Transform {
    group(&parse(body).root().children()[0]).transform()
}

fn assert_transform(body: &str, expected: Transform) {
    let transform = transform_of(body);
    let pairs = [
        (transform.sx, expected.sx),
        (transform.kx, expected.kx),
        (transform.ky, expected.ky),
        (transform.sy, expected.sy),
        (transform.tx, expected.tx),
        (transform.ty, expected.ty),
    ];
    assert!(
        pairs.iter().all(|(a, b)| (a - b).abs() < 1e-4),
        "{body}: {transform:?}, not {expected:?}"
    );
}

#[test]
fn a_css_transform_has_units_and_functions_the_attribute_does_not() {
    let quarter_turn = Transform::from_row(0.0, 1.0, -1.0, 0.0, 0.0, 0.0);
    for (value, expected) in [
        ("rotate(90deg)", quarter_turn),
        ("rotate(0.25turn)", quarter_turn),
        ("rotateZ(90deg)", quarter_turn),
        ("rotate(100grad)", quarter_turn),
        ("rotate(1.5707964rad)", quarter_turn),
        ("translate(3px, 4px)", Transform::from_translate(3.0, 4.0)),
        ("translateY(4px)", Transform::from_translate(0.0, 4.0)),
        ("scaleX(2)", Transform::from_scale(2.0, 1.0)),
        (
            "translate(3px, 4px) rotate(90deg)",
            Transform::from_row(0.0, 1.0, -1.0, 0.0, 3.0, 4.0),
        ),
        // As it was read before.
        ("rotate(90)", quarter_turn),
        ("translate(3 4)", Transform::from_translate(3.0, 4.0)),
    ] {
        assert_transform(
            &format!("<g style='transform: {value}'><rect width='4' height='4'/></g>"),
            expected,
        );
        assert_transform(
            &format!(
                "<style>g {{ transform: {value} }}</style><g transform='scale(9)'><rect width='4' height='4'/></g>"
            ),
            expected,
        );
    }
}

#[test]
fn a_css_transform_turns_about_its_origin() {
    assert_transform(
        "<g style='transform: rotate(90deg); transform-origin: 10px 10px'><rect width='4' height='4'/></g>",
        Transform::from_row(0.0, 1.0, -1.0, 0.0, 20.0, 0.0),
    );
}

#[test]
fn a_transform_box_is_what_the_origin_is_relative_to() {
    let half_turn_about =
        |x: f32, y: f32| Transform::from_row(-1.0, 0.0, 0.0, -1.0, 2.0 * x, 2.0 * y);
    let rect = "<rect x='10' y='20' width='8' height='4'/>";
    let style = "transform: rotate(180deg); transform-origin: 100% 50%";
    for (body, expected) in [
        (
            format!("<g style='{style}; transform-box: fill-box'>{rect}</g>"),
            half_turn_about(18.0, 22.0),
        ),
        (
            format!(
                "<g style='{style}; transform-box: stroke-box' stroke='red' stroke-width='2'>{rect}</g>"
            ),
            half_turn_about(19.0, 22.0),
        ),
        (
            format!("<g style='{style}; transform-box: view-box'>{rect}</g>"),
            half_turn_about(20.0, 10.0),
        ),
        // Without an origin, it is the corner of the box.
        (
            format!("<g style='transform: rotate(180deg); transform-box: fill-box'>{rect}</g>"),
            half_turn_about(10.0, 20.0),
        ),
    ] {
        assert_transform(&body, expected);
    }
}

#[test]
fn a_box_origin_moves_what_is_in_the_group() {
    let tree = parse(
        "<g transform='scale(2)'><g style='transform: rotate(180deg); transform-origin: center; transform-box: fill-box'><rect x='10' y='20' width='8' height='4'/></g></g>",
    );
    let outer = group(&tree.root().children()[0]);
    let inner = group(&outer.children()[0]);
    for bounds in [
        inner.abs_bounding_box(),
        inner.children()[0].abs_bounding_box(),
    ] {
        assert!(
            (bounds.x() - 20.0).abs() < 1e-4 && (bounds.y() - 40.0).abs() < 1e-4,
            "{bounds:?}"
        );
    }
}

#[test]
fn a_missing_key_frame_is_the_static_transform() {
    let tree = parse(
        "<style>@keyframes turn { 50% { transform: rotate(90deg) } }</style><g style='transform: rotate(30deg); animation: turn 1s'><rect width='4' height='4'/></g>",
    );
    let group = group(&tree.root().children()[0]);
    let AnimationKind::Transform(track) = group.animations()[0].kind() else {
        panic!("a transform animation");
    };
    let angles: Vec<(f32, f32)> = track
        .keyframes()
        .iter()
        .map(|keyframe| match keyframe.value()[..] {
            [_, TransformFunction::Rotate(angle), _] => (keyframe.offset().get(), angle),
            ref functions => panic!("{functions:?}"),
        })
        .collect();
    assert_eq!(angles, [(0.0, 30.0), (0.5, 90.0), (1.0, 30.0)]);
}
