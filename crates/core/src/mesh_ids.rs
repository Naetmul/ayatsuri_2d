//! Art mesh IDs are runtime keys. A plan is a simultaneous substitution,
//! never a series of string replacements. Indices, including mask and glue
//! endpoints, do not move. Deformers have a separate ID namespace.
use ayatsuri_format::model::Model;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MeshIdMap {
    changes: BTreeMap<String, String>,
}

impl MeshIdMap {
    /// Keep old and new names disjoint. A name reused for another mesh
    /// would be ambiguous in an unversioned VTube Studio settings file.
    pub fn new(rows: impl IntoIterator<Item = (String, String)>) -> Result<Self, String> {
        Self::checked(rows, |_, _| false)
    }

    /// A history step can restore the exact source spelling of this mesh,
    /// even if an older editor allowed characters we no longer emit.
    pub fn history_step(
        &self,
        rows: impl IntoIterator<Item = (String, String)>,
    ) -> Result<Self, String> {
        Self::checked(rows, |from, to| self.changes.get(to).is_some_and(|id| id == from))
    }

    fn checked(
        rows: impl IntoIterator<Item = (String, String)>,
        restoring: impl Fn(&str, &str) -> bool,
    ) -> Result<Self, String> {
        let mut changes = BTreeMap::new();
        let mut targets = BTreeSet::new();
        for (from, to) in rows {
            if from.is_empty() || changes.contains_key(&from) {
                return Err(format!("Unknown or duplicate source mesh ID {from:?}"));
            }
            if from != to && !valid(&to) && !restoring(&from, &to) {
                return Err(format!("Invalid mesh ID {to:?}"));
            }
            if !targets.insert(to.clone()) {
                return Err(format!("Duplicate target mesh ID {to}"));
            }
            changes.insert(from, to);
        }
        if let Some((_, to)) = changes.iter().find(|(a, b)| a != b && changes.contains_key(*b)) {
            return Err(format!("Mesh ID is already in use: {to}"));
        }
        changes.retain(|from, to| from != to);
        Ok(Self { changes })
    }

