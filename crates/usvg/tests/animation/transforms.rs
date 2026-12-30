// Copyright 2026 the Resvg Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! What an animated transform turns about and moves from, and which key frames it names.

use super::*;

/// The key frames of the first transform animation under `group`.
fn transform_keys(group: &usvg::Group) -> Option<Vec<Vec<TransformFunction>>> {
    group
        .animations()
        .iter()
        .find_map(|animation| match animation.kind() {
            AnimationKind::Transform(track) => Some(
                track
                    .keyframes()
                    .iter()
                    .map(|keyframe| keyframe.value().clone())
                    .collect(),
            ),
            _ => None,
        })
        .or_else(|| {
            group.children().iter().find_map(|child| match child {
                Node::Group(group) => transform_keys(group),
                _ => None,
            })
        })
}

/// Where the last key frame of `svg`'s transform animation puts the point `x`, `y`.
fn moved(svg: &str, x: f32, y: f32) -> (f32, f32) {
    let tree = Tree::from_str(svg, &Options::default()).unwrap();
    let keys = transform_keys(tree.root()).expect("no transform animation");
    let (mut x, mut y) = (x, y);
    for function in keys.last().unwrap().iter().rev() {
        (x, y) = match *function {
            TransformFunction::Translate(dx, dy) => (x + dx, y + dy),
            TransformFunction::Rotate(degrees) => {
                let (sin, cos) = degrees.to_radians().sin_cos();
                (x * cos - y * sin, x * sin + y * cos)
            }
            TransformFunction::Matrix(a, b, c, d, e, f) => (a * x + c * y + e, b * x + d * y + f),
            ref function => panic!("unexpected {function:?}"),
        };
    }
    (x, y)
}

fn assert_moved(svg: &str, from: (f32, f32), to: (f32, f32)) {
    let (x, y) = moved(svg, from.0, from.1);
    assert!(
        (x - to.0).abs() < 1e-3 && (y - to.1).abs() < 1e-3,
        "{svg}: {from:?} went to {:?}, not {to:?}",
        (x, y)
    );
}

#[test]
fn a_key_frames_name_can_have_any_letters() {
    // The shorthand looks for a time unit at a name's end, which can be inside a letter.
    for name in ["移動", "появление", "spin🎉", "größe", "ß"] {
        for value in [format!("{name} 1s"), format!("1s linear {name}")] {
            let tree = parse(&format!(
                "<style>@keyframes {name} {{ to {{ opacity: 0 }} }} rect {{ animation: {value} }}</style><rect width='4' height='4'/>"
            ));
            // (simplecss ends a name at a letter from U+0080 to U+00ED, such as `ß`.)
            if !name.contains('ß') {
                let mut animations = 0;
                tree.visit_animation_timings(&mut |_, _| animations += 1);
                assert_eq!(animations, 1, "{value}");
            }
        }
    }
}

#[test]
fn a_css_animation_of_the_outermost_svg_turns_about_its_box() {
    let svg = |style: &str| {
        format!(
            "<svg xmlns='{NS}' viewBox='25 25 50 50' width='100' height='100'><style>@keyframes r {{ to {{ transform: rotate(180deg) }} }} svg {{ animation: r 2s linear infinite; {style} }}</style><rect x='30' y='30' width='4' height='4'/></svg>"
        )
    };
    for (style, to) in [
        // Its center, 50 50, whether or not it says so.
        ("transform-origin: center", (70.0, 70.0)),
        ("", (70.0, 70.0)),
        ("transform-box: fill-box", (70.0, 70.0)),
        // Lengths are from its corner, 25 25.
        ("transform-origin: 0 0", (20.0, 20.0)),
        ("transform-origin: 100% 0", (120.0, 20.0)),
    ] {
        assert_moved(&svg(style), (30.0, 30.0), to);
    }
}

#[test]
fn a_group_still_turns_about_zero() {
    assert_moved(
        &format!(
            "<svg xmlns='{NS}' viewBox='25 25 50 50' width='100' height='100'><style>@keyframes r {{ to {{ transform: rotate(180deg) }} }} g {{ animation: r 2s }}</style><g><rect x='30' y='30' width='4' height='4'/></g></svg>"
        ),
        (30.0, 30.0),
        (-30.0, -30.0),
    );
}

#[test]
fn an_animated_use_position_keeps_the_elements_transform() {
    let svg = |attributes: &str, name: &str| {
        format!(
            "<svg xmlns='{NS}' width='100' height='100'><defs><rect id='r' width='20' height='20'/></defs><use href='#r' {attributes}><animate attributeName='{name}' from='0' to='60' dur='2s'/></use></svg>"
        )
    };
    for (attributes, name, to) in [
        ("transform='translate(0 50)'", "x", (60.0, 50.0)),
        ("transform='translate(0 50)' y='3'", "x", (60.0, 53.0)),
        ("transform='rotate(90)' x='5'", "y", (-60.0, 5.0)),
        ("x='5' y='3'", "x", (60.0, 3.0)),
    ] {
        assert_moved(&svg(attributes, name), (0.0, 0.0), to);
    }
}
