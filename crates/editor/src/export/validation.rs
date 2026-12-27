//! Keep editing offsets, intentional changes relative to an older release,
//! and changes during serialization in separate result channels.
use super::{Job, Out};
use crate::session::Session;
use ayatsuri_core::mesh_ids::MeshIdMap;
use ayatsuri_format::model::Model;
use ayatsuri_import::{
    from_moc3,
    positions::{self, Pose, Report},
};
use serde::Serialize;
use std::path::Path;

#[derive(Clone, Debug, Serialize)]
pub struct EditPoints {
    pub checked: usize,
    /// Pixel offset and source ID on initial import, never a runtime warning.
    pub offsets: Vec<(f32, String)>,
}

pub struct PositionInputs {
    before: Model,
    original: Option<PositionReference>,
    current: Pose,
    edit_points: Option<EditPoints>,
}

/// Keep the unmodified baseline IDs for the comparison report.
pub(super) struct PositionReference {
    pub model: Model,
    pub ids: MeshIdMap,
}

#[derive(Debug)]
pub struct PositionChecks {
    pub edit_points: Option<EditPoints>,
    pub conversion: Result<Report, String>,
    pub reference: Option<Result<Report, String>>,
}

/// Both reference workflows pass a canonical file path. Protect its entire
/// directory, including empty subdirectories reached via aliases or `..`.
pub(super) fn reference_root<'a>(file: &'a Path, dir: &Path) -> Result<&'a Path, String> {
    let root = file.parent().ok_or("Missing reference directory")?;
    let out = dir.canonicalize().map_err(|e| e.to_string())?;
    if out.starts_with(root) || out.read_dir().map_err(|e| e.to_string())?.next().is_some() {
        return Err(crate::i18n::tr(
            "Choose an empty output directory outside the reference model.",
        )
        .into());
    }
    Ok(root)
}

pub(super) fn read_reference(path: &Path, dir: &Path) -> Result<Model, String> {
    let file = path.canonicalize().map_err(|e| e.to_string())?;
    if !file.is_file() || !file.extension().is_some_and(|s| s.eq_ignore_ascii_case("moc3")) {
        return Err("Choose a .moc3 file for position comparison".into());
    }
    reference_root(&file, dir)?;
    let bytes = std::fs::read(file).map_err(|e| e.to_string())?;
    from_moc3(&bytes).map_err(|e| e.to_string())
}

impl PositionReference {
    pub(super) fn standalone(
        model: Model,
        exported: &Model,
        supplied: Option<&MeshIdMap>,
        history: &MeshIdMap,
    ) -> Result<Self, String> {
        let ids = match supplied {
            Some(ids) => {
                positions::validate_ids(&model, exported, ids)?;
                ids.clone()
            }
            // Session history can predate this particular baseline.
            None => super::reference::active_ids(exported, &model, history)?,
        };
        Ok(Self { model, ids })
    }
}

impl PositionInputs {
    pub(super) fn new(s: &Session, before: Model, original: Option<PositionReference>) -> Self {
        let current = s
            .puppet
            .model()
            .parameters
            .iter()
            .enumerate()
            .map(|(i, p)| (p.id.clone(), s.puppet.value(i)))
            .collect();
        Self {
            before,
            original,
            current,
            edit_points: s.cmo3_cache.get().map(|c| c.edit_points.clone()),
        }
    }

    /// Pose 0 uses the defaults of each comparison's baseline. Pose 1, if
    /// different, uses the editor's values captured at export time. No live
    /// session, physics state, input file or animation is mutated here.
    pub fn evaluate(self, job: &Job) -> PositionChecks {
        let Self { before, original, current, edit_points } = self;
        let decoded = job
            .files
            .iter()
            .find_map(|(path, out)| match out {
                Out::Bytes(data) if path.extension().is_some_and(|s| s == "moc3") => Some(data),
                _ => None,
            })
            .ok_or_else(|| "Missing exported .moc3".to_owned())
            .and_then(|data| from_moc3(data).map_err(|e| e.to_string()));
        let check = |model: Model, map: &MeshIdMap| {
            let output = decoded.as_ref().map_err(Clone::clone)?;
            let mut poses = vec![Pose::new()];
            if model.parameters.iter().any(|p| current.get(&p.id).is_some_and(|v| *v != p.default))
                || output
                    .parameters
                    .iter()
                    .any(|p| current.get(&p.id).is_some_and(|v| *v != p.default))
            {
                poses.push(current.clone());
            }
            positions::compare(model, output.clone(), map, &poses)
        };
        let conversion = check(before, &MeshIdMap::default());
        let reference = original.map(|r| check(r.model, &r.ids));
        PositionChecks { edit_points, conversion, reference }
    }
}

