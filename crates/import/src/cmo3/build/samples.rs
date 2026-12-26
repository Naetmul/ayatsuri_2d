//! Retain the editor's sparse keys. Dense, project-generated forms are a
//! runtime export cache only. Discard a cache hit as soon as any of the
//! channels it would replace has changed, including a curve setting.
use super::{binding_of, colors_of, extract::Sampled};
use ayatsuri_format::model::{ArtMesh, Binding, Deformer, DeformerKind, Model};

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
    fn expanded(
        data: &Sampled,
        params: &[String],
        per: usize,
        mesh: bool,
        convert: impl Fn(&[f32]) -> Vec<f32>,
    ) -> Option<Self> {
        let (binding, slots) = binding_of(&data.bindings, &data.forms, params).ok()?;
        let n = slots.len();
        if n == 0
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
            let pts = convert(&form.positions);
            if pts.len() != per || s >= n {
                return None;
            }
            positions.get_mut(s * per..(s + 1) * per)?.copy_from_slice(&pts);
            *opacity.get_mut(s)? = form.opacity;
            if mesh {
                *orders.get_mut(s)? = form.draw_order;
            }
        }
        let (multiply, screen) = colors_of(&data.forms, &slots, n);
        Some(Self { binding, positions, opacity, orders, multiply, screen })
    }
}

struct Entry {
    index: usize,
    id: String,
    parent: Option<u32>,
    original: Grid,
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
    fn pixel_offsets(&self, model: &mut Model) -> usize {
        if self.pixels.is_empty() {
            return 0;
        }
        let ppu = model.canvas.pixels_per_unit;
        if !(ppu.is_finite() && ppu > 0.) {
            return 0;
        }
        let unchanged = |id: &str, values: &[f32]| {
            self.pixels.get(id).is_some_and(|px| {
                px.len() == values.len() && px.iter().zip(values).all(|(&p, &v)| p / ppu == v)
            })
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
            if !warps.iter().all(|&n| {
                model.deformers.get(n).is_some_and(|w| {
                    w.binding.curves.is_empty() && w.blend_shapes.is_empty()
                        && matches!(&w.kind, DeformerKind::Warp(data) if unchanged(&w.id, &data.positions))
                })
            }) || !meshes.iter().all(|&n| {
                model.art_meshes.get(n).is_some_and(|m| {
                    m.binding.curves.is_empty() && m.blend_shapes.is_empty()
                        && m.skin.is_none() && unchanged(&m.id, &m.positions)
                })
            }) {
                continue;
            }
            let Some(DeformerKind::Rotation(r)) = model.deformers.get_mut(i).map(|d| &mut d.kind)
            else {
                continue;
            };
            for scale in &mut r.scales {
                *scale *= ppu.recip();
            }
            for n in warps {
                if let Some(w) = model.deformers.get_mut(n)
                    && let DeformerKind::Warp(data) = &mut w.kind
                    && let Some(points) = self.pixels.get(&w.id)
                {
                    data.positions.clone_from(points);
                }
            }
            for n in meshes {
                if let Some(m) = model.art_meshes.get_mut(n)
                    && let Some(points) = self.pixels.get(&m.id)
                {
                    m.positions.clone_from(points);
                }
            }
            count += 1;
        }
        count
    }
    pub(super) fn remember_warp(
        &mut self,
        index: usize,
        d: &Deformer,
        sample: &Sampled,
        params: &[String],
        convert: impl Fn(&[f32]) -> Vec<f32>,
    ) {
        let Some(original) = Grid::warp(d) else { return };
        let per = original.positions.len() / original.opacity.len().max(1);
        if let Some(runtime) = Grid::expanded(sample, params, per, false, convert) {
            self.warps.push(Entry {
                index,
                id: d.id.clone(),
                parent: d.parent_deformer,
                original,
                runtime,
            });
        }
    }
    pub(super) fn remember_mesh(
        &mut self,
        index: usize,
        m: &ArtMesh,
        sample: &Sampled,
        params: &[String],
        convert: impl Fn(&[f32]) -> Vec<f32>,
    ) {
        let per = m.vertex_count as usize * 2;
        if let Some(runtime) = Grid::expanded(sample, params, per, true, convert) {
            self.meshes.push(Entry {
                index,
                id: m.id.clone(),
                parent: m.parent_deformer,
                original: Grid::mesh(m),
                runtime,
            });
        }
    }
    /// Fill a throwaway export copy only. Edited targets go through the
    /// standard curve evaluator in to_moc3, independently of their siblings.
    pub fn apply(&self, model: &mut Model) -> usize {
        let mut count = 0;
        for e in &self.warps {
            let Some(d) = model.deformers.get_mut(e.index) else { continue };
            if d.id != e.id
                || d.parent_deformer != e.parent
                || Grid::warp(d).as_ref() != Some(&e.original)
            {
                continue;
            }
            let DeformerKind::Warp(w) = &mut d.kind else { continue };
            let r = &e.runtime;
            d.binding.clone_from(&r.binding);
            w.positions.clone_from(&r.positions);
            w.opacities.clone_from(&r.opacity);
            d.multiply.clone_from(&r.multiply);
            d.screen.clone_from(&r.screen);
            count += 1;
        }
        for e in &self.meshes {
            let Some(m) = model.art_meshes.get_mut(e.index) else { continue };
            if m.id != e.id || m.parent_deformer != e.parent || Grid::mesh(m) != e.original {
                continue;
            }
            let r = &e.runtime;
            m.binding.clone_from(&r.binding);
            m.positions.clone_from(&r.positions);
            m.opacities.clone_from(&r.opacity);
            m.draw_orders.clone_from(&r.orders);
            m.multiply.clone_from(&r.multiply);
            m.screen.clone_from(&r.screen);
            count += 1;
        }
        let rotations = self.pixel_offsets(model);
        if rotations > 0 {
            log::info!("export: kept original pixel units under {rotations} rotations");
        }
        count
    }
}
