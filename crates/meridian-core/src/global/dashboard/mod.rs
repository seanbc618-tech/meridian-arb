//! Zero-dependency single-file interactive HTML institutional trading desk dashboard.

pub mod charts;
mod comparison;
pub mod investor_cn;
pub mod loader;
pub mod model;
mod paper_curve;
pub mod png_export;
pub mod render;

use crate::{download::report_directory, venues::paths::resolve_output_dir};
use anyhow::{ensure, Result};
pub use investor_cn::render_investor_cn_html;
pub use loader::load_dashboard_bundle;
pub use model::DashboardBundle;
pub use render::render_dashboard_html;
use serde::Serialize;
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Serialize)]
pub struct DashboardOutput {
    pub orders_submitted: bool,
    pub mode: String,
    pub html_bytes: usize,
    pub report_dir: Option<PathBuf>,
    pub html_path: Option<PathBuf>,
    pub json_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub png_path: Option<PathBuf>,
    pub bundle: DashboardBundle,
}

#[derive(Default)]
pub struct DashboardOptions {
    pub investor_cn: bool,
    pub export_png: bool,
    pub refresh_secs: Option<u64>,
    pub compare_paper_dir: Vec<PathBuf>,
    pub compare_cycle_dir: Vec<PathBuf>,
}

/// Build the offline dashboard bundle and HTML, optionally writing into a fresh run directory.
pub fn run_dashboard(
    repo_root: &Path,
    cycle_dir: Option<&Path>,
    paper_dir: Option<&Path>,
    friction_file: Option<&Path>,
    reports_dir: Option<&Path>,
) -> Result<DashboardOutput> {
    run_dashboard_with_options(
        repo_root,
        cycle_dir,
        paper_dir,
        friction_file,
        reports_dir,
        &DashboardOptions::default(),
    )
}

pub fn run_dashboard_with_options(
    repo_root: &Path,
    cycle_dir: Option<&Path>,
    paper_dir: Option<&Path>,
    friction_file: Option<&Path>,
    reports_dir: Option<&Path>,
    options: &DashboardOptions,
) -> Result<DashboardOutput> {
    ensure!(
        !options.export_png || reports_dir.is_some(),
        "--export-png requires --reports-dir"
    );
    ensure!(
        options.refresh_secs.is_none_or(|s| s >= 5),
        "--refresh-secs must be at least 5"
    );
    let dest = reports_dir
        .map(|p| resolve_output_dir(repo_root, p, false))
        .transpose()?;
    let bundle = loader::load_with_options(cycle_dir, paper_dir, friction_file, options)?;
    let html = if options.investor_cn {
        render_investor_cn_html(&bundle)?
    } else {
        render_dashboard_html(&bundle)?
    };
    let mut png_path = None;
    let html_bytes = html.len();
    let (report_dir, html_path, json_path) = if let Some(parent) = dest {
        let dir = report_directory(&parent)?;
        let hp = dir.join("global_dashboard.html");
        let jp = dir.join("global_dashboard.json");
        fs::write(&hp, html.as_bytes())?;
        fs::write(&jp, serde_json::to_vec_pretty(&bundle)?)?;
        if options.export_png {
            let png = dir.join("global_dashboard.png");
            let (width, height) = if options.investor_cn {
                (480, investor_cn::estimate_investor_cn_height(&bundle))
            } else {
                (1280, 1800)
            };
            png_export::export_html_to_png(&hp, &png, width, height)?;
            png_path = Some(png);
        }
        (Some(dir), Some(hp), Some(jp))
    } else {
        (None, None, None)
    };
    Ok(DashboardOutput {
        orders_submitted: false,
        mode: bundle.mode.clone(),
        html_bytes,
        report_dir,
        html_path,
        json_path,
        png_path,
        bundle,
    })
}

#[cfg(test)]
mod tests;
