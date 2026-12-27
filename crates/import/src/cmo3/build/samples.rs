//! Retain the editor's sparse keys. Dense, project-generated forms are a
//! runtime export cache only. Discard a cache hit as soon as any of the
//! channels it would replace has changed, including a curve setting.
use super::{Canvas, Space, binding_of, colors_of, extract::Sampled};
use ayatsuri_core::visibility::{self, Layer};
use ayatsuri_format::model::{ArtMesh, Binding, BindingAxis, Deformer, DeformerKind, Model};
use std::collections::HashMap;

#[derive(Clone, PartialEq)]
struct Grid {
    binding: Binding,
    positions: Vec<f32>,
    opacity: Vec<f32>,
    orders: Vec<f32>,
    multiply: Vec<f32>,
    screen: Vec<f32>,
}

impl Grid {
    fn warp(d: &Deformer) -> Option<Self> {
        let DeformerKind::Warp(w) = &d.kind else { return None };
        Some(Self {
            binding: d.binding.clone(),
            positions: w.positions.clone(),
            opacity: w.opacities.clone(),
            orders: vec![],
            multiply: d.multiply.clone(),
            screen: d.screen.clone(),
        })
    }
    fn mesh(m: &ArtMesh) -> Self {
        Self {
            binding: m.binding.clone(),
            positions: m.positions.clone(),
            opacity: m.opacities.clone(),
            orders: m.draw_orders.clone(),
            multiply: m.multiply.clone(),
            screen: m.screen.clone(),
        }
    }
    fn expanded(data: &Sampled, params: &[String], per: usize, mesh: bool) -> Option<Self> {
        let (binding, slots) = binding_of(&data.bindings, &data.forms, params).ok()?;
        let n = slots.len();
        if n == 0
            || !per.is_multiple_of(2)
            || n != binding.keyform_count()
            || data.forms.iter().any(|f| {
                f.positions.len() != per
                    || f.positions.iter().any(|v| !v.is_finite())
                    || !f.opacity.is_finite()
                    || !f.draw_order.is_finite()
                    || !f.multiply.iter().chain(&f.screen).all(|v| v.is_finite())
            })
        {
            return None;
        }
        let mut positions = vec![0.; per.checked_mul(n)?];
        let mut opacity = vec![1.; n];
        let mut orders = if mesh { vec![0.; n] } else { vec![] };
        for (form, &s) in data.forms.iter().zip(&slots) {
            if s >= n {
                return None;
            }
            positions.get_mut(s * per..(s + 1) * per)?.copy_from_slice(&form.positions);
            *opacity.get_mut(s)? = form.opacity;
            if mesh {
                *orders.get_mut(s)? = form.draw_order;
            }
        }
        let (multiply, screen) = colors_of(&data.forms, &slots, n);
        Some(Self { binding, positions, opacity, orders, multiply, screen })
    }
}

/// Only recognise an appended slow axis that can be replayed exactly.
/// Replacing a curve, moving a vertex or editing an intermediate opacity
/// independently must invalidate the old sample table.
#[derive(Clone)]
pub(in crate::cmo3) struct Growth {
    pub axis: BindingAxis,
    pub layer: Layer,
}

impl Grid {
    fn with_axis(&self, growth: &Growth) -> Option<Self> {
        let n = growth.axis.keys.len();
        let count = self.opacity.len().checked_mul(n)?;
        if n == 0
            || count == 0
            || count > 65536
            || self.positions.len().checked_mul(n)? > 64 * 1024 * 1024
        {
            return None;
        }
        let mut g = Grid {
            binding: self.binding.clone(),
            opacity: self.opacity.repeat(n),
            positions: self.positions.repeat(n),
            orders: self.orders.repeat(n),
            multiply: self.multiply.repeat(n),
            screen: self.screen.repeat(n),
        };
        g.binding.axes.push(growth.axis.clone());
        visibility::apply_layer(&mut g.opacity, Some(&mut g.positions), &growth.axis, growth.layer);
        Some(g)
    }

