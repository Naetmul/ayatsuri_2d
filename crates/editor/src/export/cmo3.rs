//! Export imported projects as copies. Building a new document from the
//! runtime model is a separate, explicit choice on the cmo3 tab.

use super::{Path, Session};
use crate::i18n::tr;
use ayatsuri_import::{Cmo3Editor, Patched};
use std::io::Write;

pub(crate) fn save(
    s: &Session,
    path: &Path,
    name: &str,
    editor: Cmo3Editor,
    rebuild: bool,
) -> Result<usize, String> {
    let copy = s.cmo3_source.is_some();
    if copy && path.try_exists().map_err(|e| e.to_string())? {
        return Err(tr("Choose a new file for this copy.").into());
    }
    let bytes = encode(s, name, editor, rebuild)?;
    if copy {
        // Never truncate a source, link or an earlier export, even if the
        // destination appeared after the file picker returned.
        let mut file =
            std::fs::File::create_new(path).map_err(|e| format!("{}: {e}", path.display()))?;
        if let Err(e) = file.write_all(&bytes).and_then(|_| file.sync_all()) {
            drop(file);
            let _ = std::fs::remove_file(path);
            return Err(format!("{}: {e}", path.display()));
        }
    } else {
        std::fs::write(path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(bytes.len())
}

fn encode(s: &Session, name: &str, editor: Cmo3Editor, rebuild: bool) -> Result<Vec<u8>, String> {
    let name = if name.trim().is_empty() { s.name.as_str() } else { name.trim() };
    let param_groups: Vec<(String, Vec<u32>)> = s
        .groups
        .iter()
        .filter(|g| !g.name.is_empty())
        .map(|g| (g.name.clone(), g.params.iter().map(|&p| p as u32).collect()))
        .collect();
    let off = |shown: &[bool]| -> Vec<u32> {
        shown.iter().enumerate().filter(|(_, on)| !**on).map(|(i, _)| i as u32).collect()
    };
    let hidden = [off(&s.mesh_shown), off(&s.part_shown), off(&s.deformer_shown)];
    let combined: Vec<(u32, u32)> =
        s.combined.iter().map(|&(px, py)| (px as u32, py as u32)).collect();
    let export = ayatsuri_import::Cmo3Export {
        name,
        model: s.puppet.model(),
        textures: &s.texture_pngs,
        param_names: &s.param_names,
        part_names: &s.part_names,
        deformer_names: &s.deformer_names,
        mesh_names: &s.mesh_names,
        param_groups: &param_groups,
        editing: ayatsuri_import::Cmo3Editing {
            keep: Some(&s.cubism_keep),
            hidden_meshes: &hidden[0],
            hidden_parts: &hidden[1],
            hidden_deformers: &hidden[2],
            combined: &combined,
        },
    };
    if !rebuild && s.cmo3_source.is_some() {
        let source = s.verified_cmo3()?;
        return match ayatsuri_import::to_cmo3_onto_with_ids(&export, editor, &source, &s.mesh_ids) {
            Ok(Patched::Done { bytes, changed }) => {
                log::info!("cmo3: preserved the imported project, {changed} changes");
                Ok(bytes)
            }
            Ok(Patched::Rebuild(why)) => {
                Err(format!("{} {why}", tr("Could not preserve the project.")))
            }
            Err(e) => Err(format!("{} {e}", tr("Could not preserve the project."))),
        };
    }

    // Cubism Editor hides a triangle wound against its art on a
    // mesh that culls its back faces; this editor draws both
    // sides, so such a mesh goes out double-sided
    let mut model = s.puppet.model().clone();
    for i in ayatsuri_core::edit::part_culled_meshes(&model) {
        if let Some(m) = model.art_meshes.get_mut(i) {
            m.flags |= ayatsuri_format::model::flags::DOUBLE_SIDED;
        }
    }
    let export = ayatsuri_import::Cmo3Export { model: &model, ..export };
    ayatsuri_import::to_cmo3_for(&export, editor).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ayatsuri_core::edit::create_parameter;
    use std::{fs, path::PathBuf};

    fn blank() -> Session {
        Session::create(
            &egui::Context::default(),
            "sample".into(),
            String::new(),
            ayatsuri_format::Model::new(),
        )
        .unwrap()
    }

    #[test]
    fn aom_can_open_without_the_source_but_cannot_trust_a_replacement() {
        let dir = std::env::temp_dir().join(format!("ay-source-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("source.cmo3");
        let project = dir.join("model.aom");
        let mut s = blank();
        s.cmo3_source = Some((path.clone(), 3, ayatsuri_import::cmo3_hash(b"old")));
        s.save_aom(&project).unwrap();
        let back = Session::load(&egui::Context::default(), &project).unwrap();
        assert!(back.cmo3_cache.get().is_none());
        assert!(back.restore_reference_cache().is_err());
        fs::write(path, b"new").unwrap();
        assert!(back.restore_reference_cache().unwrap_err().contains("changed after import"));
        assert!(back.cmo3_cache.get().is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_or_replaced_source_cannot_trigger_a_silent_rebuild() {
        let mut s = blank();
        let dir = std::env::temp_dir().join(format!("ayatsuri-cmo3-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let input = dir.join("input.cmo3");
        let output = dir.join("output.cmo3");
        s.cmo3_source = Some((input.clone(), 3, ayatsuri_import::cmo3_hash(b"old")));
        let save_copy = |path: &Path| save(&s, path, "sample", Cmo3Editor::Latest, false);
        let missing = save_copy(&output);
        fs::write(&input, b"new").unwrap();
        let replaced = save_copy(&output);
        let overwrite = save_copy(&input);
        assert!(!output.exists());
        assert_eq!(fs::read(&input).unwrap(), b"new");
        fs::remove_file(&input).unwrap();
        fs::remove_dir(&dir).unwrap();
        assert!(missing.is_err());
        assert!(replaced.unwrap_err().contains("changed after import"));
        assert!(overwrite.unwrap_err().contains("new file"));
    }

    #[test]
    #[ignore = "needs a copied source/*.cmo3 and a new output directory in AYATSURI_CMO3_CASE"]
    fn editor_preserves_a_copied_project_and_reopens_it() {
        let root = PathBuf::from(std::env::var_os("AYATSURI_CMO3_CASE").unwrap());
        let inputs: Vec<_> = fs::read_dir(root.join("source"))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "cmo3"))
            .collect();
        assert_eq!(inputs.len(), 1);
        let source = &inputs[0];
        let dir = root.join("output");
        fs::create_dir(&dir).unwrap();
        let ctx = egui::Context::default();
        let mut s = Session::load(&ctx, source).unwrap();
        let old_count = s.puppet.model().parameters.len();
        let original = fs::read(source).unwrap();
        let copy = dir.join("unchanged.cmo3");
        let save_copy = |s: &Session, p: &Path| save(s, p, "copy", Cmo3Editor::Latest, false);
        save_copy(&s, &copy).unwrap();
        assert!(fs::read(&copy).unwrap() == original);
        assert!(save_copy(&s, &copy).is_err());
        assert!(save_copy(&s, source).is_err());
        println!("Test copy: identical bytes for {old_count} parameters");
        // Exercise the same append operation as the New Parameter dialog,
        // without changing any keyforms or binding the probe to the rig.
        let id = "ParamSaveProbe";
        let display = "보존 검사 & <test>";
        assert!(s.edit(|m| create_parameter(m, id.into(), -1.0, 0.25, 1.0).is_some()));
        s.param_names.push(display.to_string());
        s.param_colors.push(None);
        if let Some(group) = s.groups.first_mut() {
            group.params.push(old_count);
        }
        let probe = dir.join("probe.cmo3");
        save_copy(&s, &probe).unwrap();
        let back = Session::load(&ctx, &probe).unwrap();
        assert_eq!(back.puppet.model().parameters.len(), old_count + 1);
        assert_eq!(back.puppet.model().parameters[old_count].id, id);
        assert_eq!(back.puppet.model().parameters[old_count].default, 0.25);
        assert_eq!(back.param_names, s.param_names);
        assert_eq!(back.mesh_names, s.mesh_names);
        assert_eq!(back.part_names, s.part_names);
        assert_eq!(back.deformer_names, s.deformer_names);
        assert_eq!(back.cubism_keep, s.cubism_keep);
        assert_eq!(back.combined, s.combined);
        assert_eq!(back.mesh_shown, s.mesh_shown);
        assert_eq!(back.part_shown, s.part_shown);
        assert_eq!(back.deformer_shown, s.deformer_shown);
        assert!(back.texture_pngs == s.texture_pngs);
        assert!(
            serde_json::to_vec(back.puppet.model()).unwrap()
                == serde_json::to_vec(s.puppet.model()).unwrap()
        );
        assert!(
            back.groups
                .iter()
                .map(|g| (&g.name, &g.params))
                .eq(s.groups.iter().map(|g| (&g.name, &g.params)))
        );
        let second = encode(&back, "copy", Cmo3Editor::Latest, false).unwrap();
        assert!(second == fs::read(&probe).unwrap());
        println!("Test copy: appended parameter, unchanged rig and lossless second save");
        assert!(s.edit(|m| {
            m.parameters.swap(0, old_count);
            true
        }));
        let unsafe_target = dir.join("unsupported.cmo3");
        assert!(save_copy(&s, &unsafe_target).is_err());
        assert!(!unsafe_target.exists());
        assert!(fs::read(source).unwrap() == original);
        println!("Test copy: refused reorder and overwrites, input intact");
    }
}
