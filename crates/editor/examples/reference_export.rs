// Headless import, export and measurement using the same path as the editor.
use ayatsuri_editor::{export, session::Session};
use ayatsuri_format::model::{Binding, DeformerKind, Model};
use ayatsuri_import::{ExportVersion, export_warnings, from_moc3};
use serde_json::{Value, json};
use std::{env, fs, path::Path};

struct Logger;
impl log::Log for Logger {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info
    }
    fn log(&self, r: &log::Record) {
        if self.enabled(r.metadata()) {
            eprintln!("{} {}", r.level(), r.args());
        }
    }
    fn flush(&self) {}
}

fn rig(m: &Model) -> Value {
    let mesh = |i: u32| m.art_meshes.get(i as usize).map(|v| &v.id);
    let part = |i: u32| m.parts.get(i as usize).map(|v| &v.id);
    let parent = |i: u32| m.deformers.get(i as usize).map(|v| &v.id);
    let axes = |b: &Binding| {
        b.axes
            .iter()
            .map(|a| json!([m.parameters.get(a.parameter as usize).map(|p| &p.id), a.keys]))
            .collect::<Vec<_>>()
    };
    let meshes = m.art_meshes.iter().map(|v| json!({
        "id":v.id,"part":v.parent_part.and_then(part),"parent":v.parent_deformer.and_then(parent),
        "vertices":v.vertex_count,"triangles":v.indices.len()/3,"axes":axes(&v.binding),
        "masks":v.masks.iter().map(|&i| mesh(i)).collect::<Vec<_>>(),
        "flags":v.flags,"shapes":v.blend_shapes.len(),"visible":v.visible,"enabled":v.enabled,
    })).collect::<Vec<_>>();
    let deformers = m.deformers.iter().map(|d| {
        let shape = match &d.kind {
            DeformerKind::Rotation(r) => json!(["rotation",r.base_angle]),
            DeformerKind::Warp(w) => json!(["warp",w.cols,w.rows,w.quad]),
            DeformerKind::Bone(_) => json!(["bone"]),
        };
        json!({"id":d.id, "parent":d.parent_deformer.and_then(parent), "shape":shape,
            "part":d.parent_part.and_then(part), "axes":axes(&d.binding), "shapes":d.blend_shapes.len()})
    }).collect::<Vec<_>>();
    let glues = m.glues.iter().map(|g| json!({
        "id":g.id, "meshes":[mesh(g.art_mesh_a),mesh(g.art_mesh_b)],
        "weights":g.weights,"indices":g.indices,"intensities":g.intensities,"axes":axes(&g.binding)
    })).collect::<Vec<_>>();
    json!({"canvas":m.canvas,"parameters":m.parameters,"meshes":meshes,"deformers":deformers,
        "glue":glues,"parts":m.parts.iter().map(|p| &p.id).collect::<Vec<_>>()})
}

// Compare evaluated rest poses independently of editable (unrigged)
// artwork. Use the same Ayatsuri engine for each side of this check.
fn rest(model: &Model) -> Result<std::collections::HashMap<String, Vec<f32>>, &'static str> {
    let mut p = ayatsuri_core::Puppet::new(model.clone());
    p.update();
    p.drawables()
        .map(|d| {
            let mesh = model.art_meshes.get(d.mesh).ok_or("Invalid drawable index")?;
            Ok((mesh.id.clone(), d.positions.to_vec()))
        })
        .collect()
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let root = env::args_os().nth(1).ok_or("supply a comparison directory")?;
    let root = Path::new(&root).canonicalize()?;
    let cmo = root
        .join("source")
        .read_dir()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|f| f.extension().is_some_and(|s| s == "cmo3"))
        .ok_or("Missing cmo3")?;
    let base = cmo.file_stem().and_then(|s| s.to_str()).ok_or("Missing model name")?;
    let native = env::args().any(|v| v == "--project-only");
    let dest = if native { "project-only" } else { "exported" };
    let dir = root.join(dest);
    let reports = if native { root.join("project-reports") } else { root.join("reports") };
    if !reports.is_dir() || reports.canonicalize()? != reports {
        return Err("Missing or redirected reports folder".into());
    }
    if !dir.starts_with(&root) || dir.canonicalize()? != dir || dir.read_dir()?.next().is_some() {
        return Err("exported/ must be an empty local directory".into());
    }
    let _ = log::set_logger(&Logger);
    log::set_max_level(log::LevelFilter::Info);
    let ctx = egui::Context::default();
    let s = Session::load(&ctx, &cmo)?;
    let opt = export::Options {
        name: base.to_string(),
        version: ExportVersion::V5_00,
        physics: true,
        motions: true,
        expressions: true,
        texture_size: None,
    };
    let warnings = export_warnings(s.puppet.model(), opt.version);
    let mut info = rig(s.puppet.model());
    let fields = info.as_object_mut().ok_or("Invalid rig report")?;
    fields.insert("warnings".into(), json!(warnings));
    fields.insert("meshNames".into(), json!(s.mesh_names));
    fields.insert("deformerNames".into(), json!(s.deformer_names));
    fs::write(reports.join("imported-rig.json"), serde_json::to_vec_pretty(&info)?)?;
    let reference = root.join("original").join(format!("{base}.model3.json"));
    let files =
        export::prepare_with_reference(&s, &dir, &opt, (!native).then_some(reference.as_path()))?
            .run()?;
    for path in files {
        println!("{}", path.display());
    }
    let editable = rest(s.puppet.model())?;
    drop(s);
    for side in ["original", "exported"] {
        let folder = if side == "original" { "original" } else { dest };
        let data = fs::read(root.join(folder).join(format!("{base}.moc3")))?;
        let parsed = from_moc3(&data)?;
        if side == "original" {
            let reference = rest(&parsed)?;
            let mut deltas = vec![];
            for (name, want) in &reference {
                let Some(got) = editable.get(name) else { continue };
                if got.len() != want.len() {
                    return Err("Vertex count changed".into());
                }
                let (a, rest) = got.as_chunks::<2>();
                if !rest.is_empty() {
                    return Err("Incomplete vertex coordinate pair".into());
                }
                let max = a
                    .iter()
                    .zip(want.as_chunks::<2>().0)
                    .map(|([ax, ay], [bx, by])| {
                        (ax - bx).hypot(ay - by) * parsed.canvas.pixels_per_unit
                    })
                    .fold(0f32, f32::max);
                deltas.push((max, name));
            }
            deltas.sort_by(|a, b| b.0.total_cmp(&a.0));
            let result = json!({"imported":editable.len(),"reference":reference.len(),"matched":deltas.len(),"byMesh":deltas});
            fs::write(reports.join("ayatsuri-rest.json"), serde_json::to_vec_pretty(&result)?)?;
        }
        println!(
            "{side}: {} art meshes, {} deformers, {} glue, {} parameters",
            parsed.art_meshes.len(),
            parsed.deformers.len(),
            parsed.glues.len(),
            parsed.parameters.len()
        );
        fs::write(
            reports.join(format!("{side}-rig.json")),
            serde_json::to_vec_pretty(&rig(&parsed))?,
        )?;
    }
    Ok(())
}

fn main() -> Result<(), String> {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| run().map_err(|e| e.to_string()))
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|_| "export worker stopped".to_string())?
}
