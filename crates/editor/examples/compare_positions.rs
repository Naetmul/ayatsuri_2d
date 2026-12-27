//! Compare two existing .moc3 files without opening a project or writing a model.
use ayatsuri_editor::mesh_ids;
use ayatsuri_import::{from_moc3, positions};
use serde_json::json;
use std::{env, fs, path::PathBuf, process::ExitCode};

fn run() -> Result<u8, Box<dyn std::error::Error>> {
    let usage = "usage: compare_positions reference.moc3 exported.moc3 [--ids map.json] [--poses poses.json]";
    let mut args = env::args_os().skip(1).map(PathBuf::from);
    let original = args.next().ok_or(usage)?;
    let exported = args.next().ok_or(usage)?;
    let mut ids = None;
    let mut poses = None;
    while let Some(key) = args.next() {
        let path = args.next().ok_or(usage)?;
        match key.to_str() {
            Some("--ids") if ids.is_none() => ids = Some(path),
            Some("--poses") if poses.is_none() => {
                poses = Some(positions::parse_poses(&fs::read(path)?)?);
            }
            _ => return Err(usage.into()),
        }
    }
    let original = from_moc3(&fs::read(original)?)?;
    let exported = from_moc3(&fs::read(exported)?)?;
    let ids = ids
        .map(|path| mesh_ids::read_for_comparison(&path, &exported))
        .transpose()?
        .unwrap_or_default();
    let report = positions::compare(original, exported, &ids, &poses.unwrap_or_default())?;
    let warnings = report.warnings().count();
    let incomplete = report.incomplete();
    let result = json!({
        "limit_px": positions::LIMIT_PX, "warnings": warnings, "incomplete": incomplete,
        "matched": report.meshes.len(), "report": report,
    });
    serde_json::to_writer_pretty(std::io::stdout().lock(), &result)?;
    Ok(if incomplete {
        3
    } else if warnings > 0 {
        2
    } else {
        0
    })
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
