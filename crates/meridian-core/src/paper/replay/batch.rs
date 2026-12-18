use super::{
    csv::ReplayCsv,
    run::{evaluate_recording, Recording, ReplayOptions},
    summary::{input_header, ReplaySummary},
};
use crate::{download::report_directory, Config};
use anyhow::{ensure, Context, Result};
use serde::Serialize;
use std::{
    fmt::Write,
    fs,
    path::{Path, PathBuf},
};

const BATCH_STRATEGIES: &[&str] = &["hl_okx_basis", "funding_carry", "patient_funding_carry"];

#[derive(Serialize)]
pub struct ReplayBatchSummary {
    pub report_dir: PathBuf,
    pub input_path: PathBuf,
    pub input_paths: Vec<PathBuf>,
    pub sessions: usize,
    pub window_start_ms: Option<i64>,
    pub window_end_ms: Option<i64>,
    pub runs: Vec<ReplayBatchRun>,
}

#[derive(Serialize)]
pub struct ReplayBatchRun {
    pub entry_gate_bps: f64,
    pub alt_entry_gate_bps: Option<f64>,
    #[serde(flatten)]
    pub outcome: ReplaySummary,
}

pub fn replay_batch(
    cfg: Config,
    input: &Path,
    reports_dir: &Path,
    compare_strategies: bool,
    grid: Option<&str>,
) -> Result<ReplayBatchSummary> {
    replay_batch_many(
        cfg,
        &[input.to_owned()],
        reports_dir,
        compare_strategies,
        grid,
        None,
        None,
    )
}

// Keep the owning signature for existing callers.
#[allow(clippy::needless_pass_by_value)]
pub fn replay_batch_many(
    cfg: Config,
    inputs: &[PathBuf],
    reports_dir: &Path,
    compare_strategies: bool,
    grid: Option<&str>,
    start_ms: Option<i64>,
    end_ms: Option<i64>,
) -> Result<ReplayBatchSummary> {
    replay_batch_with_options(
        &cfg,
        inputs,
        reports_dir,
        compare_strategies,
        grid,
        ReplayOptions {
            start_ms,
            end_ms,
            ..Default::default()
        },
    )
}

