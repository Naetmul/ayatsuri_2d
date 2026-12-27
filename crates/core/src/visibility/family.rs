//! Mask copies are inserted just before their source. A later switch can
//! split both members of a pair. Recover the intervening branches before
//! looking for an older partner; never match across an unrelated drawable.
use super::{Layer, additive, effect_layer, multiply, safe_mask};
use ayatsuri_format::model::{ArtMesh, BindingAxis, Model};

/// Undo one opacity operation on the slowest axis. The fully weighted
/// endpoint contains the exact previous grid, even for a reversed fade.
/// Callers replay the other channels separately before accepting an edit.
pub fn mask_layer<'a>(
    mesh: &ArtMesh,
    axis: &BindingAxis,
    opacity: &'a [f32],
    retained: bool,
) -> Option<(Layer, &'a [f32])> {
    let levels = axis.keys.len();
    if levels < 2
        || (multiply(mesh) && levels > 3)
        || !(additive(mesh) || multiply(mesh))
        || !safe_mask(mesh)
        || mesh.masks.is_empty()
        || opacity.is_empty()
        || !opacity.len().is_multiple_of(levels)
        || axis.keys.iter().any(|v| !v.is_finite())
        || axis.keys.windows(2).any(|pair| !matches!(pair, [a,b] if a < b))
    {
        return None;
    }
    let n = opacity.len() / levels;
    for high in [false, true] {
        let layer = effect_layer(mesh, axis, high, retained);
        let start = if high != retained { opacity.len() - n } else { 0 };
        let original = opacity.get(start..start + n)?;
        if opacity.chunks_exact(n).enumerate().all(|(i, slab)| {
            let gain = layer.slice(axis, i).0;
            slab.iter().zip(original).all(|(&v, &base)| v.is_finite() && v == base * gain)
        }) {
            return Some((layer, original));
        }
    }
    None
}

fn tiled(a: &[f32], b: &[f32], times: usize) -> bool {
    a.len().checked_mul(times) == Some(b.len())
        && (a.is_empty() || b.chunks_exact(a.len()).all(|part| part == a))
}

// The source can acquire additional switches on masks which were already
// removed from the copy. Only accept exact repetitions of the shared art.
fn same_art(a: &ArtMesh, b: &ArtMesh) -> bool {
    if a.masks.is_empty()
        || a.masks.len() >= b.masks.len()
        || !(additive(a) || multiply(a))
        || !safe_mask(a)
        || !safe_mask(b)
        || a.flags != b.flags
        || a.blend != b.blend
        || a.parent_part != b.parent_part
        || a.parent_deformer != b.parent_deformer
        || a.vertex_count != b.vertex_count
        || a.texture != b.texture
        || a.indices != b.indices
        || a.uvs != b.uvs
        || a.enabled != b.enabled
        || a.visible != b.visible
        || !b.binding.axes.starts_with(&a.binding.axes)
        || a.binding.curves != b.binding.curves
        || a.opacities.len() != a.binding.keyform_count()
        || b.opacities.len() != b.binding.keyform_count()
        || !b.masks.iter().filter(|x| a.masks.contains(x)).eq(a.masks.iter())
    {
        return false;
    }
    let Some(n) = b.opacities.len().checked_div(a.opacities.len()) else { return false };
    tiled(&a.positions, &b.positions, n)
        && tiled(&a.draw_orders, &b.draw_orders, n)
        && tiled(&a.multiply, &b.multiply, n)
        && tiled(&a.screen, &b.screen, n)
}

fn pair_axis(a: &ArtMesh, b: &ArtMesh, low: usize, high: usize) -> Option<usize> {
    if low >= high || !same_art(a, b) {
        return None;
    }
    let (mut left, mut right) = (a.opacities.as_slice(), b.opacities.as_slice());
    for (k, axis) in b.binding.axes.iter().enumerate().rev() {
        if k < low || b.binding.curve(axis.parameter).is_some() {
            return None;
        }
        let (full, prior) = mask_layer(b, axis, right, false)?;
        if k < a.binding.axes.len() {
            if k < high
                && let Some((part, old)) = mask_layer(a, axis, left, true)
                && old == prior
                && (0..axis.keys.len()).all(|j| {
                    let x = full.slice(axis, j).0;
                    let y = part.slice(axis, j).0;
                    (x + y - 1.).abs() <= f32::EPSILON
                })
            {
                return Some(k);
            }
            let (layer, original) = mask_layer(a, axis, left, false)?;
            if layer != full {
                return None;
            }
            left = original;
        }
        right = prior;
    }
    None
}

#[derive(Clone, Copy)]
struct Link {
    source: usize,
    axis: usize,
}

/// Verified links run strictly toward higher mesh indices. Each reference
/// model can stop at its own nearest known ID, including an intermediate save.
pub struct MaskSources(Vec<Option<Link>>);

impl MaskSources {
    pub fn new(model: &Model) -> Self {
        let mut links = vec![None::<Link>; model.art_meshes.len()];
        for (i, a) in model.art_meshes.iter().enumerate().rev() {
            if a.masks.is_empty() || !(multiply(a) || additive(a)) {
                continue;
            }
            let mut j = i + 1;
            let mut high = a.binding.axes.len();
            while let Some(b) = model.art_meshes.get(j) {
                let next = links.get(j).copied().flatten();
                let low = next.map_or(0, |e| e.axis + 1);
                if let Some(axis) = pair_axis(a, b, low, high) {
                    if let Some(slot) = links.get_mut(i) {
                        *slot = Some(Link { source: j, axis });
                    }
                    break;
                }
                let Some(e) = next else { break };
                high = high.min(e.axis);
                j = e.source;
            }
        }
        Self(links)
    }

    pub fn resolve(&self, copy: usize, mut known: impl FnMut(usize) -> bool) -> Option<usize> {
        let mut i = copy;
        while let Some(&Some(link)) = self.0.get(i) {
            i = link.source;
            if known(i) {
                return Some(i);
            }
        }
        None
    }
}

/// Immediate verified source of a shared light or shadow layer.
pub fn mask_source(model: &Model, copy: usize) -> Option<usize> {
    MaskSources::new(model).resolve(copy, |_| true)
}
