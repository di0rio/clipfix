//! Poll a folder and fix new clips once they stop growing.
use crate::error::Result;
use crate::fix::{self, Options};
use crate::scan::is_clip;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

fn list(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        files.push(entry?.path());
    }
    files.sort();
    Ok(files)
}

/// Files already in the folder are ignored. A file that appears later is fixed once its size is
/// the same on two consecutive polls. `wait` sleeps between polls and returns false to stop.
pub fn watch(dir: &Path, opts: &Options, mut wait: impl FnMut() -> bool) -> Result<()> {
    let mut seen: HashSet<PathBuf> = list(dir)?.into_iter().collect();
    let mut sizes: HashMap<PathBuf, u64> = HashMap::new();
    loop {
        for file in list(dir)? {
            if seen.contains(&file) || !is_clip(&file) {
                continue;
            }
            let Ok(size) = fs::metadata(&file).map(|m| m.len()) else {
                continue;
            };
            if sizes.get(&file) == Some(&size) {
                seen.insert(file.clone());
                fix::run(&file, opts);
            }
            sizes.insert(file, size);
        }
        if !wait() {
            return Ok(());
        }
    }
}
