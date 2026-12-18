//! Offline compaction of ordered global-paper journals.
use super::{
    runtime::{apply, json_line, lines, Snapshot},
    GlobalPaperConfig, GlobalPaperEngine,
};
use crate::{
    paper::pack::{create_temp, ensure_absent},
    universe::{is_banned, is_banned_from_cfg},
    venues::paths::resolve_output_dir,
    Config,
};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

#[derive(Debug, Serialize)]
pub struct PaperPackSummary {
    pub orders_submitted: bool,
    pub inputs_read: usize,
    pub snapshots_read: u64,
    pub snapshots_written: u64,
    pub snapshots_filtered_out: u64,
    pub assets_present: BTreeSet<String>,
    pub first_ts_ms: i64,
    pub last_ts_ms: i64,
    pub bytes_written: u64,
    pub output_path: PathBuf,
}

fn asset(config: &Config, raw: &str) -> Result<String> {
    let name = raw.trim().to_ascii_uppercase();
    ensure!(!name.is_empty(), "empty canonical asset");
    ensure!(
        !is_banned(&name, None, None) && !is_banned_from_cfg(&name, config),
        "blacklisted asset {name}"
    );
    Ok(name)
}

// A plain Unix rename would overwrite a file created during validation.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::{
        ffi::{c_char, CString},
        os::unix::ffi::OsStrExt,
    };
    let from = CString::new(from.as_os_str().as_bytes())?;
    let to = CString::new(to.as_os_str().as_bytes())?;
    #[cfg(target_os = "macos")]
    let rc = {
        unsafe extern "C" {
            fn renamex_np(from: *const c_char, to: *const c_char, flags: u32) -> i32;
        }
        const RENAME_EXCL: u32 = 4;
        // SAFETY: both NUL-terminated paths remain alive throughout the call.
        unsafe { renamex_np(from.as_ptr(), to.as_ptr(), RENAME_EXCL) }
    };
    #[cfg(target_os = "linux")]
    let rc = {
        unsafe extern "C" {
            fn renameat2(
                fd1: i32,
                from: *const c_char,
                fd2: i32,
                to: *const c_char,
                flags: u32,
            ) -> i32;
        }
        const AT_FDCWD: i32 = -100;
        const RENAME_NOREPLACE: u32 = 1;
        // SAFETY: both NUL-terminated paths remain alive throughout the call.
        unsafe {
            renameat2(
                AT_FDCWD,
                from.as_ptr(),
                AT_FDCWD,
                to.as_ptr(),
                RENAME_NOREPLACE,
            )
        }
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    // The temp guard unlinks the original name after atomic publication.
    fs::hard_link(from, to)
}

