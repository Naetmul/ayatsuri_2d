//! Source-preserving edits are inferred from the model, not an undo log.
//! Project a proposed edit into a fresh import, then let the regular patch
//! checks reject anything else that diverges from the original structure.
use super::{Cmo3Export, HashSet, Model, json, tag_of};
use crate::cmo3::build::{Cmo3, Growth};
use ayatsuri_core::{edit::Target, visibility};

pub(super) struct CopyMesh {
    pub source: String,
    pub id: String,
    pub name: String,
    pub masks: Vec<String>,
}

pub(super) struct Axis {
    pub tag: &'static str,
    pub id: String,
    pub parameter: String,
    pub growth: Growth,
}

pub(super) struct Parent {
    pub slot: usize,
    pub name: String,
    pub child: Axis,
}

#[derive(Default)]
pub(super) struct Edits {
    pub parents: Vec<Parent>,
    pub copies: Vec<CopyMesh>,
    pub axes: Vec<Axis>,
}

impl Edits {
    pub fn len(&self) -> usize {
        self.copies.len() + self.axes.len() + self.parents.len()
    }

    fn copies(&mut self, base: &mut Cmo3, x: &Cmo3Export) -> Result<(), String> {
        let was = &mut base.imported.model;
        let now = x.model;
        if now.art_meshes.len() <= was.art_meshes.len() {
            return Ok(());
        }
        let sources = visibility::MaskSources::new(now);
        let mut ids: HashSet<_> = was.art_meshes.iter().map(|m| m.id.clone()).collect();
        for (i, m) in now.art_meshes.iter().enumerate() {
            let Some(src) = was.art_meshes.get(i) else {
                return Err("unexpected new art mesh".into());
            };
            if m.id == src.id {
                continue;
            }
            // Every descendant is cloned from the verified original graph.
            // Multiple copies are inserted in model order before that source.
            let source =
                sources.resolve(i, |j| now.art_meshes.get(j).is_some_and(|a| a.id == src.id));
            if source.is_none()
                || !ids.insert(m.id.clone())
                || m.id.trim_matches('_').is_empty()
                || !m.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            {
                return Err(format!("{} is not a matching light or shadow mask copy", m.id));
            }
            let masks: Vec<_> = m
                .masks
                .iter()
                .map(|&n| {
                    now.art_meshes.get(n as usize).map(|a| a.id.clone()).ok_or("invalid mask index")
                })
                .collect::<Result<_, _>>()?;
            let mut copy = src.clone();
            copy.id = m.id.clone();
            copy.masks
                .retain(|&n| was.art_meshes.get(n as usize).is_some_and(|a| masks.contains(&a.id)));
            let name = x.mesh_names.get(i).filter(|s| !s.is_empty()).unwrap_or(&m.id).clone();
            self.copies.push(CopyMesh {
                source: src.id.clone(),
                id: m.id.clone(),
                name: name.clone(),
                masks,
            });
            visibility::insert_mask_copy(was, i, copy).map_err(|_| "invalid mask source")?;
            if i > base.imported.mesh_names.len() {
                return Err("missing art mesh names".into());
            }
            base.imported.mesh_names.insert(i, name);
            // Hidden rows follow the same existing IDs through the insertion.
            for slot in &mut base.hidden[0] {
                if *slot as usize >= i {
                    *slot += 1;
                }
            }
        }
        Ok(())
    }

    fn extend(
        &mut self,
        was: &mut Model,
        t: Target,
        tag: &'static str,
        id: &str,
        growth: Option<Growth>,
    ) -> Result<(), String> {
        let Some(growth) = growth else {
            return Err(format!("the new axis on {id} changes existing keys"));
        };
        visibility::extend(was, t, &growth.axis, growth.layer)
            .map_err(|why| format!("cannot extend {id}: {why:?}"))?;
        let p = was.parameters.get(growth.axis.parameter as usize).ok_or("unknown parameter")?;
        self.axes.push(Axis { tag, id: id.into(), parameter: p.id.clone(), growth });
        Ok(())
    }

