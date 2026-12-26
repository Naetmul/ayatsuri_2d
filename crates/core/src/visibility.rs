//! Non-destructive visibility keys. Each new key gets a whole copy of the
//! existing grid. A mask uses texture coverage even at zero drawable opacity,
//! so a terminal key can also take the geometry down to a single point.
mod parent;
use crate::blend::{key_segment, key_tolerances};
use crate::edit::{self, Target};
use ayatsuri_format::model::{
    AlphaBlend, ArtMesh, Binding, BindingAxis, Blend, ColorBlend, DeformerKind, Model, flags,
};
pub use parent::{insert_opacity_parent, is_opacity_parent};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Options {
    /// By default the parameter minimum keeps the artwork visible.
    pub show_at_max: bool,
    /// Keep the original geometry through this key (in parameter units).
    /// Only the interval from this key to the hidden endpoint shrinks it.
    pub collapse_from: Option<f32>,
    /// Fade compatible additive effects that include selected mask sources.
    pub fade_additive: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Empty,
    Parameter,
    Bound,
    Unsupported,
    UnsupportedRig,
    Overlap,
    InvalidKey,
    Precision,
    TooLarge,
    UnsupportedMask,
}

/// How an extra linear axis affects the old keyforms, including sampled ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    Copy,
    Fade { show_at_max: bool, collapse: bool },
}

impl Layer {
    /// Scalar opacity and whether to collapse this slice. Compute the weight
    /// from the key itself, not its index: intermediate keys need not be even.
    pub fn slice(self, axis: &BindingAxis, index: usize) -> (f32, bool) {
        let Self::Fade { show_at_max, collapse } = self else { return (1., false) };
        let (Some(&first), Some(&last), Some(&key)) =
            (axis.keys.first(), axis.keys.last(), axis.keys.get(index))
        else {
            return (1., false);
        };
        if last <= first {
            return (1., false);
        }
        let t = (key - first) / (last - first);
        let gain = if show_at_max { t } else { 1. - t };
        (gain, collapse && index == if show_at_max { 0 } else { axis.keys.len() - 1 })
    }
}

/// Collapse one keyform about the arithmetic mean of its own control points.
/// Accumulate in f64 so even large finite f32 coordinates can be averaged
/// before rounding the anchor once for all points in this form.
pub fn pin(points: &mut [f32]) {
    let (pairs, tail) = points.as_chunks_mut::<2>();
    if pairs.is_empty() || !tail.is_empty() {
        return;
    }
    let (mut x, mut y) = (0., 0.);
    for &[px, py] in pairs.iter() {
        x += f64::from(px);
        y += f64::from(py);
    }
    let n = pairs.len() as f64;
    pairs.fill([(x / n) as f32, (y / n) as f32]);
}

fn target_info(m: &Model, t: Target) -> Option<(&Binding, Option<u32>, bool)> {
    match t {
        Target::ArtMesh(i) => {
            let a = m.art_meshes.get(i)?;
            Some((&a.binding, a.parent_deformer, a.skin.is_none() && a.blend_shapes.is_empty()))
        }
        Target::Deformer(i) => {
            let d = m.deformers.get(i)?;
            let can_pin = match d.kind {
                DeformerKind::Warp(_) => d.blend_shapes.is_empty(),
                DeformerKind::Rotation(_) => false,
                _ => return None,
            };
            Some((&d.binding, d.parent_deformer, can_pin))
        }
        _ => None,
    }
}

fn room(binding: &Binding, count: usize) -> bool {
    // The project reader caps both authored and extended grids at 65536.
    binding
        .axes
        .iter()
        .try_fold(count, |n, a| {
            let k = a.keys.len();
            let extra = binding.curve(a.parameter).map_or(0, |c| usize::from(c.points()));
            n.checked_mul(k.checked_add(k.checked_sub(1)?.checked_mul(extra)?)?)
        })
        .is_some_and(|n| n <= 65536)
}

