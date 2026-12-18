//! Offline JSON/CSV report loader assembling a unified `DashboardBundle`.

use super::{comparison, model::*, DashboardOptions};
use crate::global::paper::report::read_report as read_paper_report;
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{fs, path::Path};

fn read_optional_json(path: &Path) -> Result<Option<Value>> {
    if !path.exists() {
        return Ok(None);
    }
    let bytes = fs::read(path).with_context(|| format!("read {}", path.display()))?;
    let val =
        serde_json::from_slice(&bytes).with_context(|| format!("parse {}", path.display()))?;
    Ok(Some(val))
}

fn f64_at(v: &Value, key: &str) -> Option<f64> {
    v.get(key).and_then(Value::as_f64).filter(|x| x.is_finite())
}

fn str_at(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_owned()
}

fn downsample_curve(raw: Vec<CurvePoint>, max_points: usize) -> Vec<CurvePoint> {
    if raw.len() <= max_points || max_points < 2 {
        return raw;
    }
    let step = (raw.len() - 1) as f64 / (max_points - 1) as f64;
    (0..max_points)
        .map(|i| {
            let idx = ((i as f64) * step).round() as usize;
            raw[idx.min(raw.len() - 1)].clone()
        })
        .collect()
}

fn cycle_report(dir: &Path) -> Result<Value> {
    ensure!(
        dir.is_dir(),
        "cycle-dir is not a directory: {}",
        dir.display()
    );
    read_optional_json(&dir.join("global_cycle.json"))?
        .with_context(|| format!("missing global_cycle.json in {}", dir.display()))
}

