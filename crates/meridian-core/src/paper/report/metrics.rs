use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path};

use super::{count, hour, DrawdownEpisode, EquityStats, HourAccumulator, SignalStats};
use crate::paper::engine::State;
use crate::timeutil::bjt_full;
use crate::universe::is_banned;

fn max(slot: &mut Option<f64>, next: f64) {
    *slot = Some(slot.map_or(next, |old| old.max(next)));
}
fn min(slot: &mut Option<f64>, next: f64) {
    *slot = Some(slot.map_or(next, |old| old.min(next)));
}

#[derive(Clone, Copy)]
enum CsvField {
    Start,
    Bare,
    Quoted,
    Closed,
}

/// Accept CRLF and LF record separators, including embedded quoted newlines.
fn csv_records(text: &str, mut visit: impl FnMut(usize, &[String]) -> Result<()>) -> Result<()> {
    use CsvField::*;
    let mut chars = text.chars().peekable();
    let mut mode = Start;
    let mut field = String::new();
    let mut row = Vec::new();
    let mut line = 1;
    let mut row_line = 1;
    while let Some(ch) = chars.next() {
        match (mode, ch) {
            (Quoted, '"') if chars.peek() == Some(&'"') => {
                chars.next();
                field.push('"');
            }
            (Quoted, '"') => mode = Closed,
            (Quoted, ch) => field.push(ch),
            (Start, '"') => mode = Quoted,
            (_, ',') => {
                row.push(std::mem::take(&mut field));
                mode = Start;
            }
            (_, '\n' | '\r') => {
                if ch == '\r' {
                    ensure!(chars.next() == Some('\n'), "bare CR at line {line}");
                    line += 1;
                }
                row.push(std::mem::take(&mut field));
                visit(row_line, &row).with_context(|| format!("CSV line {row_line}"))?;
                row.clear();
                mode = Start;
                row_line = line + usize::from(ch == '\n');
            }
            (Closed, _) | (Bare, '"') => anyhow::bail!("unexpected character at CSV line {line}"),
            (_, ch) => {
                field.push(ch);
                mode = Bare;
            }
        }
        line += usize::from(ch == '\n');
    }
    ensure!(
        !matches!(mode, Quoted),
        "unterminated quoted CSV field at line {row_line}"
    );
    if !row.is_empty() || !matches!(mode, Start) {
        row.push(field);
        visit(row_line, &row).with_context(|| format!("CSV line {row_line}"))?;
    }
    Ok(())
}

fn csv(path: &Path, fields: &[&str], mut row: impl FnMut(&[&str]) -> Result<()>) -> Result<()> {
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let mut header: Option<(usize, Vec<usize>)> = None;
    csv_records(&text, |_, record| {
        if let Some((width, indices)) = &header {
            ensure!(record.len() == *width, "incorrect CSV column count");
            let selected: Vec<&str> = indices
                .iter()
                .map(|i: &usize| record[*i].as_str())
                .collect();
            row(&selected)
        } else {
            let indices = fields
                .iter()
                .map(|name| {
                    let mut found = record.iter().enumerate().filter(|(_, cell)| cell == name);
                    let (index, _) = found
                        .next()
                        .with_context(|| format!("missing header column {name}"))?;
                    ensure!(found.next().is_none(), "duplicate header column {name}");
                    Ok(index)
                })
                .collect::<Result<Vec<_>>>()?;
            header = Some((record.len(), indices));
            Ok(())
        }
    })
    .with_context(|| format!("parse {}", path.display()))?;
    ensure!(header.is_some(), "missing header in {}", path.display());
    Ok(())
}

fn number(cell: &str) -> Result<Option<f64>> {
    if cell.is_empty() {
        return Ok(None);
    }
    let value: f64 = cell
        .parse()
        .with_context(|| format!("invalid number {cell:?}"))?;
    ensure!(value.is_finite(), "non-finite number");
    Ok(Some(value))
}

