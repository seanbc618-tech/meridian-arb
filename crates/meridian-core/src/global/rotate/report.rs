use super::GlobalRotateReport;
use crate::{global::regime::RegimeClass, paper::runtime::csv_row};
use anyhow::Result;
use std::fmt::Write;

fn regime(value: Option<RegimeClass>) -> &'static str {
    match value {
        None => "all",
        Some(RegimeClass::Spiky) => "spiky",
        Some(RegimeClass::MeanReverting) => "mean-reverting",
        Some(RegimeClass::Persistent) => "persistent",
        Some(RegimeClass::Structural) => "structural",
        Some(RegimeClass::Negative) => "negative",
    }
}

impl GlobalRotateReport {
    pub fn json(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    pub fn markdown(&self) -> Result<String> {
        let mut out = format!(
            "# Global rotation schedules\n\n{} ranked by {}. {} skipped. No orders submitted.\n\n\
            Each fold uses training-only selection. Net results deduct transfer drag. RoRM uses mean required margin. Calmar uses the worst fold drawdown.\n\n",
            self.schedules.len(), serde_json::to_value(self.config.objective)?, self.skipped_schedules.len()
        );
        out.push_str("| Rank | Cadence days | Train days | Min regime | Folds | OOS days | Raw USD | Drag USD | Net USD | APR % | DD bps | Avg margin USD | Peak margin USD | Worst liq % | Buffer OK | RoRM APR % | Calmar | RoRM Calmar |\n\
            |---:|---:|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---:|---:|---:|\n");
        let opt = |v: Option<f64>| v.map_or_else(|| "—".into(), |x| format!("{x:.4}"));
        for (i, r) in self.schedules.iter().enumerate() {
            writeln!(
                out,
                "| {} | {} | {} | {} | {} | {} | {:.4} | {:.4} | {:.4} | {:.4} | {:.4} | {:.2} | {:.2} | {} | {} | {} | {} | {} |",
                i + 1,
                r.cadence_days,
                r.train_days,
                regime(r.min_regime),
                r.folds_evaluated,
                r.oos_span_days,
                r.raw_oos_net_usd,
                r.total_transfer_drag_usd,
                r.net_oos_after_transfer_usd,
                r.net_oos_apr_pct,
                r.worst_fold_oos_dd_bps,
                r.avg_required_margin_usd,
                r.peak_required_margin_usd,
                opt(r.worst_liq_distance_pct),
                r.all_folds_within_liq_buffer,
                opt(r.return_on_margin_apr_pct),
                opt(r.calmar),
                opt(r.rorm_calmar),
            )?;
        }
        if !self.skipped_schedules.is_empty() {
            out.push_str("\n## Skipped schedules\n\n");
            for s in &self.skipped_schedules {
                writeln!(
                    out,
                    "- {}d cadence, {}d training, {} — {}",
                    s.cadence_days,
                    s.train_days,
                    regime(s.min_regime),
                    s.reason
                )?;
            }
        }
        Ok(out)
    }

    pub fn csv(&self) -> String {
        let mut out = String::from("cadence_days,train_days,min_regime,folds_evaluated,oos_span_days,raw_oos_net_usd,total_transfer_drag_usd,net_oos_after_transfer_usd,net_oos_apr_pct,worst_fold_oos_dd_bps,avg_required_margin_usd,peak_required_margin_usd,worst_liq_distance_pct,all_folds_within_liq_buffer,return_on_margin_apr_pct,calmar,rorm_calmar\r\n");
        let opt = |v: Option<f64>| v.map_or_else(String::new, |x| x.to_string());
        for r in &self.schedules {
            out.push_str(&csv_row([
                r.cadence_days.to_string(),
                r.train_days.to_string(),
                regime(r.min_regime).into(),
                r.folds_evaluated.to_string(),
                r.oos_span_days.to_string(),
                r.raw_oos_net_usd.to_string(),
                r.total_transfer_drag_usd.to_string(),
                r.net_oos_after_transfer_usd.to_string(),
                r.net_oos_apr_pct.to_string(),
                r.worst_fold_oos_dd_bps.to_string(),
                r.avg_required_margin_usd.to_string(),
                r.peak_required_margin_usd.to_string(),
                opt(r.worst_liq_distance_pct),
                r.all_folds_within_liq_buffer.to_string(),
                opt(r.return_on_margin_apr_pct),
                opt(r.calmar),
                opt(r.rorm_calmar),
            ]));
            out.push_str("\r\n");
        }
        out
    }
}