/// Validate all inputs before creating even the output directory. Retain only
/// the encoded result so publication never needs to reopen a changing journal.
pub fn pack_paper_snapshots(
    config: &Config,
    inputs: &[PathBuf],
    start_ms: Option<i64>,
    end_ms: Option<i64>,
    assets_filter: Option<&[String]>,
    output_path: &Path,
) -> Result<PaperPackSummary> {
    ensure_absent(output_path)?;
    let parent = output_path.parent().context("missing output directory")?;
    let parent = resolve_output_dir(&config.repo_root, parent, false)?;
    // A missing segment followed by ".." can expose another existing symlink.
    let parent = if output_path
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        resolve_output_dir(&config.repo_root, &parent, false)?
    } else {
        parent
    };
    let destination = parent.join(output_path.file_name().context("missing output filename")?);
    ensure_absent(&destination)?;
    ensure!(!inputs.is_empty(), "at least one input is required");
    ensure!(
        start_ms.zip(end_ms).is_none_or(|(a, b)| a <= b),
        "start-ms cannot exceed end-ms"
    );
    let allowed = assets_filter
        .map(|names| {
            ensure!(!names.is_empty(), "assets list must not be empty");
            names
                .iter()
                .map(|name| asset(config, name))
                .collect::<Result<BTreeSet<_>>>()
        })
        .transpose()?;

    let mut bytes = Vec::new();
    let mut engine = GlobalPaperEngine::new(GlobalPaperConfig::default())?;
    let mut snapshots_read = 0;
    let mut previous = None;
    let mut first = None;
    let mut assets_present = BTreeSet::new();
    for input in inputs {
        let path = if input.is_dir() {
            input.join("snapshots.jsonl")
        } else {
            input.clone()
        };
        let rows = lines::<Snapshot>(&path).with_context(|| format!("open {}", path.display()))?;
        for (index, row) in rows.enumerate() {
            let mut row = row?;
            snapshots_read += 1;
            ensure!(row.schema_version == 1, "invalid schema_version");
            ensure!(!row.orders_submitted, "orders_submitted must be false");
            ensure!(
                previous.is_none_or(|ts| row.ts_ms >= ts),
                "{} line {}: timestamp moved backwards (overlapping or out-of-order sessions)",
                path.display(),
                index + 1
            );
            previous = Some(row.ts_ms);
            for name in row
                .targets
                .iter_mut()
                .map(|t| &mut t.canonical_asset)
                .chain(row.observations.iter_mut().map(|o| &mut o.canonical_asset))
            {
                *name = asset(config, name)?;
            }
            if start_ms.is_some_and(|a| row.ts_ms < a) || end_ms.is_some_and(|b| row.ts_ms > b) {
                continue;
            }
            if let Some(names) = &allowed {
                row.targets.retain(|t| names.contains(&t.canonical_asset));
                row.observations
                    .retain(|o| names.contains(&o.canonical_asset));
                if row.targets.is_empty() && row.observations.is_empty() {
                    continue;
                }
            }
            row.poll_index = engine.state().poll_count + 1;
            apply(&mut engine, &row)?;
            first.get_or_insert(row.ts_ms);
            assets_present.extend(row.targets.iter().map(|t| t.canonical_asset.clone()));
            assets_present.extend(row.observations.iter().map(|o| o.canonical_asset.clone()));
            json_line(&row, &mut bytes)?;
        }
    }
    let first_ts_ms = first.context("0 snapshots after filtering")?;
    let last_ts_ms = engine
        .state()
        .last_ts_ms
        .context("missing final timestamp")?;
    let snapshots_written = engine.state().poll_count;
    fs::create_dir_all(&parent)?;
    let (temp, mut file) = create_temp(&parent)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    if let Err(error) = rename_new(temp.path(), &destination) {
        ensure_absent(&destination)?;
        return Err(error).context("publish packed paper snapshots");
    }
    Ok(PaperPackSummary {
        orders_submitted: false,
        inputs_read: inputs.len(),
        snapshots_read,
        snapshots_written,
        snapshots_filtered_out: snapshots_read - snapshots_written,
        assets_present,
        first_ts_ms,
        last_ts_ms,
        bytes_written: bytes.len() as u64,
        output_path: output_path.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::load_config, download::report_directory};
    use serde_json::{json, Value};

    fn sample(ts: i64) -> Value {
        json!({
            "schema_version":1, "orders_submitted":false, "poll_index":1, "ts_ms":ts,
            "targets":[{"canonical_asset":"BTC", "long_venue":"binance_spot",
                "short_venue":"hl_perp", "target_notional_usd":1000}],
            "observations":[{"canonical_asset":"ETH","long_venue":"binance_spot",
                "short_venue":"hl_perp","ready":false,"l2_verified":false,"warnings":[],"issues":[]}],
            "preflight_errors":["timeout"]
        })
    }

    #[test]
    fn merges_in_order_retaining_observation_only_rows_and_equal_timestamps() -> Result<()> {
        let cfg = load_config(None)?;
        let dir = report_directory(&std::env::temp_dir())?;
        let other = dir.join("other.jsonl");
        fs::write(
            dir.join("snapshots.jsonl"),
            format!("{}\n{}\n", sample(-2), sample(-1)),
        )?;
        fs::write(&other, format!("{}\n{}\n", sample(-1), sample(0)))?;
        let output = dir.join("packed/snapshots.jsonl");
        let inputs = [dir.clone(), other];
        let summary = pack_paper_snapshots(
            &cfg,
            &inputs,
            Some(-1),
            Some(-1),
            Some(&[" eth ".into()]),
            &output,
        )?;
        assert_eq!(summary.inputs_read, 2);
        assert_eq!(summary.snapshots_read, 4);
        assert_eq!(summary.snapshots_written, 2);
        assert_eq!(summary.snapshots_filtered_out, 2);
        assert_eq!(summary.assets_present, BTreeSet::from(["ETH".into()]));
        assert_eq!(summary.bytes_written, output.metadata()?.len());
        assert_eq!((summary.first_ts_ms, summary.last_ts_ms), (-1, -1));
        assert!(!summary.orders_submitted);
        let rows = lines::<Snapshot>(&output)?.collect::<Result<Vec<_>>>()?;
        assert_eq!(rows.len(), 2);
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(row.poll_index, i as u64 + 1);
            assert!(row.targets.is_empty());
            assert_eq!(row.observations[0].canonical_asset, "ETH");
            assert_eq!(row.preflight_errors, ["timeout"]);
        }
        assert!(pack_paper_snapshots(&cfg, &inputs, None, None, None, &output).is_err());
        assert_eq!(fs::read_dir(dir.join("packed"))?.count(), 1);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn validates_even_discarded_rows_before_creating_parent() -> Result<()> {
        let cfg = load_config(None)?;
        let dir = report_directory(&std::env::temp_dir())?;
        let source = dir.join("snapshots.jsonl");
        let inputs = [dir.clone()];
        let output = dir.join("absent/out.jsonl");
        let pack = |from, to, names: &[String]| {
            pack_paper_snapshots(&cfg, &inputs, Some(from), Some(to), Some(names), &output)
        };
        let btc = ["BTC".into()];
        for (field, value) in [
            ("schema_version", json!(2)),
            ("orders_submitted", json!(true)),
        ] {
            let mut bad = sample(2);
            bad[field] = value;
            fs::write(&source, format!("{}\n{bad}\n", sample(1)))?;
            assert!(pack(1, 1, &btc).is_err_and(|e| e.to_string().contains(field)));
        }
        for banned in ["SKHX", "skhy", "SKHYNIXA"] {
            for field in ["targets", "observations"] {
                let mut bad = sample(2);
                bad[field][0]["canonical_asset"] = json!(banned);
                fs::write(&source, format!("{}\n{bad}\n", sample(1)))?;
                assert!(pack(1, 1, &btc).is_err_and(|e| e.to_string().contains("blacklisted")));
            }
        }
        fs::write(&source, format!("{}\n{}\n", sample(1), sample(0)))?;
        assert!(pack(1, 1, &btc).is_err_and(|e| e.to_string().contains("backwards")));
        fs::write(&source, format!("{}\n{{", sample(1)))?;
        assert!(pack(1, 1, &btc).is_err());
        fs::write(&source, sample(1).to_string())?;
        assert!(pack(2, 1, &btc).is_err());
        assert!(pack(1, 1, &["SKHYNIX".into()]).is_err());
        assert!(pack(1, 1, &["SOL".into()]).is_err());
        assert!(!dir.join("absent").exists());
        fs::remove_dir_all(dir)?;
        Ok(())
    }
}
