//! Apply a map and compare the planned Cubism 5.0 bundle before and after
//! reopening the saved copy. All writes use new paths, never the inputs.
use ayatsuri_editor::{
    export::{self, Migration, Options},
    mesh_ids,
    session::Session,
};
use std::{env, fs, path::PathBuf};

fn mesh_ids(s: &Session) -> Vec<String> {
    s.puppet.model().art_meshes.iter().map(|m| m.id.clone()).collect()
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<_> = env::args_os().skip(1).map(PathBuf::from).collect();
    let vtube = args.len() == 6 && args.last().is_some_and(|s| s.as_os_str() == "--vtube");
    if vtube {
        args.pop();
    }
    let [source, map, reference, copy, dir] = args.as_slice() else {
        return Err("usage: mesh_ids source.cmo3 map.json reference.model3.json copy.cmo3 new_bundle_dir [--vtube]".into());
    };
    if copy.try_exists()? || dir.try_exists()? || copy.extension().is_none_or(|s| s != "cmo3") {
        return Err("Choose a new .cmo3 and a new bundle directory".into());
    }
    let name = reference
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_suffix(".model3.json"))
        .ok_or("Expected a reference .model3.json")?
        .to_owned();
    let ids = mesh_ids::read(map)?;
    let ctx = egui::Context::default();
    let mut s = Session::load(&ctx, source)?;
    let before = mesh_ids(&s);
    let after: Vec<_> = before.iter().map(|id| ids.resolve(id).to_owned()).collect();
    let names = s.mesh_names.clone();
    let report = s.change_mesh_ids(&ids)?;
    if mesh_ids(&s) != after || s.mesh_names != names || *s.mesh_id_changes() != ids {
        return Err("Mesh ID or name mismatch".into());
    }
    s.undo();
    if mesh_ids(&s) != before || !s.mesh_id_changes().is_empty() || s.mesh_names != names {
        return Err("Undo mismatch".into());
    }
    s.redo();
    if mesh_ids(&s) != after || *s.mesh_id_changes() != ids || s.mesh_names != names {
        return Err("Redo mismatch".into());
    }
    eprintln!("Verified {report:?} and undo/redo");
    let options = Options {
        name,
        version: ayatsuri_import::ExportVersion::V5_00,
        physics: true,
        motions: false,
        expressions: true,
        texture_size: None,
    };
    fs::create_dir(dir)?;
    let mut options_map = Migration { reference_ids: None, vtube };
    let direct = export::prepare_with_migration(&s, dir, &options, Some(reference), &options_map)?;
    let bytes = export::save_cmo3_copy(&s, copy)?;
    drop(s);
    let reopened = Session::load(&ctx, copy)?;
    if mesh_ids(&reopened) != after || reopened.mesh_names != names {
        return Err("Reopened project IDs or names differ".into());
    }
    options_map.reference_ids = Some(ids.clone());
    let job =
        export::prepare_with_migration(&reopened, dir, &options, Some(reference), &options_map)?;
    if job != direct {
        return Err("Reopening changed the planned export".into());
    }
    let files = job.run()?;
    println!(
        "{}",
        serde_json::json!({"changed":ids.len(),"meshes":report.meshes,"poses":report.poses,
        "previews":report.renders,"undoRedo":true,"namesPreserved":true,"reopenedExportIdentical":true,
        "cmo3Bytes":bytes,"bundleFiles":files.len(),"vtube":vtube})
    );
    Ok(())
}

fn main() -> Result<(), String> {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| run().map_err(|e| e.to_string()))
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|_| "mesh ID worker stopped".to_string())?
}
