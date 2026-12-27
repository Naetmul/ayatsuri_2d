//! Re-key meshes without changing display names or moving drawables.
//! The session keeps the source IDs for the entire edit/undo history.
use crate::session::Session;
use ayatsuri_core::{Puppet, mesh_ids::MeshIdMap};
use ayatsuri_format::model::Model;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileMap {
    version: u32,
    meshes: Vec<Row>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    from: String,
    to: String,
}

/// Use rows instead of JSON object keys to reject duplicate source IDs.
pub fn decode(bytes: &[u8]) -> Result<MeshIdMap, String> {
    decode_for(bytes, None)
}

fn decode_for(bytes: &[u8], exported: Option<&Model>) -> Result<MeshIdMap, String> {
    let doc: FileMap = serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
        .map_err(|e| e.to_string())?;
    if doc.version != 1 {
        return Err("Unknown ArtMesh ID map version".into());
    }
    // MeshIdMap normalizes away identity rows. Verify every stated
    // destination first, including an unchanged ID from an unrelated file.
    if let Some(model) = exported {
        let ids: std::collections::HashSet<_> =
            model.art_meshes.iter().map(|m| m.id.as_str()).collect();
        if let Some(row) = doc.meshes.iter().find(|r| !ids.contains(r.to.as_str())) {
            return Err(format!("Unknown exported mesh ID {:?}", row.to));
        }
    }
    MeshIdMap::new(doc.meshes.into_iter().map(|r| (r.from, r.to)))
}

pub fn encode(ids: &MeshIdMap) -> Result<Vec<u8>, String> {
    let meshes = ids.rows().into_iter().map(|(from, to)| Row { from, to }).collect();
    serde_json::to_vec_pretty(&FileMap { version: 1, meshes }).map_err(|e| e.to_string())
}

pub fn read(path: &Path) -> Result<MeshIdMap, String> {
    decode(&std::fs::read(path).map_err(|e| e.to_string())?)
}

/// A comparison map targets the existing export. Use the ordinary
/// reader above for rename plans that introduce new IDs.
pub fn read_for_comparison(path: &Path, exported: &Model) -> Result<MeshIdMap, String> {
    decode_for(&std::fs::read(path).map_err(|e| e.to_string())?, Some(exported))
}

pub fn write_new(path: &Path, ids: &MeshIdMap) -> Result<(), String> {
    use std::io::Write;
    let bytes = encode(ids)?;
    let mut file = std::fs::File::create_new(path).map_err(|e| e.to_string())?;
    if let Err(e) = file.write_all(&bytes).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(e.to_string());
    }
    Ok(())
}

/// The ID map is applied to model data by the core. Project-only state is
/// kept here because undo and redo replace a Model, not the whole session.
impl Session {
    pub fn mesh_id_changes(&self) -> &MeshIdMap {
        &self.mesh_ids
    }

    /// Mesh creation in the core knows only the live model. Protect the
    /// source keys needed for interpolation, plus renamed meshes kept for
    /// undo, before importing layers, pasting or adding helper masks.
    pub(crate) fn protect_new_mesh_ids(&self, next: &mut Model) -> Result<(), String> {
        use std::collections::HashSet;
        let current = &self.puppet.model().art_meshes;
        if self.mesh_ids.is_empty() || next.art_meshes.len() <= current.len() {
            return Ok(());
        }
        let existing: HashSet<_> = current.iter().map(|m| m.id.as_str()).collect();
        let reserved: HashSet<_> = self.mesh_ids.pairs().flat_map(|(a, b)| [a, b]).collect();
        let mut taken: HashSet<_> = next.art_meshes.iter().map(|m| m.id.clone()).collect();
        taken.extend(reserved.iter().copied().map(str::to_owned));
        let rows = next
            .art_meshes
            .iter()
            .filter(|m| !existing.contains(m.id.as_str()) && reserved.contains(m.id.as_str()))
            .map(|m| (m.id.clone(), crate::session::free_id("ArtMesh", &mut taken)));
        let changes = MeshIdMap::new(rows)?;
        if !changes.is_empty() {
            changes.apply(next)?;
        }
        Ok(())
    }

