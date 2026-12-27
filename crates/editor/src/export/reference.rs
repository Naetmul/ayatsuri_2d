//! Optional runtime files from a matching published model.
//! The reference supplies packaging and existing textures. Keyforms,
//! positions, bindings, visibility, hierarchy and physics edits always
//! come from the session. No published moc is ever copied into the output.
use super::mesh_links::Links;
use super::validation::PositionReference;
use ayatsuri_core::mesh_ids::MeshIdMap;
use ayatsuri_format::model::Model;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub(super) struct Reference {
    pub positions: PositionReference,
    pub manifest: (Value, Vec<u8>),
    pub textures: Vec<(String, Vec<u8>)>,
    pub expressions: Vec<(String, String, Vec<u8>)>,
    pub user_data: Option<(String, Vec<u8>)>,
    pub physics: Option<Vec<u8>>,
    pub display: Option<(Value, Vec<u8>)>,
    pub groups: Option<Vec<Value>>,
    pub hit_areas: Option<Value>,
    settings: Option<Settings>,
}

struct Settings {
    file: String,
    doc: Value,
    original: Option<Vec<u8>>,
    icon: Option<(String, Vec<u8>)>,
}

fn read_file(root: &Path, rel: &str, suffix: &str) -> Result<Vec<u8>, String> {
    if !rel.ends_with(suffix) || rel.contains([':', '\\']) {
        return Err(format!("Unexpected reference file {rel}"));
    }
    let path = super::inside(root, rel).ok_or_else(|| format!("Invalid path {rel}"))?;
    let path = path.canonicalize().map_err(|e| format!("{rel}: {e}"))?;
    if !path.starts_with(root) || !path.is_file() {
        return Err(format!("Invalid reference {rel}"));
    }
    std::fs::read(&path).map_err(|e| format!("{rel}: {e}"))
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str, String> {
    value.get(key).and_then(Value::as_str).ok_or_else(|| format!("Missing string {key}"))
}

fn parse(data: &[u8]) -> Result<Value, String> {
    serde_json::from_slice(data.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(data))
        .map_err(|e| e.to_string())
}

fn close_physics(a: &Value, b: &Value, in_position: bool) -> bool {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter().all(|(k, v)| {
                    y.get(k).is_some_and(|w| {
                        close_physics(
                            v,
                            w,
                            k == "Position" || (in_position && (k == "X" || k == "Y")),
                        )
                    })
                })
        }
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(v, w)| close_physics(v, w, false))
        }
        (Value::Number(x), Value::Number(y)) => {
            let (Some(x), Some(y)) = (x.as_f64(), y.as_f64()) else { return false };
            let (x, y) = (x as f32, y as f32);
            // Cubism rounds the initial positions in its JSON. Accept one
            // unit in the last place here only, never a different parameter.
            x.is_finite()
                && y.is_finite()
                && (x == y || (in_position && x.to_bits().abs_diff(y.to_bits()) == 1))
        }
        _ => a == b,
    }
}

/// A different traversal order of the part tree can reorder the table.
/// Never reuse the published file if a name, group or pairing was edited.
pub(super) fn same_display(a: &Value, b: &Value) -> bool {
    fn sorted(mut v: Value) -> Value {
        if let Some(parts) = v.get_mut("Parts").and_then(Value::as_array_mut) {
            parts.sort_by(|x, y| x["Id"].as_str().cmp(&y["Id"].as_str()));
        }
        v
    }
    sorted(a.clone()) == sorted(b.clone())
}

/// Both the live session and a reopened copy can refer to a bundle that
/// already uses the current IDs or predates a generated mask. Resolve the
/// available source keys first. Matching below still requires every other
/// mesh and the exact partner of each complementary mask.
pub(super) fn active_ids(
    model: &Model,
    original: &Model,
    ids: &MeshIdMap,
) -> Result<MeshIdMap, String> {
    if ids.is_empty() {
        return Ok(MeshIdMap::default());
    }
    ids.inverse().validate(model)?;
    let present: HashSet<_> = original.art_meshes.iter().map(|m| m.id.as_str()).collect();
    let active =
        MeshIdMap::new(ids.rows().into_iter().filter(|(key, _)| present.contains(key.as_str())))?;
    active.validate(original)?;
    Ok(active)
}

