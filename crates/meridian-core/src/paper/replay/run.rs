use super::{
    csv::ReplayCsv,
    summary::{CoinReplayStats, Counts, ReplaySummary},
};
use crate::{
    download::report_directory,
    paper::{
        engine::Engine,
        record::{read_frames, RecordedFrame},
    },
    universe::is_banned_from_cfg,
    Config,
};
use anyhow::{ensure, Context, Result};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::BufReader,
    path::{Path, PathBuf},
};

/// Optional bounds and artifact exports for a replay.
#[derive(Clone, Copy, Default)]
pub struct ReplayOptions {
    pub start_ms: Option<i64>,
    pub end_ms: Option<i64>,
    pub export_csv: bool,
}

pub fn replay(cfg: Config, input: &Path, reports_dir: &Path) -> Result<ReplaySummary> {
    replay_many(cfg, &[input.to_owned()], reports_dir, None, None)
}

pub fn replay_many(
    cfg: Config,
    inputs: &[PathBuf],
    reports_dir: &Path,
    start_ms: Option<i64>,
    end_ms: Option<i64>,
) -> Result<ReplaySummary> {
    replay_with_options(
        cfg,
        inputs,
        reports_dir,
        ReplayOptions {
            start_ms,
            end_ms,
            ..Default::default()
        },
    )
}

pub fn replay_with_options(
    cfg: Config,
    inputs: &[PathBuf],
    reports_dir: &Path,
    options: ReplayOptions,
) -> Result<ReplaySummary> {
    let recording = Recording::read(inputs, options.start_ms, options.end_ms)?;
    let mut csv = options.export_csv.then(ReplayCsv::new);
    let mut summary = evaluate_recording(cfg, &recording, csv.as_mut())?;
    summary.report_dir = report_directory(reports_dir)?;
    if let Some(csv) = csv {
        csv.write(&mut summary, "")?;
    }
    fs::write(
        summary.report_dir.join("replay_l2.json"),
        serde_json::to_vec_pretty(&summary)?,
    )?;
    fs::write(summary.report_dir.join("replay_l2.md"), summary.markdown())?;
    Ok(summary)
}

pub(super) struct Recording<'a> {
    pub(super) inputs: &'a [PathBuf],
    pub(super) window_start_ms: Option<i64>,
    pub(super) window_end_ms: Option<i64>,
    frames: Vec<(usize, RecordedFrame)>,
}

impl<'a> Recording<'a> {
    pub(super) fn read(
        inputs: &'a [PathBuf],
        start_ms: Option<i64>,
        end_ms: Option<i64>,
    ) -> Result<Self> {
        ensure!(
            !inputs.is_empty(),
            "at least one recording input is required"
        );
        ensure!(
            start_ms.zip(end_ms).is_none_or(|(start, end)| start <= end),
            "start-ms cannot exceed end-ms"
        );
        let mut frames = Vec::new();
        let mut previous = None;
        for (session, input) in inputs.iter().enumerate() {
            let file =
                File::open(input).with_context(|| format!("open recording {}", input.display()))?;
            let mut has_frames = false;
            for (index, frame) in read_frames(BufReader::new(file)).enumerate() {
                let frame = frame.with_context(|| format!("read recording {}", input.display()))?;
                ensure!(
                    previous.is_none_or(|ts| frame.ts_ms > ts),
                    "non-increasing timestamp at frame {} in {}: {}{}",
                    index + 1,
                    input.display(),
                    frame.ts_ms,
                    if index == 0 {
                        " (input sessions overlap or are out of chronological order)"
                    } else {
                        ""
                    }
                );
                has_frames = true;
                previous = Some(frame.ts_ms);
                if start_ms.is_none_or(|start| frame.ts_ms >= start)
                    && end_ms.is_none_or(|end| frame.ts_ms <= end)
                {
                    frames.push((session, frame));
                }
            }
            ensure!(
                has_frames,
                "recording contains 0 frames: {}",
                input.display()
            );
        }
        ensure!(
            !frames.is_empty(),
            "recording contains 0 frames in selected window"
        );
        Ok(Self {
            inputs,
            window_start_ms: start_ms,
            window_end_ms: end_ms,
            frames,
        })
    }
}

fn count(counts: &mut Counts, value: String) {
    *counts.entry(value).or_default() += 1;
}

fn maximum(target: &mut Option<f64>, value: Option<f64>) {
    if let Some(x) = value {
        *target = Some(target.map_or(x, |old| old.max(x)));
    }
}

