// Copyright 2026 the Resvg Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use std::sync::Arc;

use svgtypes::Length;

use super::super::css;
use super::super::timing::Animations;
use super::parsing::parse_animation;
use super::warnings::has_remote_text_animation;
use crate::parser::converter;
use crate::parser::svgtree::{AId, EId, NodeId, SvgNode};
use crate::tree::animation::{
    Additive, Animation, AnimationKind, Track, TransformFunction, ViewBoxAnimation,
};

pub(crate) fn collect_node_animations(
    node: SvgNode,
    state: &converter::State,
    cache: &mut converter::Cache,
) -> Vec<Arc<Animation>> {
    if has_remote_text_animation(state.all_animations) {
        crate::parser::animation::report::report(crate::AnimationWarningCode::TextAnimation, None);
    }
    crate::parser::animation::report::on_element(node, || {
        let mut animations = super::collect_animations(node, state.all_animations, state, cache);
        animations.extend(css::build_css_animations(node, node.document(), state));
        animations
    })
}

pub(crate) fn collect_animations(
    node: SvgNode,
    all_animations: &Animations,
    state: &converter::State,
    cache: &mut converter::Cache,
) -> Vec<Arc<Animation>> {
    animation_nodes(node, all_animations)
        .into_iter()
        .filter_map(|animation| {
            crate::parser::animation::report::or_report(
                crate::AnimationWarningCode::IncompleteAnimation,
                animation.attribute::<&str>(AId::AttributeName),
                || parse_animation(node, animation, all_animations, state, cache),
            )
        })
        .collect()
}

pub(crate) fn wrapper_animations(
    node: SvgNode,
    state: &converter::State,
    cache: &mut converter::Cache,
) -> Vec<Arc<Animation>> {
    let group_target = matches!(node.tag_name(), Some(EId::G | EId::Svg | EId::Use));
    let mut animations = collect_node_animations(node, state, cache);
    animations.retain(|animation| {
        !matches!(animation.kind(), AnimationKind::Visibility(_))
            && (group_target || is_wrapper_kind(animation.kind()))
    });
    if node.tag_name() == Some(EId::Text) {
        animations.extend(visibility_animations(node, state, cache));
    }
    animations
}

/// The animations of the `visibility` that shows `node`: its own, or those it inherits from the
/// nearest ancestor that animates or sets one. A group's own hides nothing by itself, as a
/// descendant can set another.
pub(crate) fn visibility_animations(
    node: SvgNode,
    state: &converter::State,
    cache: &mut converter::Cache,
) -> Vec<Arc<Animation>> {
    for ancestor in node.ancestors() {
        if !cache.visibility.contains_key(&ancestor.id()) {
            let mut own = collect_node_animations(ancestor, state, cache);
            own.retain(|animation| matches!(animation.kind(), AnimationKind::Visibility(_)));
            cache.visibility.insert(ancestor.id(), own);
        }
        let own = &cache.visibility[&ancestor.id()];
        if !own.is_empty() || ancestor.has_attribute(AId::Visibility) {
            return own.clone();
        }
    }
    Vec::new()
}

pub(crate) fn renderable_animations(
    node: SvgNode,
    state: &converter::State,
    cache: &mut converter::Cache,
) -> Vec<Arc<Animation>> {
    let mut animations = collect_node_animations(node, state, cache);
    animations.retain(|animation| {
        !is_wrapper_kind(animation.kind())
            && !is_image_geometry_kind(animation.kind())
            && !matches!(animation.kind(), AnimationKind::Visibility(_))
    });
    animations.extend(visibility_animations(node, state, cache));
    animations
}

pub(crate) fn image_root_animations(
    node: SvgNode,
    state: &converter::State,
    cache: &mut converter::Cache,
) -> Vec<Arc<Animation>> {
    collect_node_animations(node, state, cache)
        .into_iter()
        .filter(|animation| is_image_geometry_kind(animation.kind()))
        .collect()
}