    fn growth(&self, after: &Self) -> Option<Growth> {
        let (axis, old) = after.binding.axes.split_last()?;
        if old != self.binding.axes
            || self.binding.curves != after.binding.curves
            || old.iter().any(|a| a.parameter == axis.parameter)
            || axis.keys.is_empty()
            || axis.keys.iter().any(|k| !k.is_finite())
            || axis.keys.iter().zip(axis.keys.iter().skip(1)).any(|(a, b)| a >= b)
            || self.opacity.len().checked_mul(axis.keys.len())? != after.opacity.len()
            || self.positions.len().checked_mul(axis.keys.len())? != after.positions.len()
        {
            return None;
        }
        let mut growth = Growth { axis: axis.clone(), layer: Layer::Copy };
        if self.with_axis(&growth)?.eq(after) {
            return Some(growth);
        }
        for show_at_max in [false, true] {
            for collapse in [false, true] {
                if axis.keys.len() < (if collapse { 3 } else { 2 }) {
                    continue;
                }
                growth.layer = Layer::Fade { show_at_max, collapse };
                if self.with_axis(&growth)?.eq(after) {
                    return Some(growth);
                }
            }
            // Multiply masks finish switching before the geometry shrinks.
            // Only meshes have draw orders. Never infer this for a warp.
            if axis.keys.len() == 3 && !self.orders.is_empty() {
                for retained in [false, true] {
                    growth.layer = Layer::Handoff { show_at_max, retained };
                    if self.with_axis(&growth)?.eq(after) {
                        return Some(growth);
                    }
                }
            }
        }
        None
    }

    // A later visibility command can split an already shared effect. Undo
    // the slow axes from the outside in, then replay every channel in the
    // original order. Never reuse sampled curves after an unrelated edit.
    fn mesh_growth(&self, after: &Self, mesh: &ArtMesh) -> Option<Vec<Growth>> {
        let added = after.binding.axes.strip_prefix(self.binding.axes.as_slice())?;
        if added.len() <= 1 {
            return self.growth(after).map(|g| vec![g]);
        }
        if after.opacity.len() > 65536
            || after.binding.curves != self.binding.curves
            || after.binding.keyform_count() != after.opacity.len()
        {
            return None;
        }
        let mut seen: std::collections::HashSet<_> =
            self.binding.axes.iter().map(|a| a.parameter).collect();
        let mut steps = Vec::new();
        let mut values = after.opacity.as_slice();
        for axis in added.iter().rev() {
            if !seen.insert(axis.parameter) || after.binding.curve(axis.parameter).is_some() {
                return None;
            }
            let (layer, old) = visibility::mask_layer(mesh, axis, values, false)
                .or_else(|| visibility::mask_layer(mesh, axis, values, true))?;
            steps.push(Growth { axis: axis.clone(), layer });
            values = old;
        }
        if values != self.opacity {
            return None;
        }
        steps.reverse();
        let mut replay = self.clone();
        for step in &steps {
            replay = replay.with_axis(step)?;
        }
        (replay == *after).then_some(steps)
    }

    fn deformer(d: &Deformer) -> Option<Self> {
        match &d.kind {
            DeformerKind::Rotation(r) => Some(Self {
                binding: d.binding.clone(),
                positions: vec![],
                opacity: r.opacities.clone(),
                orders: vec![],
                multiply: d.multiply.clone(),
                screen: d.screen.clone(),
            }),
            _ => Self::warp(d),
        }
    }
}

impl Growth {
    pub(in crate::cmo3) fn deformer(before: &Deformer, after: &Deformer) -> Option<Self> {
        Grid::deformer(before)?.growth(&Grid::deformer(after)?)
    }
    pub(in crate::cmo3) fn mesh_axes(before: &ArtMesh, after: &ArtMesh) -> Option<Vec<Self>> {
        Grid::mesh(before).mesh_growth(&Grid::mesh(after), after)
    }
}

impl Entry {
    fn for_export(&self, edited: &Grid, mesh: Option<&ArtMesh>) -> Option<Grid> {
        // A project patch computes each mean in source coordinates. Replay
        // the axis there as well, then round to editor units just once.
        let mut grid = self.runtime.clone();
        if edited != &self.original {
            if let Some(m) = mesh {
                for step in self.original.mesh_growth(edited, m)? {
                    grid = grid.with_axis(&step)?;
                }
            } else {
                grid = grid.with_axis(&self.original.growth(edited)?)?;
            }
        }
        let (space, canvas) = self.source;
        if !matches!(space, Space::Warp) {
            for [x, y] in grid.positions.as_chunks_mut::<2>().0 {
                (*x, *y) = space.point(canvas, *x, *y);
            }
        }
        Some(grid)
    }
}

struct Entry {
    id: String,
    parent: Option<String>,
    original: Grid,
    source: (Space, Canvas),
    runtime: Grid,
}

/// The optional interpolation data of a freshly opened Cubism project.
/// Keep it outside the editable model so a save, undo or curve edit never
/// turns generated samples into hand-authored keys.
#[derive(Default)]
pub struct SavedCurves {
    warps: Vec<Entry>,
    meshes: Vec<Entry>,
    pixels: std::collections::HashMap<String, Vec<f32>>,
}