fn check_axis(m: &Model, target: Target, axis: &BindingAxis, mode: Layer) -> Result<(), Error> {
    let p = m.parameters.get(axis.parameter as usize).ok_or(Error::Parameter)?;
    if p.blend_shape
        || !p.min.is_finite()
        || !p.max.is_finite()
        || p.min >= p.max
        || !(p.max - p.min).is_finite()
        || (mode != Layer::Copy && p.repeat)
    {
        return Err(Error::Parameter);
    }
    let keys = &axis.keys;
    if keys.is_empty()
        || keys.iter().any(|v| !v.is_finite() || !(p.min..=p.max).contains(v))
        || keys.iter().zip(keys.iter().skip(1)).any(|(a, b)| b - a < 1e-5)
        || (mode != Layer::Copy && (keys.first() != Some(&p.min) || keys.last() != Some(&p.max)))
    {
        return Err(Error::InvalidKey);
    }
    if mode != Layer::Copy {
        let (snap, interp) = key_tolerances(p.decimals);
        if keys.iter().zip(keys.iter().skip(1)).any(|(a, b)| b - a < interp)
            || keys.iter().enumerate().any(|(i, &v)| {
                let s = key_segment(v, keys, snap, interp);
                s.outside || s.index != i || s.weight != 0.
            })
        {
            return Err(Error::Precision);
        }
    }
    let (b, _, can_pin) = target_info(m, target).ok_or(Error::Unsupported)?;
    if b.axes.iter().any(|a| a.parameter == axis.parameter) {
        return Err(Error::Bound);
    }
    if matches!(mode, Layer::Fade { collapse: true, .. }) && (!can_pin || keys.len() < 3) {
        return Err(if parent::needs_parent(m, target) {
            Error::UnsupportedRig
        } else {
            Error::Unsupported
        });
    }
    if mode != Layer::Copy && parent::needs_parent(m, target) {
        return parent::check_parent(m, target, axis.parameter);
    }
    if !room(b, keys.len()) {
        return Err(Error::TooLarge);
    }
    Ok(())
}

/// Add one axis without resampling a pre-existing axis. Also used by the
/// project writer to check that the proposed edit is exactly reproducible.
pub fn extend(m: &mut Model, t: Target, axis: &BindingAxis, layer: Layer) -> Result<(), Error> {
    check_axis(m, t, axis, layer)?;
    if layer != Layer::Copy && parent::needs_parent(m, t) {
        return Err(Error::Unsupported);
    }
    if !edit::add_keys(m, t, axis.parameter as usize, &axis.keys) {
        return Err(Error::Bound);
    }
    if layer == Layer::Copy {
        return Ok(());
    }
    let (opacity, positions) = match t {
        Target::ArtMesh(i) => {
            let a = m.art_meshes.get_mut(i).ok_or(Error::Unsupported)?;
            (&mut a.opacities, Some(&mut a.positions))
        }
        Target::Deformer(i) => match &mut m.deformers.get_mut(i).ok_or(Error::Unsupported)?.kind {
            DeformerKind::Warp(w) => (&mut w.opacities, Some(&mut w.positions)),
            DeformerKind::Rotation(r) => (&mut r.opacities, None),
            _ => return Err(Error::Unsupported),
        },
        _ => return Err(Error::Unsupported),
    };
    apply_layer(opacity, positions.map(Vec::as_mut_slice), axis, layer);
    Ok(())
}

/// Apply the same opacity and geometry to authored or sampled, tiled forms.
pub fn apply_layer(
    opacity: &mut [f32],
    positions: Option<&mut [f32]>,
    axis: &BindingAxis,
    layer: Layer,
) {
    let n = opacity.len() / axis.keys.len().max(1);
    let mut positions = positions;
    let width = positions.as_ref().map_or(0, |p| p.len() / opacity.len().max(1));
    for (i, slab) in opacity.chunks_exact_mut(n.max(1)).enumerate() {
        let (gain, collapse) = layer.slice(axis, i);
        for value in slab {
            *value *= gain;
        }
        if collapse
            && let Some(points) =
                positions.as_mut().and_then(|p| p.get_mut(i * n * width..(i + 1) * n * width))
        {
            for form in points.chunks_exact_mut(width.max(1)) {
                pin(form);
            }
        }
    }
}

fn additive(a: &ArtMesh) -> bool {
    Blend::of(a.blend, a.flags)
        == Blend { color: ColorBlend::AddCompatible, alpha: AlphaBlend::Over }
}

fn safe_mask(a: &ArtMesh) -> bool {
    a.flags & flags::INVERTED_MASK == 0
        && !a.clip_inherit
        && a.clip_group.is_none()
        && a.skin.is_none()
        && a.blend_shapes.is_empty()
}

