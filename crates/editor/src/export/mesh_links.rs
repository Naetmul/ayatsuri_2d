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

fn list<'a>(object: &'a mut Value, key: &str) -> Result<&'a mut [Value], String> {
    match object.get_mut(key) {
        None | Some(Value::Null) => Ok(&mut []),
        Some(Value::Array(rows)) => Ok(rows),
        _ => Err(format!("Expected an array at {key}")),
    }
}

/// Resolve through the expression title, after sanitising and numbering
/// the output file names. A basename alone is usable only when unique.
pub(super) fn expression_hotkeys(
    doc: &mut Value,
    source: &[(String, String, Vec<u8>)],
    exported: &[Value],
) -> Result<bool, String> {
    let mut changed = false;
    for key in list(doc, "Hotkeys")? {
        if key["Action"] != "ToggleExpression" {
            continue;
        }
        let Some(file) = key["File"].as_str().filter(|f| !f.is_empty()) else {
            continue;
        };
        if exported.is_empty() {
            return Err(crate::i18n::tr(
                "Include expressions to keep VTube Studio expression hotkeys.",
            )
            .into());
        }
        let path = file.replace('\\', "/");
        let path = path.strip_prefix("./").unwrap_or(&path);
        let mut original = source.iter().find(|(_, old, _)| old == path);
        if original.is_none() && !path.contains('/') {
            let mut candidates =
                source.iter().filter(|(_, old, _)| old.rsplit('/').next() == Some(path));
            original = candidates.next();
            if candidates.next().is_some() {
                return Err(format!("Ambiguous VTube Studio expression {file}"));
            }
        }
        let name = original.map(|(title, ..)| title);
        let mut outputs = exported
            .iter()
            .filter(|row| match name {
                Some(title) => row["Name"] == *title,
                None => row["File"] == path,
            })
            .filter_map(|row| row["File"].as_str());
        let new =
            outputs.next().ok_or_else(|| format!("Missing VTube Studio expression {file}"))?;
        if outputs.next().is_some() {
            return Err(format!("Ambiguous VTube Studio expression {file}"));
        }
        if new != file {
            key["File"] = Value::String(new.to_owned());
            changed = true;
        }
    }
    Ok(changed)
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

    fn entries(&self, obj: &mut Value, key: &str) -> Result<bool, String> {
        let mut changed = false;
        for entry in list(obj, key)? {
            changed |= if entry.is_object() { self.field(entry, "ID")? } else { self.id(entry)? };
        }
        Ok(changed)
    }

    pub fn vtube(&self, doc: &mut Value) -> Result<bool, String> {
        let mut changed = false;
        if let Some(detail) = doc.get_mut("ArtMeshDetails") {
            for key in [
                "ArtMeshesExcludedFromPinning",
                "ArtMeshesThatDeleteItemsOnDrop",
                "ArtMeshSceneLightingMultipliers",
                "ArtMeshMultiplyAndScreenColors",
            ] {
                changed |= self.entries(detail, key)?;
            }
            for group in list(detail, "ModelArtMeshGroups")? {
                changed |= self.entries(group, "Entries")?;
            }
        }
        for key in list(doc, "Hotkeys")? {
            if let Some(preset) = key.get_mut("ColorScreenMultiplyPreset") {
                changed |= self.entries(preset, "ArtMeshMultiplyAndScreenColors")?;
            }
        }
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn expression_keys_follow_final_paths_and_reject_missing_files() {
        let before = vec![
            ("A B".into(), "old.exp3.json".into(), vec![]),
            ("A/B".into(), "sub/other.exp3.json".into(), vec![]),
        ];
        let files = [
            json!({"Name":"A B","File":"expressions/A_B.exp3.json"}),
            json!({"Name":"A/B","File":"expressions/A_B_2.exp3.json"}),
        ];
        let mut doc = json!({"Hotkeys":[
            {"Action":"ToggleExpression","File":"old.exp3.json"},
            {"Action":"ToggleExpression","File":"other.exp3.json"},
            {"Action":"ToggleExpression","File":"sub\\other.exp3.json"},
            {"Action":"Other","File":"old.exp3.json"}
        ]});
        assert!(expression_hotkeys(&mut doc, &before, &[]).is_err());
        assert!(expression_hotkeys(&mut doc, &before, &files).unwrap());
        for (i, expected) in [0, 1, 1].into_iter().enumerate() {
            assert_eq!(doc["Hotkeys"][i]["File"], files[expected]["File"]);
        }
        assert_eq!(doc["Hotkeys"][3]["File"], "old.exp3.json");
        assert!(!expression_hotkeys(&mut doc, &before, &files).unwrap());
        assert!(expression_hotkeys(&mut doc, &before, &files[..1]).is_err());
        assert!(
            !expression_hotkeys(&mut json!({"Hotkeys":[{"Action":"Other"}]}), &[], &[]).unwrap()
        );
    }

    #[test]
    fn ambiguous_hotkey_targets_are_never_guessed() {
        let mut doc = json!({"Hotkeys":[{"Action":"ToggleExpression","File":"old.exp3.json"}]});
        let source = vec![
            ("A".into(), "x/old.exp3.json".into(), vec![]),
            ("B".into(), "y/old.exp3.json".into(), vec![]),
        ];
        let output =
            [json!({"Name":"A","File":"a.exp3.json"}), json!({"Name":"A","File":"b.exp3.json"})];
        assert!(expression_hotkeys(&mut doc, &source, &output).is_err());
        doc["Hotkeys"][0]["File"] = json!("x/old.exp3.json");
        assert!(expression_hotkeys(&mut doc, &source, &output).is_err());
    }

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
        let mut v = json!({
            "ArtMeshDetails":{
                "ModelArtMeshGroups":[{"ID":"ArtMesh","Name":"ArtMesh","Entries":["ArtMesh","Ear"]}],
                "ArtMeshesExcludedFromPinning":["ArtMesh"],
                "ArtMeshesThatDeleteItemsOnDrop":["ArtMesh"],
                "ArtMeshSceneLightingMultipliers":[{"ID":"ArtMesh","Value":0.5}],
                "ArtMeshMultiplyAndScreenColors":[{"ID":"ArtMesh","Value":"ArtMesh"}]
            },
            "Hotkeys":[{"Name":"ArtMesh","ColorScreenMultiplyPreset":{
                "ArtMeshMultiplyAndScreenColors":[{"ID":"ArtMesh","Value":"ArtMesh"}]}}],
            "Extra":{"ID":"ArtMesh"}
        });
        assert!(links.vtube(&mut v).unwrap());
        assert!(!links.vtube(&mut v).unwrap());
        let d = &v["ArtMeshDetails"];
        assert_eq!(
            d["ModelArtMeshGroups"][0],
            json!({"ID":"ArtMesh","Name":"ArtMesh","Entries":["Hair","Ear"]})
        );
        assert_eq!(d["ArtMeshesExcludedFromPinning"][0], "Hair");
        assert_eq!(d["ArtMeshesThatDeleteItemsOnDrop"][0], "Hair");
        assert_eq!(d["ArtMeshSceneLightingMultipliers"][0], json!({"ID":"Hair","Value":0.5}));
        assert_eq!(d["ArtMeshMultiplyAndScreenColors"][0]["ID"], "Hair");
        assert_eq!(v["Hotkeys"][0]["Name"], "ArtMesh");
        assert_eq!(
            v["Hotkeys"][0]["ColorScreenMultiplyPreset"]["ArtMeshMultiplyAndScreenColors"][0],
            json!({"ID":"Hair","Value":"ArtMesh"})
        );
        assert_eq!(v["Extra"]["ID"], "ArtMesh");
        assert!(
            links
                .vtube(&mut json!({"ArtMeshDetails":{"ArtMeshesExcludedFromPinning":["Missing"]}}))
                .is_err()
        );
        assert!(
            links.user_data(&mut json!({"UserData":[{"Target":"ArtMesh","Id":"Other"}]})).is_err()
        );
    }
}