/// A bundle may predate the editor's complementary mask. Only that
/// verified helper may have an explicit rename with no older source.
fn bundle_ids(
    model: &Model,
    original: &Model,
    supplied: Option<&MeshIdMap>,
    history: &MeshIdMap,
) -> Result<MeshIdMap, String> {
    let ids = supplied.unwrap_or(history);
    let active = active_ids(model, original, ids)?;
    if supplied.is_some() && active.len() != ids.len() {
        let present: HashSet<_> = original.art_meshes.iter().map(|m| m.id.as_str()).collect();
        let sources = ayatsuri_core::visibility::MaskSources::new(model);
        let generated: HashSet<_> = model
            .art_meshes
            .iter()
            .enumerate()
            .filter(|(index, m)| {
                !present.contains(m.id.as_str()) && sources.resolve(*index, |_| true).is_some()
            })
            .map(|(_, m)| m.id.as_str())
            .collect();
        for (from, to) in ids.pairs() {
            if !present.contains(from) && !generated.contains(to) {
                return Err(format!("Unknown reference mesh ID {from:?}"));
            }
        }
    }
    Ok(active)
}

/// A complementary light or shadow pair uses the same artwork twice. Only the
/// verified partner can supply the new mesh's reference page and UVs. All
/// original IDs must still appear exactly once, with no other additions.
fn reference_meshes<'a>(
    model: &Model,
    original: &'a Model,
    active: &MeshIdMap,
) -> Result<Vec<&'a ayatsuri_format::model::ArtMesh>, String> {
    let meshes: HashMap<_, _> =
        original.art_meshes.iter().map(|m| (active.resolve(&m.id), m)).collect();
    let sources = ayatsuri_core::visibility::MaskSources::new(model);
    let ids: HashSet<_> = model.art_meshes.iter().map(|m| m.id.as_str()).collect();
    if meshes.len() != original.art_meshes.len()
        || ids.len() != model.art_meshes.len()
        || meshes.keys().any(|id| !ids.contains(id))
    {
        return Err("Missing or duplicate reference mesh".into());
    }
    model
        .art_meshes
        .iter()
        .enumerate()
        .map(|(i, m)| {
            meshes
                .get(m.id.as_str())
                .copied()
                .or_else(|| {
                    let other = sources.resolve(i, |j| {
                        model.art_meshes.get(j).is_some_and(|a| meshes.contains_key(a.id.as_str()))
                    })?;
                    meshes.get(model.art_meshes.get(other)?.id.as_str()).copied()
                })
                .ok_or_else(|| format!("Missing mesh {}", m.id))
        })
        .collect()
}

impl Reference {
    pub fn add_settings(
        &mut self,
        job: &mut super::Job,
        dir: &Path,
        manifest: &Value,
    ) -> Result<(), String> {
        let Some(mut settings) = self.settings.take() else { return Ok(()) };
        let output = manifest
            .pointer("/FileReferences/Expressions")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        let changed =
            super::mesh_links::expression_hotkeys(&mut settings.doc, &self.expressions, output)?;
        let bytes = match settings.original {
            Some(bytes) if !changed => bytes,
            _ => serde_json::to_vec_pretty(&settings.doc).map_err(|e| e.to_string())?,
        };
        if let Some((file, icon)) = settings.icon {
            job.add(dir.join(file), &icon);
        }
        job.add(dir.join(settings.file), &bytes);
        Ok(())
    }

