//! Non-destructive visibility keys. Each new key gets a whole copy of the
//! existing grid. A mask uses texture coverage even at zero drawable opacity,
//! so a terminal key can also take the geometry down to a single point.
mod family;
mod parent;
use crate::blend::{key_segment, key_tolerances};
use crate::edit::{self, Target};
use ayatsuri_format::model::{
    AlphaBlend, ArtMesh, Binding, BindingAxis, Blend, ColorBlend, DeformerKind, Model, flags,
};
pub use family::{MaskSources, mask_layer, mask_source};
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

/// An existing visibility animation can acquire multiply-mask handling
/// without rebuilding (or adding a second axis to) any of its targets.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Operation {
    Create { options: Options, fade_multiply: bool },
    AddMultiply,
}

impl From<Options> for Operation {
    fn from(options: Options) -> Self {
        Self::Create { options, fade_multiply: false }
    }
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
    ExistingKeys,
    NoMultiply,
    EffectBound,
    OpacityShape,
    IncompleteMasks,
}

/// How an extra linear axis affects the old keyforms, including sampled ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    Copy,
    Fade {
        show_at_max: bool,
        collapse: bool,
    },
    /// Move multiply shading to the retained mask at the last full-size
    /// key. The shrinking mask must contribute nothing beyond this point.
    Handoff {
        show_at_max: bool,
        retained: bool,
    },
}

