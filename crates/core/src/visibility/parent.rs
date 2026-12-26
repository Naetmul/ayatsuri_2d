//! A blend shape adds opacity after the object's regular keyforms. Fading
//! those forms would leave that delta visible and could change its base.
//! An identity parent fades the complete result without changing the shape,
//! its other channels, its weight limits, or any siblings.
use super::{Error, Layer, check_axis, target_info};
use crate::blendshape::{Channel, shapes_any};
use crate::edit::{self, Target};
use ayatsuri_format::model::{
    Binding, BindingAxis, Deformer, DeformerKind, Model, RotationData, WarpData,
};

pub(super) fn needs_parent(m: &Model, t: Target) -> bool {
    match t {
        Target::ArtMesh(i) => {
            m.art_meshes.get(i).is_some_and(|a| shapes_any(&a.blend_shapes, Channel::Opacity))
        }
        Target::Deformer(i) => {
            m.deformers.get(i).is_some_and(|d| shapes_any(&d.blend_shapes, Channel::Opacity))
        }
        _ => false,
    }
}

pub(super) fn free_id(m: &Model) -> String {
    let mut n = m.deformers.len() + 1;
    loop {
        let id = format!("Visibility{n}");
        if !m.deformers.iter().any(|d| d.id == id) {
            return id;
        }
        n += 1;
    }
}

pub(super) fn check_parent(m: &Model, target: Target, parameter: u32) -> Result<(), Error> {
    if let Target::ArtMesh(i) = target
        && m.art_meshes.get(i).is_some_and(|a| a.skin.is_some())
    {
        return Err(Error::UnsupportedRig);
    }
    let (_, parent, _) = target_info(m, target).ok_or(Error::Unsupported)?;
    if let Some(i) = parent {
        let d = m.deformers.get(i as usize).ok_or(Error::Unsupported)?;
        if d.binding.axes.iter().any(|a| a.parameter == parameter) {
            return Err(Error::Bound);
        }
        let supported = match &d.kind {
            DeformerKind::Warp(w) => {
                w.cols > 0 && w.rows > 0 && w.grid_points() <= w.positions.len() / 2
            }
            DeformerKind::Rotation(_) => true,
            _ => false,
        };
        if !supported {
            return Err(Error::UnsupportedRig);
        }
    }
    Ok(())
}

/// True only when the inserted parent leaves its child's coordinate system
/// intact. The export cache may then reuse the child's original samples.
pub fn is_opacity_parent(m: &Model, d: &Deformer) -> bool {
    if !d.binding.curves.is_empty()
        || !d.blend_shapes.is_empty()
        || !matches!(d.binding.axes.as_slice(), [axis] if axis.keys.len() == 2)
    {
        return false;
    }
    let fade = |o: &[f32]| o == [0., 1.] || o == [1., 0.];
    let parent = d.parent_deformer.and_then(|i| m.deformers.get(i as usize)).map(|p| &p.kind);
    match (&d.kind, parent) {
        (DeformerKind::Rotation(r), None | Some(DeformerKind::Rotation(_))) => {
            fade(&r.opacities)
                && r.base_angle == 0.
                && r.angles == [0.; 2]
                && r.scales == [1.; 2]
                && r.origins_x == [0.; 2]
                && r.origins_y == [0.; 2]
                && r.reflect_x == [false; 2]
                && r.reflect_y == [false; 2]
        }
        (DeformerKind::Warp(w), Some(DeformerKind::Warp(parent))) => {
            fade(&w.opacities)
                && w.cols > 0
                && w.rows > 0
                && (w.cols, w.rows, w.quad) == (parent.cols, parent.rows, parent.quad)
                && w.grid_points().checked_mul(4) == Some(w.positions.len())
                && w.positions
                    .iter()
                    .copied()
                    .eq(lattice(w.cols, w.rows).cycle().take(w.positions.len()))
        }
        _ => false,
    }
}

fn lattice(cols: u32, rows: u32) -> impl Iterator<Item = f32> + Clone {
    (0..=rows).flat_map(move |y| {
        (0..=cols).flat_map(move |x| [x as f32 / cols as f32, y as f32 / rows as f32])
    })
}

/// Insert a visibility-only parent before its deformer child, or at the end
/// for a mesh. This is also how the source writer verifies a proposed parent.
pub fn insert_opacity_parent(
    m: &mut Model,
    target: Target,
    axis: &BindingAxis,
    show_at_max: bool,
    id: String,
) -> Result<usize, Error> {
    check_axis(m, target, axis, Layer::Fade { show_at_max, collapse: false })?;
    if !needs_parent(m, target) || axis.keys.len() != 2 || m.deformers.iter().any(|d| d.id == id) {
        return Err(Error::Unsupported);
    }
    let end = m.deformers.len();
    let (part, parent, slot) = match target {
        Target::ArtMesh(i) => {
            let a = m.art_meshes.get(i).ok_or(Error::Unsupported)?;
            (a.parent_part, a.parent_deformer, end)
        }
        Target::Deformer(i) => {
            let d = m.deformers.get(i).ok_or(Error::Unsupported)?;
            (d.parent_part, d.parent_deformer, i)
        }
        _ => return Err(Error::Unsupported),
    };
    let opacities = if show_at_max { vec![0., 1.] } else { vec![1., 0.] };
    let kind = match parent.and_then(|i| m.deformers.get(i as usize)).map(|d| &d.kind) {
        // In a warp's unit square, sample every control point of the parent
        // with its exact resolution and interpolation mode. A single cell
        // would lose all interior movement of an animated lattice.
        Some(DeformerKind::Warp(w)) => {
            let (cols, rows) = (w.cols, w.rows);
            let grid: Vec<_> = lattice(cols, rows).collect();
            DeformerKind::Warp(WarpData {
                cols,
                rows,
                quad: w.quad,
                opacities,
                positions: grid.repeat(2),
            })
        }
        // A zero rotation preserves the model-space units including negative
        // positions and points outside the canvas.
        _ => DeformerKind::Rotation(RotationData {
            base_angle: 0.,
            opacities,
            angles: vec![0.; 2],
            origins_x: vec![0.; 2],
            origins_y: vec![0.; 2],
            scales: vec![1.; 2],
            reflect_x: vec![false; 2],
            reflect_y: vec![false; 2],
        }),
    };
    match target {
        Target::ArtMesh(i) => {
            m.art_meshes.get_mut(i).ok_or(Error::Unsupported)?.parent_deformer = Some(end as u32)
        }
        Target::Deformer(i) => {
            m.deformers.get_mut(i).ok_or(Error::Unsupported)?.parent_deformer = Some(end as u32)
        }
        _ => return Err(Error::Unsupported),
    }
    m.deformers.push(Deformer {
        id,
        parent_part: part,
        parent_deformer: parent,
        visible: true,
        enabled: true,
        binding: Binding { axes: vec![axis.clone()], curves: vec![] },
        kind,
        multiply: vec![],
        screen: vec![],
        blend_shapes: vec![],
    });
    if slot < end {
        let mut order: Vec<_> = (0..end).collect();
        order.insert(slot, end);
        let new_of: Vec<_> = (0..end).map(|i| i + usize::from(i >= slot)).chain([slot]).collect();
        edit::put_in_order(m, &order, &new_of);
    }
    Ok(slot)
}