fn ingest_cycle_dir(dir: &Path, b: &mut DashboardBundle, compare: bool) -> Result<()> {
    let cycle = cycle_report(dir)?;
    let status = str_at(&cycle, "alerts_status");
    let status_tone = comparison::cycle_tone(&status);
    b.kpis.push(KpiCard {
        label: "Desk Status".into(),
        value: status.to_ascii_uppercase(),
        subtitle: format!(
            "Doctor {} · Tier-A {} · Preflight {}",
            cycle
                .get("doctor_ok")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            cycle
                .get("tier_a_count")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            cycle
                .get("preflight_ready")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        ),
        tone: status_tone,
    });
    if let Some(alloc_usd) = f64_at(&cycle, "allocated_capital_usd") {
        b.kpis.push(KpiCard {
            label: "Allocated Capital".into(),
            value: format!("${alloc_usd:.0}"),
            subtitle: format!(
                "Turnover ${:.0} · Blocked {}",
                f64_at(&cycle, "rebalance_approved_turnover_usd").unwrap_or(0.),
                cycle
                    .get("rebalance_blocked_count")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            ),
            tone: Tone::Neutral,
        });
    }
    if let Some(oos) = f64_at(&cycle, "oos_net_usd") {
        b.kpis.push(KpiCard {
            label: "Walk-Forward OOS".into(),
            value: format!("{:+.2} USD", oos),
            subtitle: "Zero-lookahead net PnL".into(),
            tone: if oos >= 0. { Tone::Ok } else { Tone::Critical },
        });
    }
    if let Some(liq) = f64_at(&cycle, "worst_liq_distance_pct") {
        let within = cycle
            .get("margin_all_within_buffer")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        b.kpis.push(KpiCard {
            label: "Worst Liq Distance".into(),
            value: format!("{liq:.2}%"),
            subtitle: if within {
                "All legs within buffer".into()
            } else {
                "Buffer breached".into()
            },
            tone: if within { Tone::Ok } else { Tone::Critical },
        });
    }
    if let Some(neff) = f64_at(&cycle, "effective_independent_bets") {
        b.kpis.push(KpiCard {
            label: "Effective Bets (N_eff)".into(),
            value: format!("{neff:.2}"),
            subtitle: "Hourly MTM diversification".into(),
            tone: if neff >= 2. { Tone::Ok } else { Tone::Warn },
        });
    }

    if let Some(alerts_doc) = read_optional_json(&dir.join("global_alerts.json"))? {
        if let Some(arr) = alerts_doc.get("alerts").and_then(Value::as_array) {
            for a in arr {
                b.alerts.push(AlertRow {
                    code: str_at(a, "code"),
                    severity: str_at(a, "severity"),
                    pillar: str_at(a, "pillar"),
                    observed: f64_at(a, "observed").unwrap_or(0.),
                    threshold: f64_at(a, "threshold").unwrap_or(0.),
                    message: str_at(a, "message"),
                });
            }
        }
    }

    if let Some(port) = read_optional_json(&dir.join("global_basis_portfolio.json"))? {
        let capital = f64_at(&port, "capital_usd").unwrap_or(100_000.);
        if let Some(allocs) = port.get("allocations").and_then(Value::as_array) {
            for a in allocs {
                b.allocations.push(AllocationRow {
                    canonical_asset: str_at(a, "canonical_asset"),
                    long_venue: str_at(a, "long_venue"),
                    short_venue: str_at(a, "short_venue"),
                    notional_usd: f64_at(a, "notional_usd").unwrap_or(0.),
                    net_apr_pct: f64_at(a, "combined_net_apr_pct"),
                    funding_apr_pct: f64_at(a, "funding_net_apr_pct")
                        .or_else(|| f64_at(a, "funding_gross_apr_pct")),
                    max_dd_bps: f64_at(a, "combined_max_dd_bps"),
                    required_margin_usd: None,
                    liq_distance_pct: None,
                    long_is_spot: str_at(a, "long_venue").ends_with("_spot"),
                });
            }
        }
        if let Some(curve) = port.get("hourly_curve").and_then(Value::as_array) {
            let mut peak = capital;
            let mut raw = Vec::with_capacity(curve.len());
            for (i, pt) in curve.iter().enumerate() {
                let eq = capital + f64_at(pt, "cumulative_net_usd").unwrap_or(0.);
                peak = peak.max(eq);
                let dd_pct = if peak > 0. {
                    ((peak - eq) / peak * 100.).max(0.)
                } else {
                    0.
                };
                raw.push(CurvePoint {
                    label: format!("H{i}"),
                    equity_usd: eq,
                    drawdown_pct: dd_pct,
                });
            }
            if !raw.is_empty() {
                b.equity_curve = downsample_curve(raw, 180);
            }
        }
    }

    if let Some(margin) = read_optional_json(&dir.join("global_margin.json"))? {
        if let Some(positions) = margin.get("positions").and_then(Value::as_array) {
            for p in positions {
                let asset = str_at(p, "canonical_asset");
                let lv = str_at(p, "long_venue");
                let sv = str_at(p, "short_venue");
                if let Some(row) = b.allocations.iter_mut().find(|r| {
                    r.canonical_asset == asset && r.long_venue == lv && r.short_venue == sv
                }) {
                    row.required_margin_usd = f64_at(p, "total_required_margin_usd");
                    row.liq_distance_pct = f64_at(p, "min_leg_liq_distance_pct");
                    row.long_is_spot = p
                        .get("long_is_spot")
                        .and_then(Value::as_bool)
                        .unwrap_or(row.long_is_spot);
                }
            }
        }
        if let Some(shocks) = margin.get("directional_shocks").and_then(Value::as_array) {
            for s in shocks {
                let deficit = f64_at(s, "maintenance_deficit_usd").unwrap_or(0.);
                let topup = f64_at(s, "initial_topup_usd").unwrap_or(0.);
                b.stress_shocks.push(ShockBar {
                    id: str_at(s, "id"),
                    category: "margin_topup".into(),
                    pnl_usd: -(deficit.max(topup)),
                    within_limit: s
                        .get("reserve_covers_maintenance")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                });
            }
        }
    }

    let wf = read_optional_json(&dir.join("global_walk_forward.json"))?;
    if compare {
        b.comparisons
            .push(comparison::cycle(dir, &cycle, wf.as_ref())?);
    }
    if let Some(wf) = wf {
        if let Some(folds) = wf.get("folds").and_then(Value::as_array) {
            for f in folds {
                b.oos_folds.push(FoldBar {
                    fold_index: f.get("fold_index").and_then(Value::as_u64).unwrap_or(0) as usize,
                    oos_net_usd: f64_at(f, "oos_combined_net_usd").unwrap_or(0.),
                    oos_net_apr_pct: f64_at(f, "oos_net_apr_pct").unwrap_or(0.),
                    oos_max_dd_bps: f64_at(f, "oos_max_dd_bps").unwrap_or(0.),
                    selected_pairs: f.get("selected_pairs").and_then(Value::as_u64).unwrap_or(0)
                        as usize,
                });
            }
        }
    }

    if let Some(corr) = read_optional_json(&dir.join("global_correlation.json"))? {
        let labels = corr
            .get("pairs")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|p| {
                        format!(
                            "{} {}→{}",
                            str_at(p, "canonical_asset"),
                            str_at(p, "long_venue"),
                            str_at(p, "short_venue")
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let matrix = corr
            .get("matrix")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .map(|r| {
                        r.as_array()
                            .map(|vals| vals.iter().map(|v| v.as_f64().unwrap_or(0.)).collect())
                            .unwrap_or_default()
                    })
                    .collect::<Vec<Vec<f64>>>()
            })
            .unwrap_or_default();
        if !labels.is_empty() && labels.len() == matrix.len() {
            b.correlation = Some(CorrMatrix {
                labels,
                matrix,
                effective_independent_bets: f64_at(&corr, "effective_independent_bets")
                    .unwrap_or(0.),
                redundancy_threshold: f64_at(&corr, "redundancy_threshold").unwrap_or(0.75),
            });
        }
    }

    if let Some(stress) = read_optional_json(&dir.join("global_stress.json"))? {
        if let Some(scenarios) = stress.get("scenarios").and_then(Value::as_array) {
            for s in scenarios {
                b.stress_shocks.push(ShockBar {
                    id: str_at(s, "id"),
                    category: "stress".into(),
                    pnl_usd: f64_at(s, "pnl_usd").unwrap_or(0.),
                    within_limit: s
                        .get("within_loss_limit")
                        .and_then(Value::as_bool)
                        .or_else(|| s.get("remains_profitable").and_then(Value::as_bool))
                        .unwrap_or(true),
                });
            }
        }
    }

    if let Some(fric) = read_optional_json(&dir.join("global_friction.json"))? {
        ingest_friction_value(&fric, b);
    }
    Ok(())
}