    pub(crate) fn follow_mesh_renames(&mut self, ids: &MeshIdMap) -> Result<(), String> {
        let combined = self.mesh_ids.then(ids)?;
        if let Some(set) = &mut self.solo {
            for (from, to) in ids.pairs() {
                if set.remove(from) {
                    set.insert(to.to_owned());
                }
            }
        }
        for (from, to) in ids.pairs() {
            if let Some(color) = self.mesh_colors.remove(from) {
                self.mesh_colors.insert(to.to_owned(), color);
            }
        }
        for key in &mut self.cubism_keep.locked_meshes {
            ids.update(key);
        }
        for animation in &mut self.animations {
            for controller in &mut animation.controllers {
                ids.update(&mut controller.start.mesh);
                if let Some(end) = &mut controller.end {
                    ids.update(&mut end.mesh);
                }
            }
        }
        for (target, _, members) in self.model_groups.iter_mut().flatten() {
            if target == "ArtMesh" {
                for key in members {
                    ids.update(key);
                }
            }
        }
        self.art_by_page = std::mem::take(&mut self.art_by_page)
            .into_iter()
            .map(|((mut id, page), art)| {
                ids.update(&mut id);
                ((id, page), art)
            })
            .collect();
        self.mesh_ids = combined;
        Ok(())
    }

    /// Apply original interpolation samples by source ID to a throwaway
    /// copy only. Namespaces of deformers and meshes can overlap.
    pub(crate) fn apply_source_curves(&self, model: &mut Model) -> Result<usize, String> {
        let Some(cache) = self.cmo3_cache.get() else { return Ok(0) };
        if self.mesh_ids.is_empty() {
            return Ok(cache.curves.apply(model));
        }
        // Deleting a renamed mesh must not prevent normal export. Keep
        // its mapping for undo, but only look up surviving source curves.
        let live: std::collections::HashSet<_> =
            model.art_meshes.iter().map(|m| m.id.as_str()).collect();
        let active = MeshIdMap::new(
            self.mesh_ids.rows().into_iter().filter(|(_, to)| live.contains(to.as_str())),
        )?;
        active.inverse().apply(model)?;
        let n = cache.curves.apply(model);
        active.apply(model)?;
        Ok(n)
    }

    pub fn validate_mesh_ids(&self, ids: &MeshIdMap) -> Result<MeshIdMap, String> {
        ids.validate(self.puppet.model())?;
        self.mesh_ids.then(ids)
    }

    pub(crate) fn change_mesh_id(&mut self, index: usize, id: &str) -> Result<(), String> {
        let mesh = self.puppet.model().art_meshes.get(index).ok_or("Unknown mesh")?;
        let ids = MeshIdMap::new([(mesh.id.clone(), id.trim().to_owned())])?;
        if !ids.is_empty() {
            self.change_mesh_ids(&ids)?;
        }
        Ok(())
    }

