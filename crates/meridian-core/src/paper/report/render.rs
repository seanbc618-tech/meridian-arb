use std::fmt::Write;

use super::PaperRunReport;

impl PaperRunReport {
    pub(super) fn markdown(&self) -> String {
        let number = |x: Option<f64>| x.map_or_else(|| "—".to_owned(), |v| format!("{v:.4}"));
        let equity = &self.equity;
        let mut out = format!(
            "# Paper run report\n\n{} → {} (Beijing time)\n\n| KPI | Value |\n|---|---:|\n",
            self.start_bjt, self.end_bjt
        );
        for (label, value) in [
            (
                "Strategy",
                self.strategy.clone().unwrap_or_else(|| "—".into()),
            ),
            ("Clean stop", self.clean_stop.to_string()),
            (
                "Stop reason",
                self.stop_reason.clone().unwrap_or_else(|| "—".into()),
            ),
            ("Lock file present", self.lock_file_present.to_string()),
            ("Start equity", number(equity.start_equity)),
            ("End equity", number(equity.end_equity)),
            ("Net PnL", number(equity.net_pnl)),
            ("Return %", number(equity.return_pct)),
            ("Max drawdown %", number(equity.max_drawdown_pct)),
            ("Fees", number(equity.fees_paid)),
            ("Settled funding", number(equity.funding_settled)),
            ("Spread PnL", number(equity.spread_pnl)),
            ("Unrealized PnL", number(equity.end_unrealized)),
            (
                "Opens / closes",
                format!("{} / {}", self.open_count, self.close_count),
            ),
            (
                "Soft / hard circuit",
                format!(
                    "{} / {}",
                    equity.soft_circuit_triggered, equity.hard_circuit_triggered
                ),
            ),
        ] {
            let _ = writeln!(out, "| {label} | {value} |");
        }
        let _ = writeln!(out,"\n## Poll health\n\n- Starts / ends / empty: {} / {} / {}\n- Fetch errors: {}\n\n| Metric | Min | P50 | P95 | Max | Mean |\n|---|---:|---:|---:|---:|---:|",self.poll_starts,self.poll_ends,self.poll_empty_count,self.total_fetch_errors);
        for (label, stats) in [
            ("Fetch ms", &self.fetch_ms),
            ("Elapsed ms", &self.elapsed_ms),
            ("Poll gap s", &self.poll_gap_seconds),
        ] {
            let _ = writeln!(
                out,
                "| {label} | {} | {} | {} | {} | {} |",
                number(stats.min),
                number(stats.p50),
                number(stats.p95),
                number(stats.max),
                number(stats.mean)
            );
        }
        out.push_str("\n## Hourly breakdown\n\n| UTC hour | BJT hour | Polls | Empty | Errors | Fetch p95 / max ms | Signals | Rejects | Top reject reason | Best edge bps | Coin | Opens / closes |\n|---|---|---:|---:|---:|---:|---:|---:|---|---:|---|---:|\n");
        for b in &self.hourly {
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} | {} / {} | {} | {} | {} | {} | {} | {} / {} |",
                b.utc_hour,
                b.bjt_hour,
                b.poll_ends,
                b.poll_empty,
                b.fetch_errors,
                number(b.fetch_ms_p95),
                number(b.fetch_ms_max),
                b.signal_rows,
                b.reject_rows,
                b.top_reject_reason.as_deref().unwrap_or("—"),
                number(b.best_edge_bps),
                b.best_edge_coin.as_deref().unwrap_or("—"),
                b.opens,
                b.closes
            );
        }
        out.push_str("\n## Per coin\n\n| Coin | Rows | Long OKX edge bps | Short OKX edge bps | Best bps | Threshold min–max bps | Rows at threshold or above |\n|---|---:|---:|---:|---:|---:|---:|\n");
        for (coin, stats) in &self.signals.per_coin {
            let _ = writeln!(
                out,
                "| {coin} | {} | {} | {} | {} | {}–{} | {} |",
                stats.rows,
                number(stats.max_edge_losh_bps),
                number(stats.max_edge_lhso_bps),
                number(stats.best_edge_bps),
                number(stats.threshold_bps_min),
                number(stats.threshold_bps_max),
                stats.above_threshold_count
            );
        }
        for (title, counts) in [
            ("Signal actions", &self.signals.signal_action_counts),
            ("Signal reasons", &self.signals.signal_reason_counts),
            ("Events", &self.event_type_counts),
        ] {
            let _ = writeln!(out, "\n## {title}\n");
            for (kind, n) in counts {
                let _ = writeln!(out, "- {kind}: {n}");
            }
        }
        out.push_str("\n## Anomalies\n\n");
        if let Some(gap) = &self.anomalies.longest_poll_gap {
            let _ = writeln!(
                out,
                "- Longest poll gap: {:.2} s ({} → {})",
                gap.gap_seconds, gap.start_bjt, gap.end_bjt
            );
        } else {
            out.push_str("- Longest poll gap: —\n");
        }
        if let Some(episode) = &self.anomalies.max_drawdown_episode {
            let _ = writeln!(
                out,
                "- Max drawdown episode: {:.4}% ({} at {:.4} → {} at {:.4}). Recovery: {}",
                episode.drawdown_pct,
                episode.peak_bjt,
                episode.peak_equity,
                episode.trough_bjt,
                episode.trough_equity,
                episode.recovered_bjt.as_deref().unwrap_or("unrecovered")
            );
        } else {
            out.push_str("- Max drawdown episode: None (0% drawdown)\n");
        }
        if !self.anomalies.slowest_polls.is_empty() {
            out.push_str("\n### Slowest polls\n\n| BJT | Fetch ms | Elapsed ms | Errors |\n|---|---:|---:|---:|\n");
            for poll in &self.anomalies.slowest_polls {
                let _ = writeln!(
                    out,
                    "| {} | {} | {} | {} |",
                    poll.bjt,
                    number(Some(poll.fetch_ms)),
                    number(poll.elapsed_ms),
                    poll.errors
                );
            }
        }
        if !self.anomalies.top_error_hours.is_empty() {
            out.push_str("\n### Top error or empty hours\n\n| UTC hour | BJT hour | Errors | Empty | Max fetch ms | Top reject reason |\n|---|---|---:|---:|---:|---|\n");
            for hour in &self.anomalies.top_error_hours {
                let reason = hour
                    .top_reject_reason
                    .as_deref()
                    .unwrap_or("—")
                    .replace(['\r', '\n'], " ")
                    .replace('|', "&#124;");
                let _ = writeln!(
                    out,
                    "| {} | {} | {} | {} | {} | {} |",
                    hour.utc_hour,
                    hour.bjt_hour,
                    hour.fetch_errors,
                    hour.poll_empty,
                    number(hour.fetch_ms_max),
                    reason
                );
            }
        }
        out
    }
}
