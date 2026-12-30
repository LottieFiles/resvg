// Copyright 2019 the Resvg Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use std::sync::Arc;

use tiny_skia_path::Path;

use super::timing::{parse_key_splines, parse_number, splines_in_range};
use crate::NormalizedF32;
use crate::parser::svgtree::{AId, EId, SvgNode};
use crate::tree::animation::{AnimationKind, CalcMode, Easing, MotionRotate, MotionTrack};

/// Parses an `<animateMotion>` element into a motion animation.
///
/// The path is the `d` of the `<path>` the first `<mpath>` child names, in the animated element's
/// user space, else the `path` attribute's, else the points of `values`/`from`/`to`/`by` joined by
/// lines.
pub(crate) fn parse_animate_motion(node: SvgNode) -> Option<(AnimationKind, Easing)> {
    let report = |code| crate::parser::animation::report::report(code, None);

    let mpath_target = node
        .children()
        .find(|child| child.tag_name() == Some(EId::Mpath))
        .and_then(|mpath| mpath.try_attribute::<SvgNode>(AId::Href))
        .filter(|target| target.tag_name() == Some(EId::Path));
    let path_data = match mpath_target {
        Some(target) => {
            let data = target.attribute::<&str>(AId::D);
            if data.is_none() {
                report(crate::AnimationWarningCode::InvalidMotionPath);
                return None;
            }
            data
        }
        None => node.attribute::<&str>(AId::Path),
    };
    let Some(path_data) = path_data else {
        return parse_motion_points(node);
    };

    let Some(path) = parse_motion_path(path_data) else {
        report(crate::AnimationWarningCode::InvalidMotionPath);
        return None;
    };

    let easing = parse_easing(node)?;

    let Ok(key_points) = parse_key_points(node) else {
        report(crate::AnimationWarningCode::InvalidMotionPath);
        return None;
    };

    // When `keyPoints` is present it must have exactly as many values as `keyTimes`.
    if let Some(points) = &key_points {
        let key_times_len = easing.key_times().map_or(0, |t| t.len());
        if points.len() != key_times_len {
            report(crate::AnimationWarningCode::InvalidMotionPath);
            return None;
        }
    }

    let track = MotionTrack::new(path, key_points, parse_rotate(node));
    Some((AnimationKind::Motion(track), easing))
}

/// A motion through the points of `values`, or from `from` (the element's place without one) to
/// `to` or by `by`: lines between them, each point reached at its key time.
fn parse_motion_points(node: SvgNode) -> Option<(AnimationKind, Easing)> {
    let report = |code| crate::parser::animation::report::report(code, None);
    let point = |aid| node.attribute::<&str>(aid).map(parse_point);

    let points = if let Some(values) = node.attribute::<&str>(AId::Values) {
        values
            .split(';')
            .filter(|value| !value.trim().is_empty())
            .map(parse_point)
            .collect::<Option<Vec<_>>>()
    } else {
        let from = point(AId::From).unwrap_or(Some((0.0, 0.0)));
        match (point(AId::To), point(AId::By)) {
            (Some(to), _) => from.zip(to).map(|(from, to)| vec![from, to]),
            (None, Some(by)) => from
                .zip(by)
                .map(|(from, by)| vec![from, (from.0 + by.0, from.1 + by.1)]),
            (None, None) => {
                report(crate::AnimationWarningCode::UnsupportedMotionForm);
                return None;
            }
        }
    };

    // How far along the path each point is.
    let mut lengths = vec![0.0f32];
    let mut builder = tiny_skia_path::PathBuilder::new();
    for (index, &(x, y)) in points.iter().flatten().enumerate() {
        if index == 0 {
            builder.move_to(x, y);
        } else {
            let (from_x, from_y) = points.as_ref()?[index - 1];
            lengths.push(lengths[index - 1] + (x - from_x).hypot(y - from_y));
            builder.line_to(x, y);
        }
    }
    let total = *lengths.last()?;
    let (true, Some(path)) = (total > 0.0 && total.is_finite(), builder.finish()) else {
        report(crate::AnimationWarningCode::InvalidMotionPath);
        return None;
    };

    let easing = super::timing::parse_easing(node, lengths.len())?;
    // A paced motion keeps one speed along the path whatever its points.
    let key_points = (!matches!(easing.calc_mode(), CalcMode::Paced)).then(|| {
        lengths
            .iter()
            .map(|length| NormalizedF32::new_clamped(length / total))
            .collect::<Vec<_>>()
    });
    let easing = match (&key_points, easing.key_times()) {
        (Some(points), None) => {
            let last = (points.len() - 1) as f32;
            let times = (0..points.len())
                .map(|index| NormalizedF32::new_clamped(index as f32 / last))
                .collect();
            Easing::new(
                easing.calc_mode(),
                Some(times),
                easing.key_splines().map(<[_]>::to_vec),
            )
        }
        _ => easing,
    };
    let track = MotionTrack::new(Arc::new(path), key_points, parse_rotate(node));
    Some((AnimationKind::Motion(track), easing))
}

