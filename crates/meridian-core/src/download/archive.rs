use anyhow::{Context, Result};
use chrono::Utc;
use serde_json::Value;
use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
};

pub fn write_new_json(path: &Path, doc: &Value) -> Result<()> {
    let mut file = File::create_new(path).with_context(|| format!("create {}", path.display()))?;
    serde_json::to_writer_pretty(&mut file, doc)?;
    writeln!(file)?;
    Ok(())
}

pub fn report_directory(parent: &Path) -> Result<PathBuf> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    fs::create_dir_all(parent)?;
    let stamp = Utc::now().format("%Y%m%dT%H%M%S%.9fZ").to_string();
    for attempt in 0..1024u64 {
        let name = if attempt == 0 {
            format!("run_{stamp}")
        } else {
            let seq = SEQ.fetch_add(1, Ordering::Relaxed);
            format!("run_{stamp}_{}_{seq}", std::process::id())
        };
        let directory = parent.join(name);
        match fs::create_dir(&directory) {
            Ok(()) => return Ok(directory),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    anyhow::bail!(
        "failed to allocate unique report directory under {}",
        parent.display()
    )
}
