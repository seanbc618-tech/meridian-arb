//! Local Chrome screenshot export. HTML generation never needs a browser.
use anyhow::{ensure, Context, Result};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn chrome_bin() -> Result<PathBuf> {
    if let Some(path) = env::var_os("MERIDIAN_CHROME_BIN") {
        let path = PathBuf::from(path);
        ensure!(
            path.is_file(),
            "MERIDIAN_CHROME_BIN is not a Chrome/Chromium executable: {}",
            path.display()
        );
        return Ok(path);
    }
    let mac = PathBuf::from("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome");
    if mac.is_file() {
        return Ok(mac);
    }
    let paths = env::var_os("PATH").unwrap_or_default();
    ["google-chrome", "chromium", "chromium-browser"]
        .into_iter()
        .flat_map(|name| env::split_paths(&paths).map(move |dir| dir.join(name)))
        .find(|bin| bin.is_file())
        .context(
            "Install Chrome/Chromium or set MERIDIAN_CHROME_BIN to its executable for --export-png",
        )
}

/// Capture a local dashboard at three device pixels per CSS pixel.
pub fn export_html_to_png(html: &Path, png: &Path, width: u32, height: u32) -> Result<()> {
    let chrome = chrome_bin()?;
    let url = reqwest::Url::from_file_path(html.canonicalize()?)
        .map_err(|_| anyhow::anyhow!("invalid local HTML path: {}", html.display()))?;
    let output = Command::new(&chrome)
        .args([
            "--headless=new",
            "--disable-gpu",
            "--hide-scrollbars",
            "--force-device-scale-factor=3",
            "--disable-background-networking",
            "--no-first-run",
        ])
        .arg(format!("--window-size={width},{height}"))
        .arg(format!("--screenshot={}", png.display()))
        .arg(url.as_str())
        .output()
        .with_context(|| {
            format!(
                "Cannot run {}. Set MERIDIAN_CHROME_BIN to a working Chrome/Chromium executable",
                chrome.display()
            )
        })?;
    ensure!(
        output.status.success() && fs::metadata(png).is_ok_and(|m| m.len() > 0),
        "Chrome PNG export failed for {} ({}): {}",
        png.display(),
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}
