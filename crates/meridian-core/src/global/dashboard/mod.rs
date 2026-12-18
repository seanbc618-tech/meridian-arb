//! Zero-dependency single-file interactive HTML institutional trading desk dashboard.

pub mod charts;
pub mod loader;
pub mod model;
pub mod render;

use crate::{download::report_directory, venues::paths::resolve_output_dir};
use anyhow::Result;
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
    pub bundle: DashboardBundle,
}

/// Build the offline dashboard bundle and HTML, optionally writing into a fresh run directory.
pub fn run_dashboard(
    repo_root: &Path,
    cycle_dir: Option<&Path>,
    paper_dir: Option<&Path>,
    friction_file: Option<&Path>,
    reports_dir: Option<&Path>,
) -> Result<DashboardOutput> {
    let dest = reports_dir
        .map(|p| resolve_output_dir(repo_root, p, false))
        .transpose()?;
    let bundle = load_dashboard_bundle(cycle_dir, paper_dir, friction_file)?;
    let html = render_dashboard_html(&bundle)?;
    let html_bytes = html.len();
    let (report_dir, html_path, json_path) = if let Some(parent) = dest {
        let dir = report_directory(&parent)?;
        let hp = dir.join("global_dashboard.html");
        let jp = dir.join("global_dashboard.json");
        fs::write(&hp, html.as_bytes())?;
        fs::write(&jp, serde_json::to_vec_pretty(&bundle)?)?;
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
        bundle,
    })
}

#[cfg(test)]
mod tests;