pub fn replay_batch_with_options(
    cfg: &Config,
    inputs: &[PathBuf],
    reports_dir: &Path,
    compare_strategies: bool,
    grid: Option<&str>,
    options: ReplayOptions,
) -> Result<ReplayBatchSummary> {
    use crate::{
        config::param_f64,
        risk::{assert_shared_caps, round_trip_hurdle_bps},
    };
    let grid = grid
        .map(|csv| {
            let mut values = csv
                .split(',')
                .map(|cell| {
                    let value: f64 = cell
                        .trim()
                        .parse()
                        .with_context(|| format!("invalid entry-bps-grid value {cell:?}"))?;
                    ensure!(value.is_finite(), "entry-bps-grid values must be finite");
                    Ok(value)
                })
                .collect::<Result<Vec<_>>>()?;
            values.sort_by(f64::total_cmp);
            values.dedup();
            Ok::<_, anyhow::Error>(values)
        })
        .transpose()?;
    let strategies = if compare_strategies {
        BATCH_STRATEGIES
    } else {
        &[cfg.strategy.as_str()]
    };
    let mut setups = Vec::new();
    for &strategy in strategies {
        ensure!(
            BATCH_STRATEGIES.contains(&strategy),
            "entry grid is unsupported for {strategy}"
        );
        let basis = strategy == "hl_okx_basis";
        let params = cfg.params(strategy);
        let effective = if basis {
            cfg.fees.major_entry_threshold_bps
        } else {
            round_trip_hurdle_bps(cfg, Some(&params))?
        };
        let floor = if basis {
            effective.max(32.0)
        } else {
            effective
                .max(27.0)
                .max(param_f64(&params, "entry_funding_bps").unwrap_or(27.0))
        };
        for gate in grid.as_deref().unwrap_or(&[effective]) {
            let mut tuned = cfg.clone();
            tuned.strategy = strategy.into();
            if grid.is_some() {
                ensure!(
                    *gate >= floor,
                    "entry-bps-grid {gate} is below locked floor {floor} bps for {strategy}"
                );
                if basis {
                    tuned.fees.major_entry_threshold_bps = *gate;
                    tuned.fees.alt_entry_threshold_bps =
                        tuned.fees.alt_entry_threshold_bps.max(40.0).max(*gate);
                } else {
                    tuned
                        .params_mut(strategy)
                        .insert("min_cover_bps".into(), serde_json::json!(gate));
                }
            }
            assert_shared_caps(&tuned)?;
            let alt = basis.then_some(tuned.fees.alt_entry_threshold_bps);
            setups.push((tuned, *gate, alt));
        }
    }
    let recording = Recording::read(inputs, options.start_ms, options.end_ms)?;
    let mut outcomes = Vec::new();
    for (tuned, entry_gate_bps, alt_entry_gate_bps) in setups {
        let mut csv = options.export_csv.then(ReplayCsv::new);
        let outcome = evaluate_recording(tuned, &recording, csv.as_mut())?;
        outcomes.push((
            ReplayBatchRun {
                entry_gate_bps,
                alt_entry_gate_bps,
                outcome,
            },
            csv,
        ));
    }
    let report_dir = report_directory(reports_dir)?;
    let mut runs = Vec::with_capacity(outcomes.len());
    for (mut run, csv) in outcomes {
        run.outcome.report_dir = report_dir.clone();
        if let Some(csv) = csv {
            // Strategy names are from BATCH_STRATEGIES; gates are finite and deduplicated.
            let suffix = format!("_{}_{}", run.outcome.strategy, run.entry_gate_bps);
            csv.write(&mut run.outcome, &suffix)?;
        }
        runs.push(run);
    }
    let batch = ReplayBatchSummary {
        report_dir,
        input_path: recording.inputs[0].clone(),
        input_paths: recording.inputs.to_vec(),
        sessions: recording.inputs.len(),
        window_start_ms: recording.window_start_ms,
        window_end_ms: recording.window_end_ms,
        runs,
    };
    let mut md=format!("# Offline L2 strategy comparison\n\n{}| Strategy | Entry Gate bps | End Equity | Net PnL | Return % | Max DD % | Trades | Open | Fees | Funding | Realized | Halts |\n|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|\n",input_header(&batch.input_paths,batch.window_start_ms,batch.window_end_ms));
    let number = |x: Option<f64>| x.map_or_else(|| "—".into(), |v| format!("{v:.6}"));
    for run in &batch.runs {
        let s = &run.outcome;
        let gate = run.alt_entry_gate_bps.map_or_else(
            || run.entry_gate_bps.to_string(),
            |alt| format!("{} / {alt} (alt)", run.entry_gate_bps),
        );
        let halts = [
            (s.daily_soft_halt, "daily soft"),
            (s.daily_hard_halt, "daily hard"),
            (s.drawdown_halt, "drawdown"),
            (s.unresolved_exposure, "unresolved exposure"),
        ]
        .into_iter()
        .filter_map(|(active, name)| active.then_some(name))
        .collect::<Vec<_>>()
        .join(", ");
        writeln!(
            md,
            "| {} | {gate} | {} | {} | {} | {:.6} | {} | {} | {:.6} | {:.6} | {:.6} | {} |",
            s.strategy,
            number(s.end_equity),
            number(s.net_pnl),
            number(s.return_pct),
            s.max_drawdown_pct,
            s.closed_trades,
            s.open_positions_at_end,
            s.fees_paid,
            s.funding_settled,
            s.realized_pnl,
            if halts.is_empty() { "none" } else { &halts }
        )?;
    }
    fs::write(
        batch.report_dir.join("replay_l2_compare.json"),
        serde_json::to_vec_pretty(&batch)?,
    )?;
    fs::write(batch.report_dir.join("replay_l2_compare.md"), md)?;
    Ok(batch)
}