    pub fn open(
        path: &Path,
        dir: &Path,
        model: &mut Model,
        pngs: &[Vec<u8>],
        session: &crate::session::Session,
        opt: &super::Options,
        migration: &super::Migration,
    ) -> Result<Self, String> {
        if !path.file_name().is_some_and(|s| s.to_string_lossy().ends_with(".model3.json")) {
            return Err("Select a reference .model3.json file".into());
        }
        let path = path.canonicalize().map_err(|e| e.to_string())?;
        let root = super::validation::reference_root(&path, dir)?;
        let manifest_bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
        let manifest = parse(&manifest_bytes)?;
        let refs =
            manifest.get("FileReferences").ok_or("No FileReferences in the reference model")?;
        let raw = read_file(root, text(refs, "Moc")?, ".moc3")?;
        let original = ayatsuri_import::from_moc3(&raw).map_err(|e| e.to_string())?;
        let ids = migration.reference_ids.as_ref().unwrap_or(session.mesh_id_changes());
        let active = bundle_ids(
            model,
            &original,
            migration.reference_ids.as_ref(),
            session.mesh_id_changes(),
        )?;
        let c = original.canvas;
        let m = model.canvas;
        if [m.width, m.height, m.origin_x, m.origin_y, m.pixels_per_unit]
            != [c.width, c.height, c.origin_x, c.origin_y, c.pixels_per_unit]
        {
            return Err("The reference and project have different canvas settings.".into());
        }
        let matches = reference_meshes(model, &original, &active)?;
        let mut slots = HashMap::new();
        for (mesh, other) in model.art_meshes.iter_mut().zip(matches) {
            if mesh.indices != other.indices
                || mesh.uvs.len() != other.uvs.len()
                || mesh
                    .uvs
                    .iter()
                    .zip(&other.uvs)
                    .any(|(a, b)| !a.is_finite() || !b.is_finite() || (a - b).abs() > 0.000001)
            {
                return Err(format!(
                    "The geometry or atlas layout differs for {}. Use normal export for edited art.",
                    mesh.id
                ));
            }
            if slots.insert(other.texture, mesh.texture).is_some_and(|v| v != mesh.texture) {
                return Err("Reference texture pages differ".into());
            }
            // Decimal XML can round a UV by one unit in the last place.
            mesh.texture = other.texture;
            mesh.uvs.clone_from(&other.uvs);
        }
        let mut refdata = Self {
            positions: PositionReference { model: original, ids: active },
            manifest: (manifest.clone(), manifest_bytes),
            textures: Vec::new(),
            expressions: Vec::new(),
            user_data: None,
            physics: None,
            display: None,
            groups: None,
            hit_areas: manifest.get("HitAreas").cloned(),
            settings: None,
        };
        let mut used = HashSet::new();
        let mut load = |name: &str, suffix: &str| -> Result<Vec<u8>, String> {
            if !used.insert(name.to_lowercase()) {
                return Err(format!("Duplicate output path {name}"));
            }
            read_file(root, name, suffix)
        };
        let pages = refs.get("Textures").and_then(Value::as_array).ok_or("Missing textures")?;
        if pages.len() != pngs.len() || slots.len() != pages.len() {
            return Err("Reference texture count differs".into());
        }
        for (index, entry) in pages.iter().enumerate() {
            let rel = entry.as_str().ok_or("Expected a texture file name")?;
            let bytes = load(rel, ".png")?;
            let slot = *slots.get(&(index as u32)).ok_or("Unmatched atlas")? as usize;
            let input = pngs.get(slot).ok_or("Missing texture slot")?;
            let from_project = session
                .cmo3_cache
                .get()
                .and_then(|c| c.atlas.as_ref())
                .and_then(|c| c.get(slot))
                .is_some_and(|&(len, hash)| {
                    len == input.len() && ayatsuri_import::cmo3_hash(input) == hash
                });
            check_art(input, &bytes, from_project)?;
            refdata.textures.push((rel.to_owned(), bytes));
        }
        if opt.expressions
            && let Some(values) = refs.get("Expressions").and_then(Value::as_array)
        {
            for e in values {
                let name = text(e, "Name")?;
                let file = text(e, "File")?;
                let bytes = load(file, ".exp3.json")?;
                let doc = parse(&bytes)?;
                for row in doc
                    .get("Parameters")
                    .and_then(Value::as_array)
                    .ok_or("Missing expression parameters")?
                {
                    let id = text(row, "Id")?;
                    if refdata.positions.model.parameters.iter().any(|p| p.id == id)
                        && !model.parameters.iter().any(|p| p.id == id)
                    {
                        return Err(format!("Expression {name} depends on removed parameter {id}"));
                    }
                }
                refdata.expressions.push((name.to_owned(), file.to_owned(), bytes));
            }
        }
        let links = Links::new(ids, model);
        if let Some(file) = refs.get("UserData").and_then(Value::as_str) {
            let bytes = load(file, ".userdata3.json")?;
            let mut doc = parse(&bytes)?;
            let changed = links.user_data(&mut doc)?;
            refdata.user_data = Some((
                file.to_owned(),
                if changed { ayatsuri_import::cubism_json(&doc) } else { bytes },
            ));
        }
        if migration.vtube {
            let name = path.file_name().and_then(|s| s.to_str()).ok_or("Invalid model name")?;
            let stem = name.strip_suffix(".model3.json").ok_or("Expected .model3.json")?;
            let output_name = super::safe(&opt.name);
            let bytes = load(&format!("{stem}.vtube.json"), ".vtube.json")?;
            let mut doc = parse(&bytes)?;
            let references =
                doc.get_mut("FileReferences").ok_or("Missing VTube Studio FileReferences")?;
            if text(references, "Model")? != name {
                return Err("The VTube Studio settings refer to a different model".into());
            }
            let icon = if let Some(icon) =
                references.get("Icon").and_then(Value::as_str).filter(|s| !s.is_empty())
            {
                let ext = icon.rsplit_once('.').map(|(_, ext)| ext).unwrap_or_default();
                if !matches!(ext.to_ascii_lowercase().as_str(), "jpg" | "jpeg" | "png") {
                    return Err("Invalid VTube Studio icon".into());
                }
                Some((icon.into(), load(icon, &format!(".{ext}"))?))
            } else {
                None
            };
            *references.get_mut("Model").ok_or("Missing VTube Studio Model")? =
                Value::String(format!("{output_name}.model3.json"));
            let changed = links.vtube(&mut doc)?;
            refdata.settings = Some(Settings {
                file: format!("{output_name}.vtube.json"),
                doc,
                original: (!changed && output_name == stem).then_some(bytes),
                icon,
            });
        }
        if let Some(file) = refs.get("DisplayInfo").and_then(Value::as_str) {
            let bytes = load(file, ".cdi3.json")?;
            refdata.display = Some((parse(&bytes)?, bytes));
        }
        if opt.physics
            && let Some(file) = refs.get("Physics").and_then(Value::as_str)
            && let Some(rig) = &model.physics
        {
            let bytes = load(file, ".physics3.json")?;
            let original = parse(&bytes)?;
            let current = ayatsuri_import::to_physics3(rig);
            let generated = parse(&current)?;
            if original == generated
                || (session.cmo3_cache.get().and_then(|c| c.physics.as_ref()) == Some(&current)
                    && close_physics(&original, &generated, false))
            {
                refdata.physics = Some(bytes);
            } else {
                log::info!("reference: edited physics, writing the current rig");
            }
        }
        refdata.groups = manifest
            .get("Groups")
            .filter(|g| !g.is_null())
            .map(|g| g.as_array().cloned().ok_or("Invalid reference Groups"))
            .transpose()?;
        links.manifest(refdata.groups.as_deref_mut(), refdata.hit_areas.as_mut())?;
        Ok(refdata)
    }
}