/// An adjacent pair produced by a shared additive mask fade. Recognise only
/// complementary sheets, with identical artwork and an ordered mask subset.
/// Returning the original also lets reference export reuse its UVs.
pub fn mask_source(model: &Model, copy: usize) -> Option<usize> {
    let a = model.art_meshes.get(copy)?;
    let b = model.art_meshes.get(copy.checked_add(1)?)?;
    if a.masks.is_empty()
        || a.masks.len() >= b.masks.len()
        || !additive(a)
        || !safe_mask(a)
        || a.flags != b.flags
        || a.blend != b.blend
        || !safe_mask(b)
        || a.parent_part != b.parent_part
        || a.parent_deformer != b.parent_deformer
        || a.vertex_count != b.vertex_count
        || a.texture != b.texture
        || a.indices != b.indices
        || a.uvs != b.uvs
        || a.positions != b.positions
        || a.draw_orders != b.draw_orders
        || a.multiply != b.multiply
        || a.screen != b.screen
        || a.binding != b.binding
        || a.enabled != b.enabled
        || a.visible != b.visible
        || !b.masks.iter().filter(|x| a.masks.contains(x)).eq(a.masks.iter())
    {
        return None;
    }
    let axis = a.binding.axes.last()?;
    let size = a.binding.keyform_count();
    if axis.keys.len() < 2 || a.opacities.len() != size || b.opacities.len() != size {
        return None;
    }
    let n = size / axis.keys.len();
    for high in [false, true] {
        let gain = Layer::Fade { show_at_max: high, collapse: false };
        let anchor = if high { size - n } else { 0 };
        let inverse = Layer::Fade { show_at_max: !high, collapse: false };
        if n > 0
            && a.opacities.iter().zip(&b.opacities).enumerate().all(|(i, (&copy, &source))| {
                let Some(&original) = b.opacities.get(anchor + i % n) else { return false };
                source == original * gain.slice(axis, i / n).0
                    && copy == original * inverse.slice(axis, i / n).0
            })
        {
            return Some(copy + 1);
        }
    }
    None
}

/// Information for a preview and for the editor's undoable command.
#[derive(Debug, Default, PartialEq)]
pub struct Changes {
    /// The key actually used, in parameter units, including precision adjustments.
    pub collapse_from: Option<f32>,
    pub opacity_parents: usize,
    pub meshes: usize,
    pub effects: Vec<usize>,
    pub split: Vec<usize>,
}

struct Plan {
    changes: Changes,
    axis: BindingAxis,
    layer: Layer,
    affected: Vec<bool>,
}

fn plan(m: &Model, targets: &[Target], parameter: usize, options: Options) -> Result<Plan, Error> {
    if targets.is_empty() {
        return Err(Error::Empty);
    }
    let p = m.parameters.get(parameter).ok_or(Error::Parameter)?;
    let mut keys = vec![p.min];
    if let Some(v) = options.collapse_from {
        if !(p.min < v && v < p.max && v.is_finite()) {
            return Err(Error::InvalidKey);
        }
        // A key inside the endpoint's snap region can win even *at* the
        // endpoint. Leave a full step on either side of the snap region.
        // Never alter the parameter's precision or any pre-existing keys.
        // Round to f32 only once, so a reverse fade at two decimals shows
        // 0.02 in the preview and stores the same value as a typed 0.02.
        let margin = (2. / 10f64.powi(p.decimals.clamp(0, 10))).max(2e-5);
        let lo = (f64::from(p.min) + margin) as f32;
        let hi = (f64::from(p.max) - margin) as f32;
        if lo > hi || lo <= p.min || hi >= p.max {
            return Err(Error::Precision);
        }
        keys.push(v.clamp(lo, hi));
    }
    keys.push(p.max);
    let axis = BindingAxis { parameter: parameter as u32, keys };
    let layer =
        Layer::Fade { show_at_max: options.show_at_max, collapse: options.collapse_from.is_some() };
    let below = |parent: Option<u32>| {
        parent.is_some_and(|d| {
            targets
                .iter()
                .any(|&t| matches!(t,Target::Deformer(j) if edit::deformer_under(m,d as usize,j)))
        })
    };
    for (k, &target) in targets.iter().enumerate() {
        check_axis(m, target, &axis, layer)?;
        if targets.iter().take(k).any(|&t| t == target)
            || below(target_info(m, target).ok_or(Error::Unsupported)?.1)
        {
            return Err(Error::Overlap);
        }
    }
    let affected: Vec<bool> = m
        .art_meshes
        .iter()
        .enumerate()
        .map(|(i, a)| targets.contains(&Target::ArtMesh(i)) || below(a.parent_deformer))
        .collect();
    let mut changes = Changes {
        collapse_from: options.collapse_from.and_then(|_| axis.keys.get(1).copied()),
        opacity_parents: targets.iter().filter(|&&t| parent::needs_parent(m, t)).count(),
        meshes: affected.iter().filter(|v| **v).count(),
        ..Changes::default()
    };
    if options.fade_additive {
        for (i, a) in m.art_meshes.iter().enumerate() {
            if !additive(a) || affected.get(i) == Some(&true) {
                continue;
            }
            let n = a.masks.iter().filter(|&&j| affected.get(j as usize) == Some(&true)).count();
            if n == 0 {
                continue;
            }
            if !safe_mask(a)
                || a.masks.iter().any(|&j| j as usize >= affected.len())
                || m.glues.iter().any(|g| g.art_mesh_a as usize == i || g.art_mesh_b as usize == i)
                || m.art_paths.iter().any(|path| path.mesh == a.id)
            {
                return Err(Error::UnsupportedMask);
            }
            check_axis(
                m,
                Target::ArtMesh(i),
                &axis,
                Layer::Fade { show_at_max: options.show_at_max, collapse: false },
            )?;
            changes.effects.push(i);
            if n < a.masks.len() {
                changes.split.push(i);
            }
        }
    }
    Ok(Plan { changes, axis, layer, affected })
}