    pub fn change_mesh_ids(&mut self, ids: &MeshIdMap) -> Result<Verification, String> {
        self.validate_mesh_ids(ids)?;
        if ids.is_empty() {
            return Err("No ArtMesh ID changes".into());
        }
        let mut candidate = self.puppet.model().clone();
        ids.apply(&mut candidate)?;
        let result = compare(self, candidate)?;
        if !self.edit(|m| ids.apply(m).is_ok()) {
            return Err("Mesh ID edit failed".into());
        }
        Ok(result)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Verification {
    pub poses: usize,
    pub renders: usize,
    pub meshes: usize,
}

fn check_frame(a: &Puppet, b: &Puppet) -> bool {
    let n = a.model().art_meshes.len();
    if n != b.model().art_meshes.len() || a.drawables().count() != b.drawables().count() {
        return false;
    }
    // Include hidden meshes: their geometry can still supply a clip.
    for i in 0..n {
        let (Some(x), Some(y)) = (a.mesh_geometry(i), b.mesh_geometry(i)) else { return false };
        if x.positions != y.positions
            || x.uvs != y.uvs
            || x.indices != y.indices
            || x.texture != y.texture
            || a.mesh_draw_order_value(i) != b.mesh_draw_order_value(i)
        {
            return false;
        }
    }
    a.drawables().zip(b.drawables()).all(|(x, y)| {
        x.mesh == y.mesh
            && x.flags == y.flags
            && x.opacity == y.opacity
            && x.color == y.color
            && x.blend == y.blend
            && x.masks == y.masks
            && x.clip_and == y.clip_and
    })
}

/// Exercise live, rest and moving poses on two independent puppets.
/// Exact comparisons are appropriate: no floating point value was edited.
fn compare(s: &Session, candidate: Model) -> Result<Verification, String> {
    let mut a = Puppet::new(s.puppet.model().clone());
    let mut b = Puppet::new(candidate);
    let mut stats = Verification { poses: 0, renders: 0, meshes: a.model().art_meshes.len() };
    let canvas = a.model().canvas;
    let h = canvas.height / canvas.width.max(1.);
    let width = (192.0 / h.max(1.)).clamp(1., 192.) as usize;
    for pose in 0..10 {
        for (i, p) in s.puppet.model().parameters.iter().enumerate() {
            let v = match pose {
                0 => s.puppet.value(i),
                1 => p.default,
                2 => p.min,
                3 => p.max,
                _ => p.min + (p.max - p.min) * (((i % 11) * 7 + pose * 3) % 11) as f32 / 10.,
            };
            a.set_value(i, v);
            b.set_value(i, v);
        }
        if pose >= 4 {
            a.step_physics(1. / 60.);
            b.step_physics(1. / 60.);
        }
        a.update();
        b.update();
        if !check_frame(&a, &b) {
            return Err(format!("ArtMesh motion changed at pose {pose}"));
        }
        stats.poses += 1;
        if matches!(pose, 0 | 3 | 8)
            && !s.preview_tex.is_empty()
            && h.is_finite()
            && h > 0.
            && h <= 512.
        {
            let image = |p: &Puppet| crate::thumb::render(p, &s.preview_tex, width);
            if image(&a) != image(&b) {
                return Err(format!("ArtMesh preview changed at pose {pose}"));
            }
            stats.renders += 1;
        }
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comparison_rejects_unknown_identity_rows_before_normalizing() {
        let bytes = br#"{"version":1,"meshes":[{"from":"Other","to":"Other"}]}"#;
        assert!(decode(bytes).unwrap().is_empty());
        assert!(decode_for(bytes, Some(&Model::new())).unwrap_err().contains("Other"));
    }

    #[test]
    fn strict_json_and_exclusive_writes() {
        let ids = MeshIdMap::new([("Mesh".into(), "Forelock".into())]).unwrap();
        let bytes = encode(&ids).unwrap();
        assert_eq!(decode(&[b"\xef\xbb\xbf".as_slice(), &bytes].concat()).unwrap(), ids);
        for bad in [
            r#"{"version":2,"meshes":[]}"#,
            r#"{"version":1,"meshes":[{"from":"A","to":"B"},{"from":"A","to":"C"}]}"#,
            r#"{"version":1,"meshes":[{"from":"A","too":"B"}]}"#,
            r#"{"version":1,"meshes":[{"from":"A","to":"B","name":"Other"}]}"#,
        ] {
            assert!(decode(bad.as_bytes()).is_err());
        }
        let path = std::env::temp_dir().join(format!("ayatsuri-ids-{}.json", std::process::id()));
        write_new(&path, &ids).unwrap();
        assert!(write_new(&path, &ids.inverse()).is_err());
        assert_eq!(read(&path).unwrap(), ids);
        std::fs::remove_file(path).unwrap();
    }
}