impl PositionChecks {
    /// A project with edit-point information also benefits from seeing a
    /// successful conversion, even if no published reference was selected.
    pub fn show_report(&self) -> bool {
        self.edit_points.is_some()
            || self.reference.is_some()
            || match &self.conversion {
                Err(_) => true,
                Ok(r) => {
                    r.incomplete()
                        || !r.changed_defaults.is_empty()
                        || r.warnings().next().is_some()
                }
            }
    }

    /// Use the same derived counts as the dialog. An unavailable comparison
    /// must not be mistaken for a measured peak of zero.
    pub fn json(&self) -> serde_json::Value {
        use serde_json::json;
        fn section(result: &Result<Report, String>) -> serde_json::Value {
            match result {
                Ok(r) => json!({
                    "incomplete": r.incomplete(),
                    "matched": r.meshes.len(),
                    "peak_px": r.meshes.first().map(|d| d.max_px),
                    "over_limit": r.warnings().count(),
                    "report": r,
                }),
                Err(e) => json!({"incomplete": true, "error": e}),
            }
        }
        json!({
            "limit_px": positions::LIMIT_PX,
            "edit_points": self.edit_points,
            "conversion": section(&self.conversion),
            "reference": self.reference.as_ref().map(section),
        })
    }

    pub fn log(&self) {
        // A difference from a prior release may be the intended edit.
        for (label, level, result) in
            std::iter::once(("conversion", log::Level::Warn, &self.conversion))
                .chain(self.reference.iter().map(|r| ("reference", log::Level::Info, r)))
        {
            match result {
                Err(e) => log::warn!("moc3 {label} comparison unavailable: {e}"),
                Ok(r) => {
                    let count = r.warnings().count();
                    log::info!(
                        "moc3 {label}: {} meshes, {} vertices, {} poses, {} added, {count} over 1 px",
                        r.meshes.len(),
                        r.vertices,
                        r.poses,
                        r.added.len()
                    );
                    if r.incomplete() {
                        log::warn!(
                            "moc3 {label} comparison incomplete: {} missing, {} incompatible, {} inactive, {} missing parameters",
                            r.missing.len(),
                            r.topology.len(),
                            r.inactive.len(),
                            r.missing_parameters.len()
                        );
                    }
                    if !r.changed_defaults.is_empty() {
                        log::log!(
                            level,
                            "moc3 {label}: {} changed parameter defaults",
                            r.changed_defaults.len()
                        );
                    }
                    for d in r.warnings().take(10) {
                        log::log!(
                            level,
                            "moc3 {label} position difference: {} {:.6} px at pose {}, vertex {} {}",
                            d.id,
                            d.max_px,
                            d.pose,
                            d.vertex,
                            d.axis
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::{Migration, Options, prepare_checked};
    use ayatsuri_import::{Document, ExportVersion, Layer, from_layers, to_moc3};

    fn model() -> Model {
        from_layers(&Document {
            width: 32,
            height: 32,
            folders: vec![],
            layers: vec![Layer {
                name: "Art".into(),
                groups: vec![],
                x: 2,
                y: 2,
                width: 16,
                height: 16,
                rgba: vec![255; 16 * 16 * 4],
                visible: true,
                opacity: 1.,
                clip_to_below: false,
                blend: Default::default(),
            }],
        })
        .unwrap()
        .model
    }

    fn bytes(m: &Model) -> Vec<u8> {
        to_moc3(m, ExportVersion::V5_00).unwrap()
    }

    #[test]
    fn standalone_reference_protects_empty_descendants_and_accepts_empty_siblings() {
        use std::fs;
        let tmp = std::env::temp_dir().join(format!("ay-position-root-{}", std::process::id()));
        fs::create_dir(&tmp).unwrap();
        let root = tmp.join("model");
        let nested = root.join("textures/empty");
        let sibling = tmp.join("model-copy");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir(&sibling).unwrap();
        let file = root.join("reference.moc3");
        let source = bytes(&model());
        fs::write(&file, &source).unwrap();
        assert!(read_reference(&file, &root).is_err());
        assert!(read_reference(&file, &nested).is_err());
        assert!(read_reference(&file, &sibling.join("../model/textures/empty")).is_err());
        assert_eq!(read_reference(&file, &sibling).unwrap().art_meshes.len(), 1);
        fs::write(sibling.join("keep"), b"keep").unwrap();
        assert!(read_reference(&file, &sibling).is_err());
        assert_eq!(fs::read(&file).unwrap(), source);
        assert!(nested.read_dir().unwrap().next().is_none());
        fs::remove_dir_all(tmp).unwrap();
    }

    #[test]
    fn explicit_map_does_not_fall_back_to_matching_session_history() {
        let initial = model();
        let mut current = initial.clone();
        let before = initial.art_meshes[0].id.clone();
        let ids = MeshIdMap::new([(before, "Renamed".into())]).unwrap();
        ids.apply(&mut current).unwrap();
        let wrong = MeshIdMap::new([("Unknown".into(), "Renamed".into())]).unwrap();
        assert!(
            PositionReference::standalone(initial.clone(), &current, Some(&wrong), &ids).is_err()
        );
        let active =
            PositionReference::standalone(initial, &current, Some(&ids), &Default::default())
                .unwrap();
        assert_eq!(active.ids, ids);
        let applied = PositionReference::standalone(current.clone(), &current, None, &ids).unwrap();
        assert!(applied.ids.is_empty());
    }

    fn check(original: &Model, before: &Model, data: Vec<u8>) -> PositionChecks {
        let task = PositionInputs {
            before: before.clone(),
            original: Some(PositionReference {
                model: from_moc3(&bytes(original)).unwrap(),
                ids: Default::default(),
            }),
            current: Pose::new(),
            edit_points: Some(EditPoints { checked: 1, offsets: vec![(500., "Art".into())] }),
        };
        let job = Job { files: vec![("test.moc3".into(), Out::Bytes(data))], exclusive: true };
        task.evaluate(&job)
    }

    #[test]
    fn edit_points_reference_changes_and_conversion_warnings_are_independent() {
        let a = model();
        let mut b = a.clone();
        b.art_meshes[0].positions[1] += 3. / b.canvas.pixels_per_unit;
        let exact = check(&a, &a, bytes(&a));
        assert_eq!(exact.edit_points.unwrap().offsets.len(), 1);
        assert_eq!(exact.conversion.unwrap().warnings().count(), 0);
        assert_eq!(exact.reference.unwrap().unwrap().warnings().count(), 0);
        let edited = check(&a, &b, bytes(&b));
        let json = edited.json();
        assert_eq!(json["conversion"]["over_limit"], 0);
        assert_eq!(json["reference"]["over_limit"], 1);
        assert_eq!(edited.conversion.unwrap().warnings().count(), 0);
        assert_eq!(edited.reference.unwrap().unwrap().warnings().count(), 1);
        let broken = check(&b, &a, bytes(&b));
        assert_eq!(broken.json()["conversion"]["over_limit"], 1);
        assert_eq!(broken.reference.unwrap().unwrap().warnings().count(), 0);
        let r = broken.conversion.unwrap();
        let d = r.warnings().next().unwrap();
        assert_eq!((d.axis, d.vertex), ('Y', 0));
        assert!((d.max_px - 3.).abs() < 0.0001);
    }

    #[test]
    fn imported_project_shows_a_success_even_without_a_reference() {
        let a = model();
        let mut result = check(&a, &a, bytes(&a));
        result.reference = None;
        assert!(result.show_report());
        let data = result.json();
        assert_eq!(data["limit_px"], 1.);
        assert_eq!(data["conversion"]["peak_px"], 0.);
        assert_eq!(data["conversion"]["incomplete"], false);
        assert!(data["reference"].is_null());
        result.edit_points = None;
        assert!(!result.show_report());
    }

    #[test]
    fn unreadable_output_is_never_a_successful_check() {
        let a = model();
        let mut result = check(&a, &a, vec![0; 12]);
        assert!(result.json()["conversion"]["error"].is_string());
        assert!(result.json()["conversion"].get("peak_px").is_none());
        assert!(result.conversion.is_err() && result.reference.unwrap().is_err());
        result.reference = None;
        result.edit_points = None;
        assert!(result.show_report());
    }

    #[test]
    fn export_dialog_offers_standalone_check_and_displays_both_channels() {
        use crate::i18n::tr;
        let ctx = egui::Context::default();
        let mut editor = crate::panels::EditorUi::new();
        let original = model();
        editor.session =
            Some(Session::create(&ctx, "test".into(), String::new(), original.clone()).unwrap());
        editor.open_export(0);
        let show = |ed: &mut crate::panels::EditorUi| {
            let mut labels = Vec::new();
            for _ in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1200., 900.),
                    )),
                    ..Default::default()
                };
                let mut frame = ctx.run_ui(input, |ui| ed.export_window(ui));
                frame.textures_delta.clear();
                for shape in frame.shapes {
                    if let egui::Shape::Text(t) = shape.shape {
                        labels.push(t.galley.text().to_owned());
                    }
                }
            }
            labels.join(" ")
        };
        assert!(show(&mut editor).contains(tr("Compare .moc3…")));
        editor.export_dlg.as_mut().unwrap().position_reference = Some("original.moc3".into());
        let labels = show(&mut editor);
        assert!(labels.contains(tr("Load ID map…")));
        assert!(!labels.contains(tr("Copy VTube Studio settings and icon")));
        editor.export_dlg.as_mut().unwrap().id_map_error = Some("fixture".into());
        let blocked = show(&mut editor);
        assert!(
            blocked.contains(tr(
                "The ID map could not be loaded. Reload or clear it before exporting."
            ))
        );
        assert!(blocked.contains("fixture"));
        editor.export_dlg = None;
        let mut shifted = original.clone();
        shifted.art_meshes[0].positions[1] += 3. / shifted.canvas.pixels_per_unit;
        editor.position_report = Some(("out".into(), check(&original, &original, bytes(&shifted))));
        let labels = show(&mut editor);
        assert!(labels.contains(tr("Before export and decoded .moc3")));
        assert!(labels.contains(tr("Reference and exported .moc3")));
        assert!(labels.contains("+3.000000"));
        assert!(labels.contains(tr("Copy report as JSON")));
    }

    #[test]
    #[ignore = "requires independent local model copies in AYATSURI_POSITION_CASE"]
    fn position_check_on_copied_project_and_published_model() {
        let root = std::path::PathBuf::from(std::env::var_os("AYATSURI_POSITION_CASE").unwrap());
        let ctx = egui::Context::default();
        let mut s = Session::load(&ctx, &root.join("project.cmo3")).unwrap();
        let opt = Options {
            name: "model".into(),
            version: ExportVersion::V5_00,
            physics: true,
            motions: false,
            expressions: true,
            texture_size: None,
        };
        let original = root.join("reference/original.moc3");
        let reference = root.join("bundle/model.model3.json");
        let out = root.join("empty");
        let ids =
            crate::mesh_ids::read_for_comparison(&root.join("ids.json"), s.puppet.model()).unwrap();
        let migration = Migration { reference_ids: Some(ids), vtube: false };
        assert!(prepare_checked(&s, &root, &opt, None, &migration, Some(&original)).is_err());
        let (job, check) =
            prepare_checked(&s, &out, &opt, None, &migration, Some(&original)).unwrap();
        assert!(job.exclusive);
        let result = check.evaluate(&job);
        let r = result.conversion.as_ref().unwrap();
        assert!(!r.incomplete() && r.warnings().count() == 0);
        assert_eq!(r.meshes.len(), s.puppet.model().art_meshes.len());
        assert_eq!(result.edit_points.as_ref().unwrap().checked, r.meshes.len());
        let published = result.reference.as_ref().unwrap().as_ref().unwrap();
        assert!(!published.incomplete() && published.warnings().count() == 0);
        assert_eq!(published.meshes.len() + published.added.len(), r.meshes.len());
        println!("comparison {}", result.json());
        // Capture a non-default input before preparing a bundle export.
        let p = s.puppet.model().parameters.first().unwrap();
        s.puppet.set_value(0, if p.default == p.max { p.min } else { p.max });
        let (job, check) =
            prepare_checked(&s, &out, &opt, Some(&reference), &Default::default(), None).unwrap();
        let result = check.evaluate(&job);
        for measured in [&result.conversion, result.reference.as_ref().unwrap()] {
            let r = measured.as_ref().unwrap();
            assert_eq!(r.poses, 2);
            assert!(!r.incomplete() && r.warnings().count() == 0);
        }
        println!("bundle {}", result.json());
        assert!(out.read_dir().unwrap().next().is_none());
    }
}