pub(super) fn evaluate_recording(
    cfg: Config,
    recording: &Recording<'_>,
    mut csv: Option<&mut ReplayCsv>,
) -> Result<ReplaySummary> {
    let (_, first) = recording
        .frames
        .first()
        .context("recording contains 0 frames")?;
    let start_ts_ms = first.ts_ms;
    let schema_version = first.schema_version;
    let mut engine = Engine::new(cfg, None, start_ts_ms)?;
    let start_equity = engine.cfg.capital_usd;
    let mut peak_equity = start_equity;
    let mut max_drawdown_pct = 0.0_f64;
    let mut end_equity = Some(start_equity);
    let mut unrealized_pnl = Some(0.0);
    let mut previous = None;
    let mut empty_frames = 0;
    let mut frame_count = 0;
    let mut per_coin: BTreeMap<String, CoinReplayStats> = BTreeMap::new();
    let mut signal_action_counts = Counts::new();
    let mut signal_reason_counts = Counts::new();
    let mut event_type_counts = Counts::new();
    let mut current_session = None;
    for (index, (session, frame)) in recording.frames.iter().enumerate() {
        if current_session != Some(*session) {
            engine.clear_confirmation();
            current_session = Some(*session);
        }
        previous = Some(frame.ts_ms);
        frame_count += 1;
        if frame.markets.is_empty() {
            empty_frames += 1;
            engine.clear_confirmation();
            continue;
        }
        for (coin, market) in &frame.markets {
            let snap = &market.snap;
            ensure!(
                coin == &snap.coin && !is_banned_from_cfg(coin, &engine.cfg),
                "invalid or blacklisted market at frame {}",
                index + 1
            );
            let stats = per_coin.entry(coin.clone()).or_default();
            stats.frames_seen += 1;
            maximum(
                &mut stats.max_abs_funding_spread_bps,
                snap.okx_funding_rate
                    .zip(snap.hl_funding_hourly)
                    .map(|(okx, hl)| (okx - hl).abs() * 10_000.0),
            );
        }
        engine
            .step(&frame.markets, frame.ts_ms)
            .with_context(|| format!("engine step at frame {}", index + 1))?;
        end_equity = engine.equity(&frame.markets);
        unrealized_pnl = engine.unreal(&frame.markets);
        if let Some(equity) = end_equity {
            peak_equity = peak_equity.max(equity);
            if peak_equity > 0.0 {
                max_drawdown_pct =
                    max_drawdown_pct.max((peak_equity - equity) / peak_equity * 100.0);
            }
        }
        if let Some(csv) = csv.as_deref_mut() {
            csv.capture(
                &engine,
                frame.ts_ms,
                end_equity,
                unrealized_pnl,
                peak_equity,
            );
        }
        for (coin, decision) in engine.signals.drain(..) {
            let stats = per_coin.entry(coin).or_default();
            maximum(
                &mut stats.max_long_okx_edge_bps,
                decision.detail_f64("edge_losh_bps"),
            );
            maximum(
                &mut stats.max_short_okx_edge_bps,
                decision.detail_f64("edge_lhso_bps"),
            );
            count(&mut signal_action_counts, decision.action);
            count(&mut signal_reason_counts, decision.reason);
        }
        for event in engine.events.drain(..) {
            if let Some(kind) = event["type"].as_str() {
                count(&mut event_type_counts, kind.to_owned());
                if kind == "close" {
                    let coin = event["coin"].as_str().context("close event missing coin")?;
                    per_coin.entry(coin.into()).or_default().closed_trades += 1;
                }
            }
        }
    }
    let end_ts_ms = previous.unwrap_or(start_ts_ms);
    let wallet = &engine.state.portfolio;
    for coin in wallet.positions.keys() {
        per_coin.entry(coin.clone()).or_default().open_at_end = true;
    }
    let risk = &engine.state.risk;
    let net_pnl = end_equity.map(|equity| equity - start_equity);
    Ok(ReplaySummary {
        input_path: recording.inputs[0].clone(),
        input_paths: recording.inputs.to_vec(),
        sessions: recording.inputs.len(),
        window_start_ms: recording.window_start_ms,
        window_end_ms: recording.window_end_ms,
        report_dir: PathBuf::new(),
        equity_csv: None,
        trades_csv: None,
        strategy: engine.cfg.strategy.clone(),
        schema_version,
        frames: frame_count,
        empty_frames,
        start_ts_ms,
        end_ts_ms,
        duration_seconds: (i128::from(end_ts_ms) - i128::from(start_ts_ms)) as f64 / 1000.0,
        start_equity,
        end_equity,
        net_pnl,
        return_pct: net_pnl.map(|x| x / start_equity * 100.0),
        max_drawdown_pct,
        peak_equity,
        closed_trades: event_type_counts.get("close").copied().unwrap_or(0),
        open_positions_at_end: wallet.positions.len(),
        fees_paid: wallet.fees,
        funding_settled: wallet.funding,
        realized_pnl: wallet.spread_pnl + wallet.funding - wallet.fees,
        unrealized_pnl,
        pending_okx_funding_count: engine.state.pending_okx_len(),
        pending_hl_funding_count: engine.state.pending_hl_len(),
        daily_soft_halt: false, // The engine has a soft drawdown circuit only.
        daily_hard_halt: risk.hard_circuit
            && event_type_counts.contains_key("hard_circuit_daily_loss"),
        drawdown_halt: risk.soft_circuit || event_type_counts.contains_key("hard_circuit_drawdown"),
        unresolved_exposure: !engine.state.residuals.is_empty(),
        signal_action_counts,
        signal_reason_counts,
        event_type_counts,
        per_coin,
    })
}