// The published texture can contain colour bleed in clear pixels.
// Refuse unrelated or edited paintings even when they share a topology.
fn check_art(src: &[u8], published: &[u8], from_project: bool) -> Result<(), String> {
    if src == published {
        return Ok(());
    }
    let size = ayatsuri_import::image_size(src).map_err(|e| e.to_string())?;
    if size != ayatsuri_import::image_size(published).map_err(|e| e.to_string())?
        || u64::from(size.0) * u64::from(size.1) > 128 * 1024 * 1024
    {
        return Err("Atlas dimensions differ or exceed the comparison limit".into());
    }
    let image = |data: &[u8]| {
        image::load_from_memory(data).map(|i| i.into_rgba8()).map_err(|e| e.to_string())
    };
    let a = image(src)?;
    let b = image(published)?;
    // Compare premultiplied channels. The editor cache and the published
    // atlas may use different padding, colour bleed and alpha rounding.
    // Never apply tolerances to a page edited in this session.
    let mut max_delta = 0u32;
    let mut sum = 0u64;
    let mut painted = 0u64;
    for (a, b) in a.pixels().zip(b.pixels()) {
        let (x, y) = (u32::from(a[3]), u32::from(b[3]));
        if x == 0 && y == 0 {
            continue;
        }
        painted += 1;
        let mut delta = x.abs_diff(y) * 255;
        for i in 0..3 {
            delta = delta.max((u32::from(a[i]) * x).abs_diff(u32::from(b[i]) * y));
        }
        sum += u64::from(delta);
        max_delta = max_delta.max(delta);
    }
    // Eight levels at any pixel, 0.05 levels on average over visible art.
    if (!from_project && max_delta > 0) || max_delta > 8 * 255 || sum * 20 > painted * 255 {
        return Err("Atlas artwork differs. Use normal export for edited art.".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_verified_complement_can_be_absent_from_the_reference() {
        check_mask_reference(false);
        check_mask_reference(true);
    }

    fn check_mask_reference(multiply: bool) {
        use ayatsuri_core::{
            edit::{Target, create_parameter},
            visibility,
        };
        use ayatsuri_import::{Blend, Document, Layer};
        let layers = ["Light", "Face", "Accessory"]
            .into_iter()
            .map(|name| Layer {
                name: name.into(),
                groups: vec![],
                x: 0,
                y: 0,
                width: 8,
                height: 8,
                rgba: vec![255; 8 * 8 * 4],
                visible: true,
                opacity: 1.,
                clip_to_below: false,
                blend: Blend::NORMAL,
            })
            .collect();
        let mut base = ayatsuri_import::from_layers(&Document {
            width: 16,
            height: 16,
            layers,
            folders: vec![],
        })
        .unwrap()
        .model;
        create_parameter(&mut base, "Fade".into(), 0., 0., 1.).unwrap();
        base.art_meshes[0].masks = vec![1, 2];
        use ayatsuri_format::model::flags;
        base.art_meshes[0].flags =
            if multiply { flags::BLEND_MULTIPLICATIVE } else { flags::BLEND_ADDITIVE };
        let mut current = base.clone();
        visibility::bind(
            &mut current,
            &[Target::ArtMesh(2)],
            0,
            visibility::Operation::Create {
                options: visibility::Options {
                    show_at_max: false,
                    collapse_from: Some(0.8),
                    fade_additive: !multiply,
                },
                fade_multiply: multiply,
            },
        )
        .unwrap();
        assert_eq!(visibility::mask_source(&current, 0), Some(1));
        let ids = MeshIdMap::new([
            (current.art_meshes[0].id.clone(), "ReducedLight".into()),
            (current.art_meshes[1].id.clone(), "Light".into()),
        ])
        .unwrap();
        ids.apply(&mut current).unwrap();
        let old = base;
        let active = bundle_ids(&current, &old, Some(&ids), &Default::default()).unwrap();
        assert_eq!(active.len(), 1);
        let meshes = reference_meshes(&current, &old, &active).unwrap();
        assert_eq!(active.resolve(&meshes[0].id), "Light");
        assert_eq!(active.resolve(&meshes[1].id), "Light");
        assert!(std::ptr::eq(meshes[0], meshes[1]));
        let already_changed = current.clone();
        let applied = bundle_ids(&current, &already_changed, None, &ids).unwrap();
        assert!(applied.is_empty());
        assert!(reference_meshes(&current, &already_changed, &applied).is_ok());
        if multiply {
            let mut twice = current.clone();
            let second = create_parameter(&mut twice, "OtherFade".into(), 0., 0., 1.).unwrap();
            let keep = twice.art_meshes[0].masks[0] as usize;
            visibility::bind(
                &mut twice,
                &[Target::ArtMesh(keep)],
                second,
                visibility::Operation::Create {
                    options: visibility::Options { show_at_max: true, ..Default::default() },
                    fade_multiply: true,
                },
            )
            .unwrap();
            let after = reference_meshes(&twice, &old, &active).unwrap();
            assert!(after[..3].iter().all(|m| std::ptr::eq(*m, after[2])));
            let interim = reference_meshes(&twice, &already_changed, &applied).unwrap();
            assert!(std::ptr::eq(interim[0], &already_changed.art_meshes[0]));
            assert!(std::ptr::eq(interim[1], &already_changed.art_meshes[1]));
            assert!(std::ptr::eq(interim[2], &already_changed.art_meshes[1]));
            twice.art_meshes[1].uvs[0] += 0.25;
            assert!(reference_meshes(&twice, &old, &active).is_err());
        }
        let stale = MeshIdMap::new([("Typo".into(), "Light".into())]).unwrap();
        assert!(bundle_ids(&current, &already_changed, Some(&stale), &ids).is_err());
        let bogus = MeshIdMap::new([("Missing".into(), "Nonexistent".into())]).unwrap();
        assert!(active_ids(&current, &old, &bogus).is_err());
        current.art_meshes[0].positions[0] += 0.1;
        assert!(reference_meshes(&current, &old, &active).is_err());
    }

    #[test]
    fn reject_changed_art_and_allow_edge_rounding_only_on_cached_pages() {
        fn image_with_pixel(red: u8, alpha: u8) -> Vec<u8> {
            let mut img = image::RgbaImage::from_pixel(16, 16, image::Rgba([64, 48, 20, 255]));
            img.put_pixel(0, 0, image::Rgba([red, 48, 20, alpha]));
            let mut buf = std::io::Cursor::new(Vec::new());
            img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
            buf.into_inner()
        }
        let base = image_with_pixel(64, 255);
        assert!(check_art(&base, &image_with_pixel(65, 255), true).is_ok());
        assert!(check_art(&base, &image_with_pixel(65, 255), false).is_err());
        assert!(check_art(&base, &image_with_pixel(128, 255), true).is_err());
        assert!(check_art(&base, &image_with_pixel(64, 0), true).is_err());
        assert!(check_art(&image_with_pixel(64, 0), &image_with_pixel(255, 0), false).is_ok());
    }
    #[test]
    fn preserve_rounding_not_edits() {
        assert!(close_physics(
            &json!({"Position":{"Y":52.1}}),
            &json!({"Position":{"Y":52.10000228881836}}),
            false
        ));
        assert!(!close_physics(&json!({"Delay":52.1}), &json!({"Delay":52.10000228881836}), false));
        assert!(!close_physics(
            &json!({"Position":{"Y":52.1}}),
            &json!({"Position":{"Y":52.4}}),
            false
        ));
    }
}