impl Layer {
    /// Scalar opacity and whether to collapse this slice. Compute the weight
    /// from the key itself, not its index: intermediate keys need not be even.
    pub fn slice(self, axis: &BindingAxis, index: usize) -> (f32, bool) {
        let (Some(&first), Some(&last), Some(&key)) =
            (axis.keys.first(), axis.keys.last(), axis.keys.get(index))
        else {
            return (1., false);
        };
        if last <= first {
            return (1., false);
        }
        match self {
            Self::Copy => (1., false),
            Self::Fade { show_at_max, collapse } => {
                let t = (key - first) / (last - first);
                let gain = if show_at_max { t } else { 1. - t };
                (gain, collapse && index == if show_at_max { 0 } else { axis.keys.len() - 1 })
            }
            Self::Handoff { show_at_max, retained } => {
                let visible = index == if show_at_max { axis.keys.len() - 1 } else { 0 };
                (if visible != retained { 1. } else { 0. }, false)
            }
        }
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
    if matches!(mode, Layer::Handoff { .. }) {
        let Target::ArtMesh(i) = target else { return Err(Error::UnsupportedMask) };
        let a = m.art_meshes.get(i).ok_or(Error::Unsupported)?;
        if keys.len() != 3 || !multiply(a) || !safe_mask(a) || a.masks.is_empty() {
            return Err(Error::UnsupportedMask);
        }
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

fn multiply(a: &ArtMesh) -> bool {
    Blend::of(a.blend, a.flags)
        == Blend { color: ColorBlend::MultiplyCompatible, alpha: AlphaBlend::Over }
}

fn effect_layer(a: &ArtMesh, axis: &BindingAxis, show_at_max: bool, retained: bool) -> Layer {
    if multiply(a) && axis.keys.len() == 3 {
        Layer::Handoff { show_at_max, retained }
    } else {
        Layer::Fade { show_at_max: show_at_max != retained, collapse: false }
    }
}

fn safe_mask(a: &ArtMesh) -> bool {
    a.flags & flags::INVERTED_MASK == 0
        && !a.clip_inherit
        && a.clip_group.is_none()
        && a.skin.is_none()
        && a.blend_shapes.is_empty()
}

/// Information for a preview and for the editor's undoable command.
#[derive(Debug, Default, PartialEq)]
pub struct Changes {
    /// The key actually used, in parameter units, including precision adjustments.
    pub collapse_from: Option<f32>,
    pub opacity_parents: usize,
    /// Existing identity parents read on behalf of their selected children.
    pub reused_parents: Vec<usize>,
    pub meshes: usize,
    pub effects: Vec<usize>,
    pub split: Vec<usize>,
}

struct Plan {
    changes: Changes,
    axis: BindingAxis,
    show_at_max: bool,
    target_layer: Option<Layer>,
    affected: Vec<bool>,
    related: Vec<Target>,
}

// A third linear opacity key alone doesn't tell us when the geometry
// collapses. Only treat it as the handoff if the middle form is still
// full size and every hidden form is pinned to its own point.
fn matches_collapse(points: &[f32], count: usize, stride: usize, high: bool) -> bool {
    if count == 0 || !points.len().is_multiple_of(count) {
        return false;
    }
    let per = points.len() / count;
    if per == 0 || !per.is_multiple_of(2) {
        return false;
    }
    let slab = per * stride;
    points.chunks_exact(3 * slab).all(|forms| {
        let (low, rest) = forms.split_at(slab);
        let (middle, top) = rest.split_at(slab);
        let (visible, hidden) = if high { (top, low) } else { (low, top) };
        visible == middle
            && hidden.chunks_exact(per).all(|form| {
                let Some((point, others)) = form.as_chunks::<2>().0.split_first() else {
                    return false;
                };
                point.iter().all(|v| v.is_finite()) && others.iter().all(|p| p == point)
            })
    })
}

// Read the *whole* opacity grid, including any axes added after visibility.
// A zero on a single pose or a coincidental key at one end is insufficient.
fn existing(m: &Model, t: Target, parameter: usize) -> Option<Options> {
    let p = m.parameters.get(parameter)?;
    let (binding, _, can_pin) = target_info(m, t)?;
    if parent::needs_parent(m, t) {
        return None;
    }
    let (opacity, points) = match t {
        Target::ArtMesh(i) => {
            let a = m.art_meshes.get(i)?;
            (&a.opacities, Some(&a.positions))
        }
        Target::Deformer(i) => match &m.deformers.get(i)?.kind {
            DeformerKind::Warp(w) => (&w.opacities, Some(&w.positions)),
            DeformerKind::Rotation(r) => (&r.opacities, None),
            _ => return None,
        },
        _ => return None,
    };
    let mut matches =
        binding.axes.iter().enumerate().filter(|(_, a)| a.parameter as usize == parameter);
    let (index, axis) = matches.next()?;
    if matches.next().is_some()
        || binding.curve(axis.parameter).is_some()
        || opacity.len() != binding.keyform_count()
        || !opacity.iter().any(|&x| x > 0.)
        || opacity.iter().any(|&x| !x.is_finite() || x < 0.)
        || axis.keys.first() != Some(&p.min)
        || axis.keys.last() != Some(&p.max)
        || !(2..=3).contains(&axis.keys.len())
    {
        return None;
    }
    let stride =
        binding.axes.iter().take(index).try_fold(1usize, |n, a| n.checked_mul(a.keys.len()))?;
    let width = stride.checked_mul(axis.keys.len())?;
    if width == 0 || !opacity.len().is_multiple_of(width) {
        return None;
    }
    for show_at_max in [false, true] {
        let layer = Layer::Fade { show_at_max, collapse: false };
        let anchor = if show_at_max { width - stride } else { 0 };
        if opacity.chunks_exact(width).all(|block| {
            block.iter().enumerate().all(|(i, &value)| {
                let gain = layer.slice(axis, i / stride).0;
                if gain == 0. {
                    value == 0.
                } else {
                    block
                        .get(anchor + i % stride)
                        .is_some_and(|base| (value - gain * base).abs() <= 1e-6)
                }
            })
        }) {
            let collapse_from = match axis.keys.as_slice() {
                [_, _] => None,
                [_, key, _]
                    if can_pin && matches_collapse(points?, opacity.len(), stride, show_at_max) =>
                {
                    Some(*key)
                }
                _ => return None,
            };
            return Some(Options { show_at_max, collapse_from, fade_additive: false });
        }
    }
    None
}

/// For an opacity blend shape the keys live on a private identity parent.
/// Never climb past an edited rig or expand the selection to its siblings.
fn reuse_keys(
    m: &Model,
    t: Target,
    parameter: usize,
    parents: &mut Vec<usize>,
) -> Result<Options, Error> {
    let (binding, parent, _) = target_info(m, t).ok_or(Error::ExistingKeys)?;
    if !parent::needs_parent(m, t) {
        return existing(m, t, parameter).ok_or(Error::ExistingKeys);
    }
    if binding.axes.iter().any(|a| a.parameter as usize == parameter) {
        return Err(Error::OpacityShape);
    }
    let i = parent.ok_or(Error::ExistingKeys)? as usize;
    let d = m.deformers.get(i).ok_or(Error::ExistingKeys)?;
    if !is_opacity_parent(m, d)
        || m.art_meshes.iter().filter(|a| a.parent_deformer == parent).count()
            + m.deformers.iter().filter(|a| a.parent_deformer == parent).count()
            != 1
    {
        return Err(Error::ExistingKeys);
    }
    let options = existing(m, Target::Deformer(i), parameter).ok_or(Error::ExistingKeys)?;
    parents.push(i);
    Ok(options)
}

/// Find the actual owner of matching visibility keys. A retained mask may
/// be a child mesh several levels below the deformer carrying the fade.
fn mask_owner(m: &Model, mesh: usize, parameter: usize, options: Options) -> Option<Target> {
    let mut t = Target::ArtMesh(mesh);
    let mut owner = None;
    for _ in 0..=m.deformers.len() {
        if existing(m, t, parameter) == Some(options) {
            owner = Some(t);
        }
        let Some(i) = target_info(m, t)?.1 else { return owner };
        t = Target::Deformer(i as usize);
    }
    None
}

fn plan_once(
    m: &Model,
    targets: &[Target],
    parameter: usize,
    operation: Operation,
) -> Result<Plan, Error> {
    let (&first, rest) = targets.split_first().ok_or(Error::Empty)?;
    let p = m.parameters.get(parameter).ok_or(Error::Parameter)?;
    let reuse = operation == Operation::AddMultiply;
    let mut reused_parents = Vec::new();
    let mut related = Vec::new();
    let (options, fade_multiply) = match operation {
        Operation::Create { options, fade_multiply } => (options, fade_multiply),
        Operation::AddMultiply => {
            let options = reuse_keys(m, first, parameter, &mut reused_parents)?;
            for &t in rest {
                if reuse_keys(m, t, parameter, &mut reused_parents)? != options {
                    return Err(Error::ExistingKeys);
                }
            }
            (options, true)
        }
    };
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
        keys.push(if reuse { v } else { v.clamp(lo, hi) });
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
        if !reuse {
            check_axis(m, target, &axis, layer)?;
        }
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
        opacity_parents: targets.iter().filter(|&&t| !reuse && parent::needs_parent(m, t)).count(),
        reused_parents,
        meshes: affected.iter().filter(|v| **v).count(),
        ..Changes::default()
    };
    if options.fade_additive || fade_multiply {
        for (i, a) in m.art_meshes.iter().enumerate() {
            if !((options.fade_additive && additive(a)) || (fade_multiply && multiply(a)))
                || affected.get(i) == Some(&true)
            {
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
                effect_layer(a, &axis, options.show_at_max, false),
            )
            .map_err(|e| if e == Error::Bound { Error::EffectBound } else { e })?;
            changes.effects.push(i);
            if n < a.masks.len() {
                changes.split.push(i);
                if reuse {
                    for &index in &a.masks {
                        let j = index as usize;
                        if affected.get(j) == Some(&false)
                            && let Some(owner) = mask_owner(m, j, parameter, options)
                            && !related.contains(&owner)
                        {
                            related.push(owner);
                        }
                    }
                }
            }
        }
    }
    if reuse && changes.effects.is_empty() {
        return Err(Error::NoMultiply);
    }
    Ok(Plan {
        changes,
        axis,
        show_at_max: options.show_at_max,
        target_layer: (!reuse).then_some(layer),
        affected,
        related,
    })
}

fn plan(
    m: &Model,
    targets: &[Target],
    parameter: usize,
    operation: Operation,
) -> Result<Plan, Error> {
    let plan = plan_once(m, targets, parameter, operation)?;
    if !plan.related.is_empty() {
        return Err(Error::IncompleteMasks);
    }
    Ok(plan)
}

/// Collect the whole connected set, including masks reached through another
/// shared shadow. The caller must explicitly confirm the additional targets.
pub fn related_masks(
    m: &Model,
    targets: &[Target],
    parameter: usize,
) -> Result<Vec<Target>, Error> {
    let mut all = targets.to_vec();
    loop {
        let linked = plan_once(m, &all, parameter, Operation::AddMultiply)?.related;
        if linked.is_empty() {
            return Ok(all.split_off(targets.len()));
        }
        for t in linked {
            if all.contains(&t) {
                return Err(Error::Overlap);
            }
            all.push(t);
        }
    }
}

pub fn preview(
    m: &Model,
    targets: &[Target],
    parameter: usize,
    operation: impl Into<Operation>,
) -> Result<Changes, Error> {
    Ok(plan(m, targets, parameter, operation.into())?.changes)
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
    operation: impl Into<Operation>,
) -> Result<Changes, Error> {
    let Plan { changes, axis, show_at_max, target_layer, affected, .. } =
        plan(m, targets, parameter, operation.into())?;
    let mut copies = vec![];
    let mut parents = vec![];
    if let Some(layer) = target_layer {
        for &t in targets {
            if parent::needs_parent(m, t) {
                parents.push(t);
            } else {
                extend(m, t, &axis, layer)?;
            }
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
        insert_opacity_parent(m, t, &axis, show_at_max, id)?;
    }
    for &i in &changes.effects {
        let effect = m.art_meshes.get(i).ok_or(Error::Unsupported)?;
        if changes.split.contains(&i) {
            let retained: Vec<usize> = effect
                .masks
                .iter()
                .enumerate()
                .filter_map(|(k, &j)| (affected.get(j as usize) == Some(&false)).then_some(k))
                .collect();
            copies.push((i, effect.clone(), retained));
        }
        let layer = effect_layer(effect, &axis, show_at_max, false);
        extend(m, Target::ArtMesh(i), &axis, layer)?;
    }
    // Later slots first. Inserting at a higher index can still remap masks
    // on a lower-index mesh, so take the live indices before each insertion.
    for (i, mut copy, retained) in copies.into_iter().rev() {
        let original = m.art_meshes.get(i).ok_or(Error::Unsupported)?;
        copy.masks = retained.iter().filter_map(|&k| original.masks.get(k).copied()).collect();
        copy.id = edit::free_mesh_id(m);
        let layer = effect_layer(&copy, &axis, show_at_max, true);
        insert_mask_copy(m, i, copy)?;
        extend(m, Target::ArtMesh(i), &axis, layer)?;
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