impl SavedCurves {
    /// The editor works in model units. The runtime stores unscaled
    /// offsets under rotations, and divides the parent scale once.
    pub(super) fn remember_pixels(
        &mut self,
        id: &str,
        forms: &[super::Form],
        slots: &[usize],
        sample: Option<&Sampled>,
        params: &[String],
    ) {
        let mut collect = |forms: &[super::Form], slots: &[usize]| {
            let Some(per) = forms.first().map(|f| f.positions.len()) else { return };
            if per == 0
                || forms.len() != slots.len()
                || forms.iter().any(|f| f.positions.len() != per)
            {
                return;
            }
            let mut ordered = vec![None; forms.len()];
            for (f, &slot) in forms.iter().zip(slots) {
                let Some(place) = ordered.get_mut(slot) else { return };
                if place.replace(f.positions.as_slice()).is_some() {
                    return;
                }
            }
            self.pixels
                .insert(id.into(), ordered.into_iter().flatten().flatten().copied().collect());
        };
        if let Some(s) = sample {
            if let Ok((_, indices)) = binding_of(&s.bindings, &s.forms, params) {
                collect(&s.forms, &indices);
            }
        } else {
            collect(forms, slots);
        }
    }

    /// Change units on a whole rotation and all its direct children or
    /// leave the entire subtree in the editor's coherent units. Never
    /// substitute cached values for an edited point, bone or nested rig.
    fn pixel_offsets(&self, model: &mut Model, aliases: &HashMap<String, String>) -> usize {
        if self.pixels.is_empty() {
            return 0;
        }
        let ppu = model.canvas.pixels_per_unit;
        if !(ppu.is_finite() && ppu > 0.) {
            return 0;
        }
        // A new axis can repeat the original points or collapse a whole form.
        let offsets = |id: &str, values: &[f32], forms: usize| -> Option<Vec<f32>> {
            let px = self.pixels.get(aliases.get(id).map_or(id, String::as_str))?;
            let width = values.len().checked_div(forms)?;
            if width == 0
                || px.is_empty()
                || !values.len().is_multiple_of(px.len())
                || !px.len().is_multiple_of(width)
            {
                return None;
            }
            let mut out = px.repeat(values.len() / px.len());
            for (raw, pts) in out.chunks_exact_mut(width).zip(values.chunks_exact(width)) {
                let same = |raw: &[f32]| raw.iter().zip(pts).all(|(&p, &v)| p / ppu == v);
                if !same(raw) {
                    if values.len() == px.len() {
                        return None;
                    }
                    // Authored forms average in editor units, while expanded
                    // samples average in pixels. Accept only an exact match.
                    let mut expected: Vec<_> = raw.iter().map(|p| p / ppu).collect();
                    visibility::pin(&mut expected);
                    visibility::pin(raw);
                    if expected != pts && !same(raw) {
                        return None;
                    }
                }
            }
            Some(out)
        };
        let mut count = 0;
        for i in 0..model.deformers.len() {
            let Some(d) = model.deformers.get(i) else { continue };
            if !matches!(d.kind, DeformerKind::Rotation(_))
                || !d.blend_shapes.is_empty()
                || d.parent_deformer.is_some_and(|p| {
                    !matches!(
                        model.deformers.get(p as usize).map(|a| &a.kind),
                        Some(DeformerKind::Warp(_))
                    )
                })
            {
                continue;
            }
            let parent = Some(i as u32);
            let warps: Vec<_> = model
                .deformers
                .iter()
                .enumerate()
                .filter_map(|(n, w)| (w.parent_deformer == parent).then_some(n))
                .collect();
            let meshes: Vec<_> = model
                .art_meshes
                .iter()
                .enumerate()
                .filter_map(|(n, m)| (m.parent_deformer == parent).then_some(n))
                .collect();
            if warps.is_empty() && meshes.is_empty() {
                continue;
            }
            let Some(warp_points) = warps
                .iter()
                .map(|&n| {
                    let w = model.deformers.get(n)?;
                    let DeformerKind::Warp(data) = &w.kind else { return None };
                    if !w.binding.curves.is_empty() || !w.blend_shapes.is_empty() {
                        return None;
                    }
                    offsets(&w.id, &data.positions, data.opacities.len())
                })
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            let Some(mesh_points) = meshes
                .iter()
                .map(|&n| {
                    let m = model.art_meshes.get(n)?;
                    if !m.binding.curves.is_empty()
                        || !m.blend_shapes.is_empty()
                        || m.skin.is_some()
                    {
                        return None;
                    }
                    offsets(&m.id, &m.positions, m.opacities.len())
                })
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            let Some(DeformerKind::Rotation(r)) = model.deformers.get_mut(i).map(|d| &mut d.kind)
            else {
                continue;
            };
            for scale in &mut r.scales {
                *scale *= ppu.recip();
            }
            for (n, points) in warps.into_iter().zip(warp_points) {
                if let Some(w) = model.deformers.get_mut(n)
                    && let DeformerKind::Warp(data) = &mut w.kind
                {
                    data.positions = points;
                }
            }
            for (n, points) in meshes.into_iter().zip(mesh_points) {
                if let Some(m) = model.art_meshes.get_mut(n) {
                    m.positions = points;
                }
            }
            count += 1;
        }
        count
    }
    pub(super) fn remember_warp(
        &mut self,
        parent: Option<String>,
        d: &Deformer,
        sample: &Sampled,
        params: &[String],
        source: (Space, Canvas),
    ) {
        let Some(original) = Grid::warp(d) else { return };
        let per = original.positions.len() / original.opacity.len().max(1);
        if let Some(runtime) = Grid::expanded(sample, params, per, false) {
            self.warps.push(Entry { id: d.id.clone(), parent, original, source, runtime });
        }
    }
    pub(super) fn remember_mesh(
        &mut self,
        parent: Option<String>,
        m: &ArtMesh,
        sample: &Sampled,
        params: &[String],
        source: (Space, Canvas),
    ) {
        let per = m.vertex_count as usize * 2;
        if let Some(runtime) = Grid::expanded(sample, params, per, true) {
            self.meshes.push(Entry {
                id: m.id.clone(),
                parent,
                original: Grid::mesh(m),
                source,
                runtime,
            });
        }
    }
    /// Fill a throwaway export copy only. Edited targets go through the
    /// standard curve evaluator in to_moc3, independently of their siblings.
    pub fn apply(&self, model: &mut Model) -> usize {
        let mut count = 0;
        // A mask split inserts a mesh before the original and shifts all
        // later indices. Confirm the pair before either grid goes dense.
        let sources = visibility::MaskSources::new(model);
        let by_id: HashMap<_, _> = self.meshes.iter().map(|e| (&e.id, e)).collect();
        let aliases: HashMap<_, _> = model
            .art_meshes
            .iter()
            .enumerate()
            .filter_map(|(i, m)| {
                if by_id.contains_key(&m.id) || self.pixels.contains_key(&m.id) {
                    return None;
                }
                let partner = sources.resolve(i, |j| {
                    model.art_meshes.get(j).is_some_and(|source| {
                        by_id.contains_key(&source.id) || self.pixels.contains_key(&source.id)
                    })
                })?;
                Some((m.id.clone(), model.art_meshes.get(partner)?.id.clone()))
            })
            .collect();
        // New parents can move old deformer indices. Resolve by stable ID
        // and allow only an identity transform between the original pair.
        let parents: Vec<_> = model
            .deformers
            .iter()
            .map(|d| {
                let indirect = visibility::is_opacity_parent(model, d).then(|| {
                    d.parent_deformer
                        .and_then(|i| model.deformers.get(i as usize))
                        .map(|p| p.id.clone())
                });
                (d.id.clone(), indirect)
            })
            .collect();
        let matches_parent = |entry: &Entry, parent: Option<u32>| {
            let Some(i) = parent else { return entry.parent.is_none() };
            parents.get(i as usize).is_some_and(|(direct, indirect)| {
                Some(direct) == entry.parent.as_ref() || indirect.as_ref() == Some(&entry.parent)
            })
        };
        let warps: HashMap<_, _> = self.warps.iter().map(|e| (&e.id, e)).collect();
        for d in &mut model.deformers {
            let Some(e) = warps.get(&d.id) else { continue };
            if !matches_parent(e, d.parent_deformer) {
                continue;
            }
            let Some(r) = Grid::warp(d).and_then(|g| e.for_export(&g, None)) else { continue };
            let DeformerKind::Warp(w) = &mut d.kind else { continue };
            d.binding = r.binding;
            w.positions = r.positions;
            w.opacities = r.opacity;
            d.multiply = r.multiply;
            d.screen = r.screen;
            count += 1;
        }
        for m in &mut model.art_meshes {
            let Some(e) =
                by_id.get(&m.id).or_else(|| aliases.get(&m.id).and_then(|id| by_id.get(id)))
            else {
                continue;
            };
            if !matches_parent(e, m.parent_deformer) {
                continue;
            }
            let Some(r) = e.for_export(&Grid::mesh(m), Some(m)) else { continue };
            m.binding = r.binding;
            m.positions = r.positions;
            m.opacities = r.opacity;
            m.draw_orders = r.orders;
            m.multiply = r.multiply;
            m.screen = r.screen;
            count += 1;
        }
        let rotations = self.pixel_offsets(model, &aliases);
        if rotations > 0 {
            log::info!("export: kept original pixel units under {rotations} rotations");
        }
        count
    }
}
