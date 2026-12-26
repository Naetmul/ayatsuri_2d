//! Edit only documented mesh-reference fields. A valid ID can itself be
//! "ArtMesh", or the name of a group, parameter, file or hotkey.
use ayatsuri_core::mesh_ids::MeshIdMap;
use ayatsuri_format::model::Model;
use serde_json::Value;
use std::collections::HashSet;

pub(super) struct Links<'a> {
    ids: &'a MeshIdMap,
    current: HashSet<&'a str>,
}

impl<'a> Links<'a> {
    pub fn new(ids: &'a MeshIdMap, model: &'a Model) -> Self {
        Self { ids, current: model.art_meshes.iter().map(|m| m.id.as_str()).collect() }
    }

    fn id(&self, v: &mut Value) -> Result<bool, String> {
        let Value::String(s) = v else { return Err("Missing ArtMesh ID".into()) };
        let target = self.ids.resolve(s);
        if !self.current.contains(target) {
            return Err(format!("Unknown ArtMesh ID {s}"));
        }
        if target == s {
            return Ok(false);
        }
        *s = target.to_owned();
        Ok(true)
    }

    fn field(&self, v: &mut Value, key: &str) -> Result<bool, String> {
        self.id(v.get_mut(key).ok_or_else(|| format!("Missing ArtMesh field {key}"))?)
    }

    pub fn user_data(&self, doc: &mut Value) -> Result<bool, String> {
        let rows =
            doc.get_mut("UserData").and_then(Value::as_array_mut).ok_or("Invalid user data")?;
        let mut changed = false;
        for row in rows {
            if row.get("Target").and_then(Value::as_str).ok_or("Missing user data target")?
                == "ArtMesh"
            {
                changed |= self.field(row, "Id")?;
            }
        }
        Ok(changed)
    }

    pub fn manifest(
        &self,
        groups: Option<&mut [Value]>,
        hits: Option<&mut Value>,
    ) -> Result<(), String> {
        for group in groups.into_iter().flatten() {
            if group.get("Target").and_then(Value::as_str) == Some("ArtMesh") {
                for id in group
                    .get_mut("Ids")
                    .and_then(Value::as_array_mut)
                    .ok_or("Invalid ArtMesh group IDs")?
                {
                    self.id(id)?;
                }
            }
        }
        if let Some(areas) = hits {
            for area in areas.as_array_mut().ok_or("Invalid HitAreas")? {
                self.field(area, "Id")?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn mesh_ids_only_change_at_mesh_links() {
        let ids = MeshIdMap::new([("ArtMesh".into(), "Hair".into())]).unwrap();
        let links = Links { ids: &ids, current: HashSet::from(["Hair", "Ear"]) };
        let mut data = json!({"UserData":[
            {"Target":"ArtMesh","Id":"ArtMesh","Value":"ArtMesh"},
            {"Target":"Parameter","Id":"ArtMesh"}
        ]});
        assert!(links.user_data(&mut data).unwrap());
        assert_eq!(data["UserData"][0], json!({"Target":"ArtMesh","Id":"Hair","Value":"ArtMesh"}));
        assert_eq!(data["UserData"][1]["Id"], "ArtMesh");
        assert!(!links.user_data(&mut data).unwrap());
        let mut hits = json!([{"Id":"ArtMesh","Name":"ArtMesh"}]);
        let mut groups = [
            json!({"Target":"ArtMesh","Ids":["ArtMesh"]}),
            json!({"Target":"Parameter","Ids":["ArtMesh"]}),
        ];
        links.manifest(Some(&mut groups), Some(&mut hits)).unwrap();
        assert_eq!(groups[0]["Ids"][0], "Hair");
        assert_eq!(groups[1]["Ids"][0], "ArtMesh");
        assert_eq!(hits[0], json!({"Id":"Hair","Name":"ArtMesh"}));
        assert!(
            links.user_data(&mut json!({"UserData":[{"Target":"ArtMesh","Id":"Other"}]})).is_err()
        );
    }
}
