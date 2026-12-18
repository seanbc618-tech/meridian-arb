use super::summary::ReplaySummary;
use crate::paper::{
    engine::Engine,
    runtime::{csv_row, display},
};
use anyhow::Result;
use serde_json::Value;
use std::{fmt::Write, fs};

const EQUITY_HEADER: &str = "ts_ms,bjt,utc,equity,drawdown_pct,fees,funding,spread_pnl,unrealized,okx_usdt,hl_usdc,usdc_usdt,open_positions,soft_circuit,hard_circuit";
const TRADES_HEADER: &str =
    "ts_ms,bjt,utc,event_type,coin,direction,qty,okx_px,hl_px,fee,spread_pnl,funding_amount,reason";

pub(super) struct ReplayCsv {
    equity: String,
    trades: String,
}

fn csv_stamp(ts: i64) -> [String; 3] {
    let clock = crate::timeutil::clocks(ts);
    [
        ts.to_string(),
        display(&clock["beijing"]),
        display(&clock["utc"]),
    ]
}

impl ReplayCsv {
    pub(super) fn new() -> Self {
        Self {
            equity: format!("{EQUITY_HEADER}\n"),
            trades: format!("{TRADES_HEADER}\n"),
        }
    }

    pub(super) fn capture(
        &mut self,
        engine: &Engine,
        ts: i64,
        equity: Option<f64>,
        unrealized: Option<f64>,
        peak: f64,
    ) {
        let stamp = csv_stamp(ts);
        let wallet = &engine.state.portfolio;
        let risk = &engine.state.risk;
        let optional = |v: Option<f64>| v.map(|n| n.to_string()).unwrap_or_default();
        let drawdown = equity
            .filter(|_| peak > 0.)
            .map(|v| (peak - v) / peak * 100.);
        let row = stamp.clone().into_iter().chain([
            optional(equity),
            optional(drawdown),
            wallet.fees.to_string(),
            wallet.funding.to_string(),
            wallet.spread_pnl.to_string(),
            optional(unrealized),
            wallet.okx_usdt.to_string(),
            wallet.hl_usdc.to_string(),
            engine.fx.to_string(),
            wallet.positions.len().to_string(),
            risk.soft_circuit.to_string(),
            risk.hard_circuit.to_string(),
        ]);
        let _ = writeln!(self.equity, "{}", csv_row(row));
        let mut execution: Option<&Value> = None;
        for event in &engine.events {
            let kind = event["type"].as_str().unwrap_or_default();
            if kind == "exec" {
                execution = Some(event);
                continue;
            }
            if !matches!(
                kind,
                "open" | "close" | "funding_okx" | "funding_hl" | "funding_gap"
            ) {
                continue;
            }
            let mut direction = display(&event["direction"]);
            let mut qty = display(&event["qty"]);
            let mut okx_px = display(&event["paper_mark"]);
            let mut hl_px = display(&event["paper_oracle"]);
            let mut fee = String::new();
            let mut reason = display(&event["reason"]);
            if matches!(kind, "open" | "close") {
                if let Some(exec) = execution
                    .take()
                    .filter(|exec| exec["coin"] == event["coin"])
                {
                    if let Some(fills) = exec["fills"].as_array() {
                        let okx = fills.iter().find(|f| f["venue"] == "okx");
                        let hl = fills.iter().find(|f| f["venue"] == "hl");
                        if let (Some(okx), Some(hl)) = (okx, hl) {
                            okx_px = display(&okx["px"]);
                            hl_px = display(&hl["px"]);
                            qty = display(&okx["qty"]);
                            fee = optional(
                                okx["fee"]
                                    .as_f64()
                                    .zip(hl["fee"].as_f64())
                                    .map(|(o, h)| o + h * engine.fx),
                            );
                            if kind == "close" {
                                direction =
                                    if okx["buy"] == false { "losh" } else { "lhso" }.into();
                            }
                        }
                    }
                    if reason.is_empty() {
                        reason = display(&exec["reason"]);
                    }
                }
            }
            let row = stamp.clone().into_iter().chain([
                kind.into(),
                display(&event["coin"]),
                direction,
                qty,
                okx_px,
                hl_px,
                fee,
                display(&event["spread"]),
                display(&event["amount"]),
                reason,
            ]);
            let _ = writeln!(self.trades, "{}", csv_row(row));
        }
    }

    pub(super) fn write(self, summary: &mut ReplaySummary, suffix: &str) -> Result<()> {
        let equity = summary
            .report_dir
            .join(format!("replay_equity{suffix}.csv"));
        let trades = summary
            .report_dir
            .join(format!("replay_trades{suffix}.csv"));
        fs::write(&equity, self.equity)?;
        fs::write(&trades, self.trades)?;
        summary.equity_csv = Some(equity);
        summary.trades_csv = Some(trades);
        Ok(())
    }
}