/// Parses a coordinate pair, `x,y` or `x y`.
fn parse_point(value: &str) -> Option<(f32, f32)> {
    let mut numbers = value
        .split(|c: char| c == ',' || c.is_ascii_whitespace())
        .filter(|number| !number.is_empty())
        .map(parse_number);
    match (numbers.next(), numbers.next(), numbers.next()) {
        (Some(Some(x)), Some(Some(y)), None) => Some((x, y)),
        _ => None,
    }
}

/// Parses the `path` attribute into a `tiny_skia_path::Path`.
///
/// Returns `None` for a zero-length path, i.e. one without at least a `MoveTo`
/// and a single drawing segment.
fn parse_motion_path(data: &str) -> Option<Arc<Path>> {
    let mut builder = tiny_skia_path::PathBuilder::new();
    for segment in svgtypes::SimplifyingPathParser::from(data) {
        let Ok(segment) = segment else { break };

        match segment {
            svgtypes::SimplePathSegment::MoveTo { x, y } => {
                builder.move_to(x as f32, y as f32);
            }
            svgtypes::SimplePathSegment::LineTo { x, y } => {
                builder.line_to(x as f32, y as f32);
            }
            svgtypes::SimplePathSegment::Quadratic { x1, y1, x, y } => {
                builder.quad_to(x1 as f32, y1 as f32, x as f32, y as f32);
            }
            svgtypes::SimplePathSegment::CurveTo {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => {
                builder.cubic_to(
                    x1 as f32, y1 as f32, x2 as f32, y2 as f32, x as f32, y as f32,
                );
            }
            svgtypes::SimplePathSegment::ClosePath => {
                builder.close();
            }
        }
    }

    if builder.len() < 2 {
        return None;
    }

    builder.finish().map(Arc::new)
}

/// Parses the `rotate` attribute. Defaults to a fixed angle of zero.
fn parse_rotate(node: SvgNode) -> MotionRotate {
    match node.attribute::<&str>(AId::Rotate) {
        Some("auto") => MotionRotate::Auto,
        Some("auto-reverse") => MotionRotate::AutoReverse,
        Some(value) => MotionRotate::Angle(parse_number(value).unwrap_or(0.0)),
        None => MotionRotate::Angle(0.0),
    }
}

/// Parses the easing parameters, defaulting `calcMode` to `paced`. `None`, said, for a spline
/// motion whose key splines aren't numbers from 0 to 1, as `<animate>`'s: it's in error.
fn parse_easing(node: SvgNode) -> Option<Easing> {
    let calc_mode = parse_calc_mode(node);
    let key_splines = node
        .attribute::<&str>(AId::KeySplines)
        .map(|raw| (raw, parse_key_splines(raw).filter(|s| splines_in_range(s))));
    let key_splines = match key_splines {
        Some((raw, None)) if matches!(calc_mode, CalcMode::Spline) => {
            crate::parser::animation::report::report(
                crate::AnimationWarningCode::InvalidTiming,
                Some(raw),
            );
            return None;
        }
        Some((_, splines)) => splines,
        None => None,
    };
    Some(Easing::new(calc_mode, parse_key_times(node), key_splines))
}

/// Parses `calcMode`, which defaults to `paced` for motion animations.
fn parse_calc_mode(node: SvgNode) -> CalcMode {
    match node.attribute::<&str>(AId::CalcMode) {
        Some("discrete") => CalcMode::Discrete,
        Some("linear") => CalcMode::Linear,
        Some("spline") => CalcMode::Spline,
        _ => CalcMode::Paced,
    }
}

/// Parses `keyPoints` into normalized offsets.
///
/// `Ok(None)` means the attribute is absent; `Err(())` means it is present but
/// malformed or contains an out-of-range value.
fn parse_key_points(node: SvgNode) -> Result<Option<Vec<NormalizedF32>>, ()> {
    let Some(value) = node.attribute::<&str>(AId::KeyPoints) else {
        return Ok(None);
    };

    let mut points = Vec::new();
    for part in value.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }

        let number = part.parse::<f32>().map_err(|_| ())?;
        points.push(NormalizedF32::new(number).ok_or(())?);
    }

    if points.is_empty() {
        return Err(());
    }

    Ok(Some(points))
}

