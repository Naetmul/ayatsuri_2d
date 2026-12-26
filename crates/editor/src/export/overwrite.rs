//! Confirmed replacements stage all bytes first, then move just the files
//! listed by the old manifests. The new manifest is installed last.
use super::{Job, existing_models, previous_files, tidy_previous};
use std::{
    fs,
    path::{Component, Path, PathBuf},
};

pub(super) fn check_path(dir: &Path, path: &Path) -> Result<(), String> {
    let rel = path.strip_prefix(dir).map_err(|e| e.to_string())?;
    let mut at = dir.to_owned();
    for part in rel.components() {
        let Component::Normal(name) = part else { return Err("Invalid export path".into()) };
        at.push(name);
        let meta = match fs::symlink_metadata(&at) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("{}: {e}", at.display())),
        };
        #[cfg(windows)]
        let link = {
            use std::os::windows::fs::MetadataExt;
            meta.file_attributes() & 0x400 != 0 // also reject junctions
        };
        #[cfg(not(windows))]
        let link = meta.is_symlink();
        if link {
            return Err(format!("Cannot replace a linked path: {}", at.display()));
        }
    }
    Ok(())
}

fn move_file(from: &Path, to: &Path) -> Result<(), String> {
    let parent = to.parent().ok_or("Missing export directory")?;
    fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    if to.try_exists().map_err(|e| e.to_string())? {
        return Err(format!("File already exists: {}", to.display()));
    }
    fs::rename(from, to).map_err(|e| format!("{}: {e}", to.display()))
}

impl Job {
    pub(crate) fn run_replacing(
        mut self,
        dir: &Path,
        confirmed: &[String],
    ) -> Result<Vec<PathBuf>, String> {
        if self.exclusive || confirmed.is_empty() {
            return Err("Choose a new empty directory".into());
        }
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos();
        let work = dir.join(format!(".ayatsuri-export-{}-{nonce}", std::process::id()));
        let mut output = Vec::new();
        for (path, _) in &mut self.files {
            check_path(dir, path)?;
            let rel = path.strip_prefix(dir).map_err(|e| e.to_string())?;
            let staged = work.join("new").join(rel);
            output.push(std::mem::replace(path, staged));
        }
        fs::create_dir(&work).map_err(|e| format!("{}: {e}", work.display()))?;
        self.exclusive = true;
        let mut moves = Vec::new();
        let result = (|| {
            let staged = self.run()?;
            let names: Vec<_> = existing_models(dir)
                .iter()
                .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                .collect();
            if names != confirmed {
                return Err(
                    "The models in the export folder changed. Choose the folder again.".into()
                );
            }
            let previous = previous_files(dir)?;
            for file in &previous {
                let rel = file.strip_prefix(dir).map_err(|e| e.to_string())?;
                let backup = work.join("previous").join(rel);
                move_file(file, &backup)?;
                moves.push((file.clone(), backup));
            }
            for (file, dest) in staged.into_iter().zip(&output) {
                check_path(dir, dest)?;
                move_file(&file, dest)?;
                moves.push((file, dest.clone()));
            }
            tidy_previous(dir, &previous);
            Ok(output)
        })();
        if let Err(reason) = &result {
            let mut failed = false;
            for (from, to) in moves.iter().rev() {
                if let Err(e) = move_file(to, from) {
                    log::error!("Could not restore {}: {e}", from.display());
                    failed = true;
                }
            }
            if failed {
                return Err(format!(
                    "{reason}. Recover the previous export from {}",
                    work.display()
                ));
            }
        }
        if let Err(e) = fs::remove_dir_all(&work) {
            log::warn!("Could not remove {}: {e}", work.display());
        }
        result
    }
}
