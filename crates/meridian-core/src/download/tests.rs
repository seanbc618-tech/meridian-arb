use super::{report_directory, trim, venue::bitget_previous_page_end, write_new_json};
use crate::timeutil::{DAY_MS, HOUR_MS};
use serde_json::{json, Value};
use std::fs::{self, File};

#[test]
fn bitget_page_boundary_keeps_the_preceding_hour_reachable() {
    let oldest = 41 * HOUR_MS;
    assert_eq!(
        bitget_previous_page_end(oldest, 240 * HOUR_MS).unwrap(),
        oldest
    );
    assert!(bitget_previous_page_end(oldest, oldest).is_err());
}

#[test]
fn trim_preserves_missing_hours_and_excludes_end() {
    let rows = vec![
        json!({"ts":3}),
        json!({"ts":1}),
        json!({"ts":1}),
        json!({"ts":4}),
    ];
    let filtered = trim(rows, |r| &r["ts"], 1, 4).unwrap();
    assert_eq!(filtered, vec![json!({"ts":1}), json!({"ts":3})]);
}

#[test]
fn settlement_coverage_requires_every_scheduled_hour() {
    use crate::funding::covers_window;
    let hours: Vec<_> = (0..24).map(|n| n * HOUR_MS + 12).collect();
    let mut missing = hours.clone();
    missing.remove(12);
    assert!(covers_window(&hours, Some(1.), 0, DAY_MS));
    assert!(!covers_window(&missing, Some(1.), 0, DAY_MS));
    assert!(!covers_window(&[], Some(1.), 0, DAY_MS));
    assert!(covers_window(
        &[0, 8 * HOUR_MS, 16 * HOUR_MS],
        Some(8.),
        0,
        DAY_MS
    ));
    let early: Vec<_> = (1..=24).map(|n| n * HOUR_MS - 5).collect();
    assert!(covers_window(&early, Some(1.), HOUR_MS, 25 * HOUR_MS));
    assert!(!covers_window(&[5 * HOUR_MS], Some(8.), 0, 4 * HOUR_MS));
}

#[test]
fn new_archive_cannot_replace_an_existing_file() {
    let folder = report_directory(&std::env::temp_dir()).unwrap();
    let path = folder.join("archive.json");
    write_new_json(&path, &json!({"original":true})).unwrap();
    assert!(write_new_json(&path, &json!({"original":false})).is_err());
    assert_eq!(
        serde_json::from_reader::<_, Value>(File::open(&path).unwrap()).unwrap()["original"],
        true
    );
    fs::remove_dir_all(folder).unwrap();
}