    // Infer only the identity parents created for opacity blend shapes.
    // Replaying each insertion also renumbers old deformer references. The
    // normal structural checks below still see every other hierarchy edit.
    fn parents(&mut self, base: &mut Cmo3, x: &Cmo3Export) -> Result<(), String> {
        use ayatsuri_format::model::DeformerKind;
        let now = x.model;
        let was = &mut base.imported.model;
        if now.deformers.len() <= was.deformers.len() {
            return Ok(());
        }
        let mut ids: HashSet<_> = was.deformers.iter().map(|d| d.id.clone()).collect();
        for (i, d) in now.deformers.iter().enumerate() {
            if was.deformers.get(i).is_some_and(|old| old.id == d.id) {
                continue;
            }
            if d.id.trim_matches('_').is_empty()
                || !d.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                || !ids.insert(d.id.clone())
            {
                return Err("invalid or reordered deformer".into());
            }
            let [axis] = d.binding.axes.as_slice() else {
                return Err("unexpected deformer axes".into());
            };
            let p =
                now.parameters.get(axis.parameter as usize).ok_or("unknown opacity parameter")?;
            let opacities = match &d.kind {
                DeformerKind::Rotation(r) => &r.opacities,
                DeformerKind::Warp(w) => &w.opacities,
                _ => return Err("unexpected deformer type".into()),
            };
            let show_at_max = opacities.first() == Some(&0.);
            let mut children = now
                .art_meshes
                .iter()
                .filter(|a| a.parent_deformer == Some(i as u32))
                .map(|a| ("CArtMeshSource", &a.id))
                .chain(
                    now.deformers
                        .iter()
                        .enumerate()
                        .filter(|(_, child)| child.parent_deformer == Some(i as u32))
                        .map(|(j, child)| (tag_of(now, j), &child.id)),
                );
            let (tag, child) = children.next().ok_or("missing opacity target")?;
            if children.next().is_some() {
                return Err("shared opacity deformer".into());
            }
            let target = if tag == "CArtMeshSource" {
                Target::ArtMesh(
                    was.art_meshes.iter().position(|a| a.id == *child).ok_or("unknown mesh")?,
                )
            } else {
                Target::Deformer(
                    was.deformers.iter().position(|a| a.id == *child).ok_or("unknown deformer")?,
                )
            };
            let slot =
                visibility::insert_opacity_parent(was, target, axis, show_at_max, d.id.clone())
                    .map_err(|why| format!("cannot add opacity parent to {child}: {why:?}"))?;
            if i != slot || !was.deformers.get(i).is_some_and(|made| json(made) == json(d)) {
                return Err(format!("{} is not an identity opacity deformer", d.id));
            }
            let name = x.deformer_names.get(i).filter(|n| !n.is_empty()).unwrap_or(&d.id).clone();
            if i > base.deformer_names.len() {
                return Err("missing deformer names".into());
            }
            base.deformer_names.insert(i, name.clone());
            for row in &mut base.hidden[2] {
                if *row as usize >= i {
                    *row += 1;
                }
            }
            self.parents.push(Parent {
                slot,
                name,
                child: Axis {
                    tag,
                    id: child.clone(),
                    parameter: p.id.clone(),
                    growth: Growth {
                        axis: axis.clone(),
                        layer: visibility::Layer::Fade { show_at_max, collapse: false },
                    },
                },
            });
        }
        Ok(())
    }

    pub fn project(base: &mut Cmo3, x: &Cmo3Export) -> Result<Self, String> {
        let mut edits = Self::default();
        edits.copies(base, x)?;
        let now = x.model;
        // Replay the edit with the ranges that were in effect when the
        // keys were added. Restore the original metadata afterwards so
        // the regular patch checks still see every change to a parameter.
        let original_parameters =
            std::mem::replace(&mut base.imported.model.parameters, now.parameters.clone());
        edits.parents(base, x)?;
        let was = &mut base.imported.model;
        for (i, d) in now.deformers.iter().enumerate() {
            let Some(old) = was.deformers.get(i) else { break };
            if d.binding.axes.len() <= old.binding.axes.len() {
                continue;
            }
            let growth = Growth::deformer(old, d);
            edits.extend(was, Target::Deformer(i), tag_of(now, i), &d.id, growth)?;
            // Rotation channels, hierarchy and non-grid data must also match.
            if !was.deformers.get(i).is_some_and(|other| json(other) == json(d)) {
                return Err(format!("{} changed outside its new axis", d.id));
            }
        }
        for (i, m) in now.art_meshes.iter().enumerate() {
            let Some(old) = was.art_meshes.get(i) else { break };
            if m.binding.axes.len() <= old.binding.axes.len() {
                continue;
            }
            let steps = Growth::mesh_axes(old, m)
                .ok_or_else(|| format!("the new axis on {} changes existing keys", m.id))?;
            for growth in steps {
                edits.extend(was, Target::ArtMesh(i), "CArtMeshSource", &m.id, Some(growth))?;
            }
            if !was.art_meshes.get(i).is_some_and(|other| json(other) == json(m)) {
                return Err(format!("{} changed outside its new axis", m.id));
            }
        }
        was.parameters = original_parameters;
        if edits.copies.iter().any(|copy| {
            [&copy.source, &copy.id]
                .into_iter()
                .any(|id| !edits.axes.iter().any(|a| a.tag == "CArtMeshSource" && a.id == *id))
        }) {
            return Err("a mask pair must add matching axes".into());
        }
        Ok(edits)
    }
}