pub(super) fn equity(
    path: &Path,
    state: Option<&State>,
) -> Result<(EquityStats, Option<DrawdownEpisode>)> {
    let mut stats = EquityStats::default();
    let mut peak_ts = 0;
    let mut episode: Option<DrawdownEpisode> = None;
    csv(
        path,
        &[
            "ts_ms",
            "equity",
            "fees",
            "funding",
            "spread_pnl",
            "unrealized",
            "usdc_usdt",
            "n_positions",
            "soft_circuit",
            "hard_circuit",
            "okx_usdt",
            "hl_usdc",
        ],
        |row| {
            let ts = row[0].parse::<i64>()?;
            stats.equity_rows += 1;
            stats.end_equity = number(row[1])?;
            if let Some(value) = stats.end_equity {
                stats.start_equity.get_or_insert(value);
                min(&mut stats.min_equity, value);
                if let Some(active) = &mut episode {
                    if active.recovered_ts_ms.is_none()
                        && ts > active.trough_ts_ms
                        && value >= active.peak_equity
                    {
                        active.recovered_ts_ms = Some(ts);
                        active.recovered_bjt = Some(bjt_full(ts));
                    }
                }
                if stats.max_equity.is_none_or(|peak| value > peak) {
                    peak_ts = ts;
                }
                max(&mut stats.max_equity, value);
                if let Some(peak) = stats.max_equity.filter(|x| *x > 0.0) {
                    let drawdown_pct = (peak - value) / peak * 100.0;
                    max(&mut stats.max_drawdown_pct, drawdown_pct);
                    if drawdown_pct > 0.0
                        && episode.as_ref().is_none_or(|old| {
                            drawdown_pct > old.drawdown_pct
                                || (drawdown_pct == old.drawdown_pct && ts < old.trough_ts_ms)
                        })
                    {
                        episode = Some(DrawdownEpisode {
                            peak_ts_ms: peak_ts,
                            peak_bjt: bjt_full(peak_ts),
                            peak_equity: peak,
                            trough_ts_ms: ts,
                            trough_bjt: bjt_full(ts),
                            trough_equity: value,
                            drawdown_pct,
                            recovered_ts_ms: None,
                            recovered_bjt: None,
                        });
                    }
                }
            }
            stats.fees_paid = Some(number(row[2])?.context("missing fees")?);
            stats.funding_settled = Some(number(row[3])?.context("missing funding")?);
            stats.spread_pnl = Some(number(row[4])?.context("missing spread PnL")?);
            stats.end_unrealized = number(row[5])?;
            let fx = number(row[6])?.context("missing FX")?;
            min(&mut stats.fx_min, fx);
            max(&mut stats.fx_max, fx);
            stats.end_open_positions = Some(row[7].parse()?);
            stats.soft_circuit_triggered |= row[8].parse::<bool>()?;
            stats.hard_circuit_triggered |= row[9].parse::<bool>()?;
            for cash in &row[10..] {
                number(cash)?.context("missing wallet balance")?;
            }
            Ok(())
        },
    )?;
    stats.net_pnl = stats
        .end_equity
        .zip(stats.start_equity)
        .map(|(end, start)| end - start);
    stats.return_pct = stats
        .net_pnl
        .zip(stats.start_equity.filter(|x| *x != 0.0))
        .map(|(pnl, start)| pnl / start * 100.0);
    if let Some(state) = state {
        stats.fees_paid = Some(state.portfolio.fees);
        stats.funding_settled = Some(state.portfolio.funding);
        stats.spread_pnl = Some(state.portfolio.spread_pnl);
        stats.end_open_positions = Some(state.portfolio.positions.len());
        stats.soft_circuit_triggered |= state.risk.soft_circuit;
        stats.hard_circuit_triggered |= state.risk.hard_circuit;
        stats.unresolved_exposure = Some(!state.residuals.is_empty());
        stats.pending_okx_funding_count = Some(state.pending_okx_len());
        stats.pending_hl_funding_count = Some(state.pending_hl_len());
    }
    Ok((stats, episode))
}

pub(super) fn signals(
    path: &Path,
    hours: &mut BTreeMap<i64, HourAccumulator>,
) -> Result<SignalStats> {
    let mut stats = SignalStats::default();
    csv(
        path,
        &[
            "ts_ms",
            "coin",
            "action",
            "reason",
            "exec_losh_bps",
            "exec_lhso_bps",
            "edge_losh_bps",
            "edge_lhso_bps",
            "threshold_bps",
            "details_json",
        ],
        |row| {
            let ts = row[0].parse::<i64>()?;
            let [coin, action, reason] = [row[1], row[2], row[3]];
            ensure!(
                !coin.is_empty() && !action.is_empty() && !reason.is_empty(),
                "missing signal identity"
            );
            ensure!(!is_banned(coin, None, None), "blacklisted signal symbol");
            let details: Value = serde_json::from_str(row[9]).context("invalid details_json")?;
            ensure!(details.is_object(), "details_json must be an object");
            stats.signal_rows += 1;
            count(&mut stats.signal_action_counts, action);
            count(&mut stats.signal_reason_counts, reason);
            let coin_stats = stats.per_coin.entry(coin.into()).or_default();
            coin_stats.rows += 1;
            count(&mut coin_stats.reason_counts, reason);
            let long = number(row[6])?;
            let short = number(row[7])?;
            let best = long.into_iter().chain(short).reduce(f64::max);
            let hourly = hour(hours, ts)?;
            hourly.bucket.signal_rows += 1;
            if action == "reject" {
                hourly.bucket.reject_rows += 1;
                count(&mut hourly.rejects, reason);
            }
            if let Some(edge) = best {
                let b = &mut hourly.bucket;
                if b.best_edge_bps.is_none_or(|old| edge > old)
                    || (b.best_edge_bps == Some(edge)
                        && b.best_edge_coin.as_deref().is_some_and(|old| coin < old))
                {
                    b.best_edge_bps = Some(edge);
                    b.best_edge_coin = Some(coin.into());
                }
            }
            for (slot, next) in [
                (&mut coin_stats.max_exec_losh_bps, number(row[4])?),
                (&mut coin_stats.max_exec_lhso_bps, number(row[5])?),
                (&mut coin_stats.max_edge_losh_bps, long),
                (&mut coin_stats.max_edge_lhso_bps, short),
                (&mut coin_stats.best_edge_bps, best),
            ] {
                if let Some(next) = next {
                    max(slot, next);
                }
            }
            if let Some(threshold) = number(row[8])? {
                min(&mut coin_stats.threshold_bps_min, threshold);
                max(&mut coin_stats.threshold_bps_max, threshold);
                coin_stats.above_threshold_count +=
                    usize::from(best.is_some_and(|edge| edge >= threshold));
            }
            Ok(())
        },
    )?;
    Ok(stats)
}