fn ingest_friction_value(val: &Value, b: &mut DashboardBundle) {
    if let Some(rows) = val.get("capacity_rows").and_then(Value::as_array) {
        for r in rows {
            let find_rung = |target: f64| -> Option<f64> {
                r.get("rungs")?.as_array()?.iter().find_map(|rg| {
                    let n = f64_at(rg, "notional_usd")?;
                    ((n - target).abs() < 1.).then(|| f64_at(rg, "market_impact_bps"))?
                })
            };
            b.friction_rows.push(FrictionCapacityRow {
                canonical_asset: str_at(r, "canonical_asset"),
                route: format!("{} → {}", str_at(r, "long_venue"), str_at(r, "short_venue")),
                live_funding_apr_pct: f64_at(r, "live_funding_apr_pct"),
                max_capacity_within_impact_usd: f64_at(r, "max_capacity_within_impact_usd")
                    .unwrap_or(0.),
                max_profitable_capacity_usd: f64_at(r, "max_profitable_capacity_usd").unwrap_or(0.),
                impact_25k_bps: find_rung(25_000.),
                impact_100k_bps: find_rung(100_000.),
            });
        }
    }
}

fn paper_report(dir: &Path) -> Result<Value> {
    ensure!(
        dir.is_dir(),
        "paper-dir is not a directory: {}",
        dir.display()
    );
    if let Some(saved) = read_optional_json(&dir.join("global_paper_report.json"))? {
        Ok(saved)
    } else {
        Ok(serde_json::to_value(read_paper_report(dir)?)?)
    }
}