pub(crate) fn collect_view_box_animation(
    node: SvgNode,
    state: &converter::State,
    cache: &mut converter::Cache,
) -> Option<ViewBoxAnimation> {
    let static_aspect: svgtypes::AspectRatio =
        node.attribute(AId::PreserveAspectRatio).unwrap_or_default();
    let mut result = None;
    for animation in collect_node_animations(node, state, cache) {
        let AnimationKind::ViewBox(track) = animation.kind() else {
            continue;
        };
        if result.is_some() || matches!(animation.additive(), Additive::Sum) {
            crate::parser::animation::report::on_element(node, || {
                crate::parser::animation::report::report(
                    crate::AnimationWarningCode::ExtraViewBoxAnimation,
                    None,
                )
            });
            continue;
        }
        result = Some(ViewBoxAnimation::new(
            track.clone(),
            static_aspect,
            animation.timing().clone(),
            animation.easing().clone(),
        ));
    }
    result
}

pub(crate) fn synthesized_path(
    node: SvgNode,
    state: &converter::State,
    cache: &mut converter::Cache,
) -> Option<Arc<tiny_skia_path::Path>> {
    collect_node_animations(node, state, cache)
        .into_iter()
        .find_map(|animation| match animation.kind() {
            AnimationKind::Path(track) => track
                .keyframes()
                .iter()
                .find(|keyframe| keyframe.renderable())
                .map(|keyframe| keyframe.path.clone()),
            _ => None,
        })
}

pub(super) fn animation_nodes<'a, 'input: 'a>(
    node: SvgNode<'a, 'input>,
    all_animations: &[(NodeId, SvgNode<'a, 'input>)],
) -> Vec<SvgNode<'a, 'input>> {
    let mut nodes = node
        .children()
        .filter(|child| {
            child.tag_name().is_some_and(|tag| tag.is_animation())
                && !child.has_attribute(AId::Href)
        })
        .collect::<Vec<_>>();
    nodes.extend(all_animations.iter().filter_map(|(_, animation)| {
        animation
            .try_attribute::<SvgNode>(AId::Href)
            .filter(|target| *target == node)
            .map(|_| *animation)
    }));
    nodes
}

pub(super) fn map_target_kind(
    target: SvgNode,
    attribute_name: &str,
    kind: AnimationKind,
    state: &converter::State,
) -> AnimationKind {
    if target.tag_name() == Some(EId::Use) {
        if let AnimationKind::Geometry(track) = kind {
            let static_x = target.convert_user_length(AId::X, state, Length::zero());
            let static_y = target.convert_user_length(AId::Y, state, Length::zero());
            // (A `symbol`'s content already carries the element's own transform.)
            let own =
                if target.first_child().and_then(|child| child.tag_name()) == Some(EId::Symbol) {
                    crate::Transform::default()
                } else {
                    target.resolve_element_transform(state)
                };
            let keyframes = track
                .keyframes()
                .iter()
                .map(|keyframe| {
                    let (x, y) = match attribute_name {
                        "x" => (*keyframe.value(), static_y),
                        "y" => (static_x, *keyframe.value()),
                        _ => (*keyframe.value(), 0.0),
                    };
                    crate::Keyframe::new(
                        keyframe.offset(),
                        vec![
                            TransformFunction::Matrix(
                                own.sx, own.ky, own.kx, own.sy, own.tx, own.ty,
                            ),
                            TransformFunction::Translate(x, y),
                        ],
                        keyframe.timing_function().cloned(),
                    )
                })
                .collect::<Vec<_>>();
            return AnimationKind::Transform(Track::new(keyframes));
        }
    }
    kind
}

fn is_wrapper_kind(kind: &AnimationKind) -> bool {
    matches!(
        kind,
        AnimationKind::Transform(_) | AnimationKind::Motion(_) | AnimationKind::Opacity(_)
    )
}

fn is_image_geometry_kind(kind: &AnimationKind) -> bool {
    matches!(
        kind,
        AnimationKind::ImageX(_)
            | AnimationKind::ImageY(_)
            | AnimationKind::ImageWidth(_)
            | AnimationKind::ImageHeight(_)
    )
}