/// Parses `keyTimes` into normalized offsets, ignoring malformed input.
fn parse_key_times(node: SvgNode) -> Option<Vec<NormalizedF32>> {
    let value = node.attribute::<&str>(AId::KeyTimes)?;

    let mut times = Vec::new();
    for part in value.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }

        times.push(NormalizedF32::new(part.parse::<f32>().ok()?)?);
    }

    (!times.is_empty()).then_some(times)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::svgtree::Document;

    fn with_motion<R>(svg: &str, f: impl FnOnce(SvgNode) -> R) -> R {
        let xml = roxmltree::Document::parse(svg).unwrap();
        let doc = Document::parse_tree(&xml, None).unwrap();
        let node = doc
            .root_element()
            .first_element_child()
            .unwrap()
            .first_element_child()
            .unwrap();
        assert_eq!(node.tag_name(), Some(EId::AnimateMotion));
        f(node)
    }

    const NS: &str = "http://www.w3.org/2000/svg";

    #[test]
    fn path_form_with_key_points() {
        let svg = format!(
            "<svg xmlns='{NS}'><rect>\
             <animateMotion path='M0 0 L10 10' keyPoints='0;1' keyTimes='0;1'/>\
             </rect></svg>"
        );
        with_motion(&svg, |node| {
            let (kind, _) = parse_animate_motion(node).unwrap();
            match kind {
                AnimationKind::Motion(track) => {
                    assert_eq!(track.key_points().unwrap().len(), 2);
                    assert!(track.path().len() >= 2);
                }
                _ => panic!("expected a motion animation"),
            }
        });
    }

    /// The path's points and key points of the first motion in `svg`.
    fn motion(svg: &str) -> Option<(Vec<(f32, f32)>, Option<Vec<f32>>)> {
        with_motion(svg, |node| {
            let (AnimationKind::Motion(track), _) = parse_animate_motion(node)? else {
                panic!("expected a motion animation");
            };
            Some((
                track.path().points().iter().map(|p| (p.x, p.y)).collect(),
                track
                    .key_points()
                    .map(|points| points.iter().map(|point| point.get()).collect()),
            ))
        })
    }

    #[test]
    fn mpath_child_overrides_the_path_attribute_and_values() {
        let path = Some((vec![(1.0, 2.0), (3.0, 4.0)], None));
        for (attributes, mpath) in [
            ("path='M9 9 L8 8'", "xlink:href='#p'"),
            ("path='M9 9 L8 8'", "href='#p'"),
            ("values='9,9;8,8'", "href='#p'"),
            ("", "href='#late'"),
        ] {
            let svg = format!(
                "<svg xmlns='{NS}' xmlns:xlink='http://www.w3.org/1999/xlink'><rect>\
                 <animateMotion {attributes} dur='1s'><mpath {mpath}/></animateMotion>\
                 </rect><path id='p' d='M1 2 L3 4'/><path id='late' d='M1 2 L3 4'/></svg>"
            );
            assert_eq!(motion(&svg), path, "{attributes} {mpath}");
        }
    }

    #[test]
    fn mpath_ignores_the_transform_of_the_path_it_names() {
        let svg = format!(
            "<svg xmlns='{NS}'><rect>\
             <animateMotion dur='1s'><mpath href='#p'/></animateMotion>\
             </rect><g transform='translate(5 5)'>\
             <path id='p' d='M1 2 L3 4' transform='scale(2)'/></g></svg>"
        );
        assert_eq!(motion(&svg), Some((vec![(1.0, 2.0), (3.0, 4.0)], None)));
    }

    #[test]
    fn mpath_without_a_path_to_name_leaves_the_motion_to_the_attributes() {
        let attribute_path = Some((vec![(9.0, 9.0), (8.0, 8.0)], None));
        for (mpath, expected) in [
            ("href='#missing'", attribute_path.clone()),
            ("href='#c'", attribute_path.clone()),
            ("", attribute_path),
        ] {
            let svg = format!(
                "<svg xmlns='{NS}'><rect>\
                 <animateMotion path='M9 9 L8 8' dur='1s'><mpath {mpath}/></animateMotion>\
                 </rect><circle id='c' r='5'/></svg>"
            );
            assert_eq!(motion(&svg), expected, "{mpath}");
        }

        let alone = format!(
            "<svg xmlns='{NS}'><rect><animateMotion dur='1s'><mpath href='#missing'/></animateMotion></rect></svg>"
        );
        assert_eq!(motion(&alone), None);
    }

    #[test]
    fn only_the_first_mpath_names_the_path() {
        let svg = format!(
            "<svg xmlns='{NS}'><rect>\
             <animateMotion path='M9 9 L8 8' dur='1s'>\
             <mpath href='#missing'/><mpath href='#p'/></animateMotion>\
             </rect><path id='p' d='M1 2 L3 4'/></svg>"
        );
        assert_eq!(motion(&svg), Some((vec![(9.0, 9.0), (8.0, 8.0)], None)));
    }

    #[test]
    fn mpath_without_d_is_invalid() {
        let svg = format!(
            "<svg xmlns='{NS}'><rect>\
             <animateMotion path='M9 9 L8 8' dur='1s'><mpath href='#p'/></animateMotion>\
             </rect><path id='p'/></svg>"
        );
        assert_eq!(motion(&svg), None);
    }

    #[test]
    fn mpath_motion_takes_key_points_and_rotate() {
        let svg = format!(
            "<svg xmlns='{NS}'><rect>\
             <animateMotion dur='1s' keyPoints='1;0' keyTimes='0;1' calcMode='linear' \
             rotate='auto-reverse'><mpath href='#p'/></animateMotion>\
             </rect><path id='p' d='M0 0 L10 0'/></svg>"
        );
        with_motion(&svg, |node| {
            let (AnimationKind::Motion(track), _) = parse_animate_motion(node).unwrap() else {
                panic!("expected a motion animation");
            };
            let key_points: Vec<f32> = track
                .key_points()
                .unwrap()
                .iter()
                .map(|point| point.get())
                .collect();
            assert_eq!(key_points, [1.0, 0.0]);
            assert!(matches!(track.rotate(), MotionRotate::AutoReverse));
        });
    }

    #[test]
    fn points_are_joined_by_lines_and_reached_at_their_key_times() {
        let start = (0.0, 0.0);
        for (attributes, points, key_points) in [
            (
                "values='0,0;30 0;30,10' calcMode='linear'",
                vec![start, (30.0, 0.0), (30.0, 10.0)],
                Some(vec![0.0, 0.75, 1.0]),
            ),
            (
                "values='0,0;30 0;30,10'",
                vec![start, (30.0, 0.0), (30.0, 10.0)],
                None,
            ),
            ("from='1,1' to='4,5'", vec![(1.0, 1.0), (4.0, 5.0)], None),
            ("from='1,1' by='3,4'", vec![(1.0, 1.0), (4.0, 5.0)], None),
            ("to='3,4'", vec![start, (3.0, 4.0)], None),
        ] {
            let svg = format!(
                "<svg xmlns='{NS}'><rect><animateMotion {attributes} dur='1s'/></rect></svg>"
            );
            assert_eq!(motion(&svg), Some((points, key_points)), "{attributes}");
        }
    }

    #[test]
    fn a_motion_without_a_path_or_two_places_is_invalid() {
        for attributes in ["", "from='1,1'", "values='1,1;x'", "values='5,5;5,5'"] {
            let svg = format!(
                "<svg xmlns='{NS}'><rect><animateMotion {attributes} dur='1s'/></rect></svg>"
            );
            assert_eq!(motion(&svg), None, "{attributes}");
        }
    }

    #[test]
    fn zero_length_path_is_invalid() {
        let svg = format!("<svg xmlns='{NS}'><rect><animateMotion path='M10 10'/></rect></svg>");
        with_motion(&svg, |node| {
            assert!(parse_animate_motion(node).is_none());
        });
    }

    #[test]
    fn key_points_count_mismatch_is_invalid() {
        let svg = format!(
            "<svg xmlns='{NS}'><rect>\
             <animateMotion path='M0 0 L10 10' keyPoints='0;0.5;1' keyTimes='0;1'/>\
             </rect></svg>"
        );
        with_motion(&svg, |node| {
            assert!(parse_animate_motion(node).is_none());
        });
    }

    #[test]
    fn rotate_auto() {
        let svg = format!(
            "<svg xmlns='{NS}'><rect>\
             <animateMotion path='M0 0 L10 10' rotate='auto'/>\
             </rect></svg>"
        );
        with_motion(&svg, |node| {
            let (kind, _) = parse_animate_motion(node).unwrap();
            match kind {
                AnimationKind::Motion(track) => match track.rotate() {
                    MotionRotate::Auto => {}
                    other => panic!("expected auto, got {other:?}"),
                },
                _ => panic!("expected a motion animation"),
            }
        });
    }

    #[test]
    fn rotate_angle() {
        let svg = format!(
            "<svg xmlns='{NS}'><rect>\
             <animateMotion path='M0 0 L10 10' rotate='90'/>\
             </rect></svg>"
        );
        with_motion(&svg, |node| {
            let (kind, _) = parse_animate_motion(node).unwrap();
            match kind {
                AnimationKind::Motion(track) => match track.rotate() {
                    MotionRotate::Angle(a) => assert_eq!(a, 90.0),
                    other => panic!("expected an angle, got {other:?}"),
                },
                _ => panic!("expected a motion animation"),
            }
        });
    }

    #[test]
    fn default_calc_mode_is_paced() {
        let svg =
            format!("<svg xmlns='{NS}'><rect><animateMotion path='M0 0 L10 10'/></rect></svg>");
        with_motion(&svg, |node| {
            let (_, easing) = parse_animate_motion(node).unwrap();
            match easing.calc_mode() {
                CalcMode::Paced => {}
                other => panic!("expected paced, got {other:?}"),
            }
        });
    }

    #[test]
    fn spline_calc_mode_parses_key_splines() {
        let svg = format!(
            "<svg xmlns='{NS}'><rect>\
             <animateMotion path='M0 0 L10 10' calcMode='spline' \
             keyTimes='0;1' keySplines='0 0 1 1'/>\
             </rect></svg>"
        );
        with_motion(&svg, |node| {
            let (_, easing) = parse_animate_motion(node).unwrap();
            match easing.calc_mode() {
                CalcMode::Spline => {}
                other => panic!("expected spline, got {other:?}"),
            }
            assert_eq!(easing.key_splines().unwrap().len(), 1);
        });
    }
}