fn ingest_paper_dir(dir: &Path, b: &mut DashboardBundle, compare: bool) -> Result<()> {
    let rep_val = paper_report(dir)?;
    if compare {
        b.comparisons.push(comparison::paper(dir, &rep_val)?);
    }
    let ret = f64_at(&rep_val, "return_pct").unwrap_or(0.);
    let polls = rep_val
        .get("polls_completed")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let stop = &rep_val["stop"];
    let stop_eq = f64_at(stop, "final_equity_usd").unwrap_or(0.);
    let max_dd = f64_at(stop, "max_drawdown_pct").unwrap_or(0.);
    let hard = stop["hard_circuit"].as_bool().unwrap_or(false);
    b.kpis.push(KpiCard {
        label: "Paper Equity".into(),
        value: format!("${stop_eq:.2}"),
        subtitle: format!("Return {ret:+.3}% · {polls} polls"),
        tone: comparison::paper_tone(hard, ret),
    });
    b.kpis.push(KpiCard {
        label: "Paper Max DD".into(),
        value: format!("{max_dd:.3}%"),
        subtitle: if hard {
            "HARD CIRCUIT TRIPPED".into()
        } else {
            "Hard circuit clear".into()
        },
        tone: if hard { Tone::Critical } else { Tone::Ok },
    });
    if let Some(pairs) = rep_val.get("pairs").and_then(Value::as_object) {
        for (pair, attr) in pairs {
            b.paper_pairs.push(PaperPairRow {
                pair: pair.clone(),
                opens: attr.get("opens").and_then(Value::as_u64).unwrap_or(0),
                closes: attr.get("closes").and_then(Value::as_u64).unwrap_or(0),
                blocked: attr.get("blocked").and_then(Value::as_u64).unwrap_or(0),
                realized_spread_usd: f64_at(attr, "realized_spread_usd").unwrap_or(0.),
                funding_usd: f64_at(attr, "funding_usd").unwrap_or(0.),
                fees_usd: f64_at(attr, "fees_usd").unwrap_or(0.),
                net_realized_pnl_usd: f64_at(attr, "net_realized_pnl_usd").unwrap_or(0.),
                ending_open_notional_usd: f64_at(attr, "ending_open_notional_usd").unwrap_or(0.),
            });
        }
    }
    let eq_csv = dir.join("equity.csv");
    if b.equity_curve.is_empty() && eq_csv.exists() {
        let text =
            fs::read_to_string(&eq_csv).with_context(|| format!("read {}", eq_csv.display()))?;
        let mut raw = Vec::new();
        for (idx, line) in text.lines().skip(1).enumerate() {
            let cols: Vec<_> = line.split(',').collect();
            if cols.len() >= 4 {
                if let (Ok(eq), Ok(dd)) = (cols[2].parse::<f64>(), cols[3].parse::<f64>()) {
                    if eq.is_finite() && dd.is_finite() {
                        raw.push(CurvePoint {
                            label: format!("P{}", idx + 1),
                            equity_usd: eq,
                            drawdown_pct: dd,
                        });
                    }
                }
            }
        }
        if !raw.is_empty() {
            b.equity_curve = downsample_curve(raw, 180);
        }
    }
    Ok(())
}

pub fn load_dashboard_bundle(
    cycle_dir: Option<&Path>,
    paper_dir: Option<&Path>,
    friction_file: Option<&Path>,
) -> Result<DashboardBundle> {
    load_with_options(
        cycle_dir,
        paper_dir,
        friction_file,
        &DashboardOptions::default(),
    )
}

/// Load a unified dashboard bundle from a cycle directory, paper directory, and/or friction report.
pub(super) fn load_with_options(
    cycle_dir: Option<&Path>,
    paper_dir: Option<&Path>,
    friction_file: Option<&Path>,
    options: &DashboardOptions,
) -> Result<DashboardBundle> {
    ensure!(
        cycle_dir.is_some() || paper_dir.is_some(),
        "provide --cycle-dir and/or --paper-dir"
    );
    let mode = match (cycle_dir.is_some(), paper_dir.is_some()) {
        (true, true) => "combined",
        (true, false) => "cycle",
        (false, true) => "paper",
        (false, false) => unreachable!(),
    };
    let mut bundle = DashboardBundle {
        refresh_secs: options.refresh_secs,
        title: "Meridian Institutional Arbitrage Desk".into(),
        mode: mode.into(),
        ..Default::default()
    };
    let compare = !options.compare_paper_dir.is_empty() || !options.compare_cycle_dir.is_empty();
    if let Some(dir) = cycle_dir {
        ingest_cycle_dir(dir, &mut bundle, compare)?;
    }
    if let Some(dir) = paper_dir {
        ingest_paper_dir(dir, &mut bundle, compare)?;
    }
    for dir in &options.compare_paper_dir {
        bundle
            .comparisons
            .push(comparison::paper(dir, &paper_report(dir)?)?);
    }
    for dir in &options.compare_cycle_dir {
        let wf = read_optional_json(&dir.join("global_walk_forward.json"))?;
        bundle
            .comparisons
            .push(comparison::cycle(dir, &cycle_report(dir)?, wf.as_ref())?);
    }
    if let Some(path) = friction_file {
        let bytes = fs::read(path).with_context(|| format!("read {}", path.display()))?;
        let val: Value =
            serde_json::from_slice(&bytes).with_context(|| format!("parse {}", path.display()))?;
        ingest_friction_value(&val, &mut bundle);
    }
    Ok(bundle)
}