    pub fn len(&self) -> usize {
        self.changes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    pub fn pairs(&self) -> impl Iterator<Item = (&str, &str)> {
        self.changes.iter().map(|(a, b)| (a.as_str(), b.as_str()))
    }

    pub fn rows(&self) -> Vec<(String, String)> {
        self.changes.iter().map(|(a, b)| (a.clone(), b.clone())).collect()
    }

    pub fn resolve<'a>(&'a self, id: &'a str) -> &'a str {
        self.changes.get(id).map_or(id, String::as_str)
    }

    pub fn update(&self, id: &mut String) {
        if let Some(new) = self.changes.get(id) {
            id.clone_from(new);
        }
    }

    pub fn inverse(&self) -> Self {
        Self { changes: self.changes.iter().map(|(a, b)| (b.clone(), a.clone())).collect() }
    }

    /// Compose successive edits without losing the ID expected by the
    /// original import. Undoing a rename removes the resulting identity row.
    pub fn then(&self, next: &Self) -> Result<Self, String> {
        let old = self.inverse();
        let mut changes = self.changes.clone();
        for (from, to) in next.pairs() {
            if self.changes.contains_key(from) {
                return Err(format!("Mesh ID is reserved by an earlier rename: {from}"));
            }
            changes.insert(old.resolve(from).to_owned(), to.to_owned());
        }
        Self::new(changes)
    }

    pub fn validate(&self, model: &Model) -> Result<(), String> {
        let mut ids = BTreeSet::new();
        for mesh in &model.art_meshes {
            if !ids.insert(mesh.id.as_str()) {
                return Err(format!("Duplicate mesh ID {}", mesh.id));
            }
        }
        for (from, to) in self.pairs() {
            if !ids.contains(from) {
                return Err(format!("Unknown mesh ID {from}"));
            }
            if ids.contains(to) {
                return Err(format!("Mesh ID is already in use: {to}"));
            }
        }
        Ok(())
    }

    pub fn apply(&self, model: &mut Model) -> Result<(), String> {
        self.validate(model)?;
        for mesh in &mut model.art_meshes {
            self.update(&mut mesh.id);
        }
        for path in &mut model.art_paths {
            self.update(&mut path.mesh);
        }
        for shape in &mut model.original_shapes {
            if !shape.deformer {
                self.update(&mut shape.id);
            }
        }
        Ok(())
    }
}

// Each runtime ID occupies a 64-byte, NUL-terminated slot.
pub fn valid(id: &str) -> bool {
    id.len() < 64
        && !id.trim_matches('_').is_empty()
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use ayatsuri_format::model::{ArtMesh, ArtPath, OriginalShape};

    fn plan(rows: &[(&str, &str)]) -> Result<MeshIdMap, String> {
        MeshIdMap::new(rows.iter().map(|(a, b)| (a.to_string(), b.to_string())))
    }

    fn rig() -> Model {
        Model {
            art_meshes: ["A", "B"]
                .into_iter()
                .map(|id| ArtMesh {
                    id: id.to_string(),
                    parent_part: None,
                    parent_deformer: None,
                    visible: true,
                    enabled: true,
                    texture: 0,
                    flags: 0,
                    blend: Default::default(),
                    vertex_count: 3,
                    uvs: vec![0.; 6],
                    indices: vec![0, 1, 2],
                    masks: vec![],
                    clip_group: None,
                    clip_inherit: false,
                    binding: Default::default(),
                    opacities: vec![1.],
                    draw_orders: vec![500.],
                    positions: vec![0., 0., 1., 0., 0., 1.],
                    blend_shapes: vec![],
                    multiply: vec![],
                    screen: vec![],
                    skin: None,
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn an_id_move_keeps_indices_and_only_moves_mesh_references() {
        let mut m = rig();
        m.art_meshes[1].masks.push(0);
        m.art_paths.push(ArtPath { mesh: "A".into(), ..Default::default() });
        m.original_shapes = [true, false]
            .into_iter()
            .map(|deformer| OriginalShape { deformer, id: "A".into(), ..Default::default() })
            .collect();
        let map = plan(&[("A", "HairOutline"), ("B", "HairFill")]).unwrap();
        map.apply(&mut m).unwrap();
        assert_eq!(m.art_meshes[1].masks, [0]);
        assert_eq!(m.art_paths[0].mesh, "HairOutline");
        assert_eq!(m.original_shapes[0].id, "A");
        assert_eq!(m.original_shapes[1].id, "HairOutline");
        map.inverse().apply(&mut m).unwrap();
        assert_eq!(m.art_paths[0].mesh, "A");
        assert_eq!(m.art_meshes[1].id, "B");
    }

    #[test]
    fn only_history_may_restore_a_legacy_id_on_its_own_mesh() {
        let ids = plan(&[("Hair Front", "Fringe"), ("Old", "Other")]).unwrap();
        let back = [("Fringe".to_owned(), "Hair Front".to_owned())];
        assert!(MeshIdMap::new(back.clone()).is_err());
        assert!(ids.history_step([("Other".into(), "Hair Front".into())]).is_err());
        assert!(ids.history_step([("Fringe".into(), "Unknown ID".into())]).is_err());
        let step = ids.history_step(back).unwrap();
        assert_eq!(ids.then(&step).unwrap(), plan(&[("Old", "Other")]).unwrap());
    }

    #[test]
    fn bad_or_ambiguous_ids_never_change_half_a_model() {
        for id in ["", "___", "눈", "X Y", "A/B", "X\0Z", &"A".repeat(64)] {
            assert!(plan(&[("A", id)]).is_err());
        }
        assert!(valid(&"X".repeat(63)));
        for rows in [[("A", "X"), ("A", "Y")], [("A", "X"), ("B", "X")], [("A", "B"), ("B", "A")]] {
            assert!(plan(&rows).is_err());
        }
        let mut m = rig();
        for map in [plan(&[("A", "B")]), plan(&[("A", "Hair"), ("Gone", "Eye")])] {
            assert!(map.unwrap().apply(&mut m).is_err());
            assert_eq!(m.art_meshes[0].id, "A");
        }
        let first = plan(&[("A", "Head"), ("B", "Body")]).unwrap();
        let later = plan(&[("Head", "NewHead"), ("Body", "B")]).unwrap();
        let all = first.then(&later).unwrap();
        assert_eq!(all, plan(&[("A", "NewHead")]).unwrap());
        assert_eq!(all.then(&all.inverse()).unwrap(), MeshIdMap::default());
    }
}