pub fn preview(
    m: &Model,
    targets: &[Target],
    parameter: usize,
    options: Options,
) -> Result<Changes, Error> {
    Ok(plan(m, targets, parameter, options)?.changes)
}

/// Insert a copy immediately below the source, including when equal draw
/// orders are resolved by mesh index. Existing masks and glue follow by ID.
pub fn insert_mask_copy(m: &mut Model, source: usize, copy: ArtMesh) -> Result<(), Error> {
    let id = m.art_meshes.get(source).ok_or(Error::Unsupported)?.id.clone();
    let end = edit::insert_art_mesh(m, copy, None, Some(&id));
    let mut order: Vec<usize> = (0..end).collect();
    order.insert(source, end);
    crate::palette::reorder_meshes(m, &order);
    Ok(())
}

/// One atomic operation. Indices in the result refer to the pre-edit model.
/// Existing axes, colours and per-key opacity variation remain intact.
pub fn bind(
    m: &mut Model,
    targets: &[Target],
    parameter: usize,
    options: Options,
) -> Result<Changes, Error> {
    let Plan { changes, axis, layer, affected } = plan(m, targets, parameter, options)?;
    let mut copies = vec![];
    let mut parents = vec![];
    for &t in targets {
        if parent::needs_parent(m, t) {
            parents.push(t);
        } else {
            extend(m, t, &axis, layer)?;
        }
    }
    // Deformer insertions renumber later deformers. Work backwards so that
    // the remaining targets are still at their original indices.
    parents.sort_by_key(|t| {
        std::cmp::Reverse(match t {
            Target::Deformer(i) => *i,
            _ => usize::MAX,
        })
    });
    for t in parents {
        let id = parent::free_id(m);
        insert_opacity_parent(m, t, &axis, options.show_at_max, id)?;
    }
    for &i in &changes.effects {
        if changes.split.contains(&i) {
            let copy = m.art_meshes.get(i).ok_or(Error::Unsupported)?.clone();
            let retained: Vec<usize> = copy
                .masks
                .iter()
                .enumerate()
                .filter_map(|(k, &j)| (affected.get(j as usize) == Some(&false)).then_some(k))
                .collect();
            copies.push((i, copy, retained));
        }
        extend(
            m,
            Target::ArtMesh(i),
            &axis,
            Layer::Fade { show_at_max: options.show_at_max, collapse: false },
        )?;
    }
    // Later slots first. Inserting at a higher index can still remap masks
    // on a lower-index mesh, so take the live indices before each insertion.
    for (i, mut copy, retained) in copies.into_iter().rev() {
        let original = m.art_meshes.get(i).ok_or(Error::Unsupported)?;
        copy.masks = retained.iter().filter_map(|&k| original.masks.get(k).copied()).collect();
        copy.id = edit::free_mesh_id(m);
        insert_mask_copy(m, i, copy)?;
        extend(
            m,
            Target::ArtMesh(i),
            &axis,
            Layer::Fade { show_at_max: !options.show_at_max, collapse: false },
        )?;
    }
    Ok(changes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapse_uses_each_forms_mean_only_at_the_hidden_end() {
        let axis = BindingAxis { parameter: 1, keys: vec![0., 0.75, 1.] };
        // Asymmetric triangles with different centres, not bounding-box midpoints.
        let forms = [-2., 1., 4., 1., -2., 7., 7., 4., 7., -2., 1., -2.];
        let collapsed = [0., 3., 0., 3., 0., 3., 5., 0., 5., 0., 5., 0.];
        for show_at_max in [false, true] {
            let mut positions = forms.repeat(3);
            let mut opacity = [1.; 6];
            let layer = Layer::Fade { show_at_max, collapse: true };
            apply_layer(&mut opacity, Some(&mut positions), &axis, layer);
            let hidden = if show_at_max { 0 } else { 2 };
            for (i, level) in positions.chunks_exact(forms.len()).enumerate() {
                assert_eq!(level, if i == hidden { &collapsed } else { &forms });
            }
            assert_eq!(&opacity[2 * hidden..2 * hidden + 2], &[0., 0.]);
        }
    }

    #[test]
    fn pin_keeps_large_finite_values_and_ignores_incomplete_pairs() {
        let mut points = [f32::MAX, 1., f32::MAX, -3.];
        pin(&mut points);
        assert_eq!(points, [f32::MAX, -1., f32::MAX, -1.]);
        let mut incomplete = [1., 2., 3., 4., 5.];
        pin(&mut incomplete);
        assert_eq!(incomplete, [1., 2., 3., 4., 5.]);
        pin(&mut []);
    }
}
