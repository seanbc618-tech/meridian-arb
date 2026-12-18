//! Standalone mobile investor report. All layout dimensions are in CSS pixels.
mod curve;

use super::{charts::escape_html as esc, model::*};
use anyhow::{ensure, Result};
use chrono::DateTime;
use chrono_tz::Asia::Shanghai;
use std::fmt::Write;

const MAX_ROUTES: usize = 6;

fn money(value: f64, decimals: usize) -> String {
    let digits = format!("{:.*}", decimals, value.abs());
    let whole = digits.find('.').unwrap_or(digits.len());
    let mut result = String::from(if value < 0. { "-$" } else { "$" });
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && i < whole && (whole - i).is_multiple_of(3) {
            result.push(',');
        }
        result.push(digit);
    }
    result
}

fn signed(value: f64) -> String {
    let sign = if value > 0. { "+" } else { "" };
    format!("{sign}{}", money(value, 2))
}

fn color(value: f64) -> &'static str {
    if value < 0. {
        "red"
    } else {
        "green"
    }
}

fn metric<'a>(b: &'a DashboardBundle, label: &str) -> Option<&'a KpiCard> {
    b.kpis.iter().find(|card| card.label == label)
}

fn status(b: &DashboardBundle) -> (&'static str, &'static str) {
    if let Some(s) = &b.paper_summary {
        match s.hard_circuit {
            Some(true) => return ("触发风控熔断", "red"),
            None => return ("风控数据不足", "gold"),
            _ if s.soft_circuit_triggers.is_some_and(|n| n > 0) => return ("触发软熔断", "gold"),
            _ => {}
        }
    }
    match metric(b, "Desk Status").map(|k| k.tone) {
        Some(Tone::Critical) => ("风控告警", "red"),
        Some(Tone::Warn) => ("风控预警", "gold"),
        Some(Tone::Ok) => ("风控正常", "green"),
        _ if b.paper_summary.is_some() => ("风控正常", "green"),
        _ => ("风控数据不足", "gold"),
    }
}

fn subtitle(b: &DashboardBundle) -> String {
    if b.mode == "cycle" {
        return format!(
            "策略周期 · {} 个样本外窗口 · 真实盘口 · 零实盘下单",
            b.oos_folds.len()
        );
    }
    let summary = b.paper_summary.as_ref();
    let clock = |ms| DateTime::from_timestamp_millis(ms).map(|t| t.with_timezone(&Shanghai));
    let window = match (
        summary.and_then(|s| s.start_ts_ms).and_then(clock),
        summary.and_then(|s| s.end_ts_ms).and_then(clock),
    ) {
        (Some(a), Some(z)) => format!(
            "{} — {} (BJT)",
            a.format("%Y.%m.%d %H:%M"),
            z.format("%m.%d %H:%M")
        ),
        _ => summary
            .and_then(|s| s.polls_completed)
            .map_or_else(|| "模拟交易".into(), |n| format!("模拟交易 · {n} 轮")),
    };
    format!("{window} · 真实盘口 · 零实盘下单")
}

fn card(label: &str, value: &str, note: &str, tone: &str) -> String {
    format!(
        r#"<article><p>{}</p><strong class="{tone}">{}</strong><p>{}</p></article>"#,
        esc(label),
        esc(value),
        esc(note)
    )
}

fn cycle_kpis(b: &DashboardBundle) -> String {
    let (state, tone) = status(b);
    let mut html = card(
        "风控状态",
        state,
        &format!("{} 项风控检查", b.alerts.len()),
        tone,
    );
    for (key, label, note) in [
        (
            "Allocated Capital",
            "分配资金",
            format!("{} 条配置通道", b.allocations.len()),
        ),
        (
            "Walk-Forward OOS",
            "样本外 Walk-Forward",
            format!("{} 个滚动窗口 · 净收益", b.oos_folds.len()),
        ),
        (
            "Worst Liq Distance",
            "最差强平距离",
            "保证金安全缓冲".into(),
        ),
    ] {
        let kpi = metric(b, key);
        let value = kpi.map_or("—", |k| &k.value);
        let tone = match kpi.map(|k| k.tone) {
            Some(Tone::Critical) => "red",
            Some(Tone::Ok) => "green",
            _ => "blue",
        };
        html += &card(label, value, &note, tone);
    }
    html
}

fn stop_reason(s: &PaperSummary) -> &str {
    match s.stop_reason.as_deref() {
        Some("duration_elapsed") => "定时结束",
        Some("max_polls_reached") => "达到轮次上限",
        Some("hard_circuit_latched") => "熔断停机",
        Some("signal_sigterm") => "信号停止",
        Some("running") => "运行中",
        Some(other) => other,
        None => "状态未知",
    }
}

fn contribution(row: &PaperPairRow, s: &PaperSummary) -> f64 {
    let mark = if s.missing_position_marks {
        0.
    } else {
        row.unrealized_spread_usd
    };
    row.realized_spread_usd + row.funding_usd + mark - row.fees_usd
}

fn paper_kpis(b: &DashboardBundle, s: &PaperSummary) -> String {
    let equity = s.final_equity_usd.map_or("—".into(), |v| money(v, 2));
    let net = s
        .final_equity_usd
        .zip(s.initial_equity_usd)
        .map(|(a, b)| a - b);
    let mut note = net.map_or("净收益率".into(), |v| format!("净收益 {}", signed(v)));
    if let Some(r) = s.return_pct {
        note += &format!(" · {r:+.3}%");
    }
    let mut html = card(
        "最终净值",
        &equity,
        &note,
        s.return_pct.or(net).map_or("blue", color),
    );

    let wins: Vec<_> = b
        .paper_pairs
        .iter()
        .map(|row| contribution(row, s))
        .filter(|v| *v > 0.)
        .collect();
    let basis = if !s.missing_position_marks {
        "含浮盈"
    } else {
        "仅已实现"
    };
    let count = if b.paper_pairs.is_empty() {
        "暂无通道数据".into()
    } else {
        format!("{} / {} 条通道 · {basis}", wins.len(), b.paper_pairs.len())
    };
    let profit = if b.paper_pairs.is_empty() {
        "—".into()
    } else {
        signed(wins.iter().sum())
    };
    html += &card("盈利通道表现", &profit, &count, "green");

    let dd = s
        .max_drawdown_pct
        .map_or("—".into(), |v| format!("{v:.3}%"));
    let mut cushion = s
        .max_drawdown_pct
        .filter(|v| *v > 0.)
        .map_or("5% 参考线".into(), |v| {
            format!("安全垫 {:.0}× (5%线)", 5. / v)
        });
    if let Some(limit) = s.hard_drawdown_pct {
        cushion += &format!(" · 熔断 {limit}%");
    }
    html += &card(
        "最大回撤",
        &dd,
        &cushion,
        if s.hard_circuit == Some(true) {
            "red"
        } else {
            "blue"
        },
    );

    let rate = match (s.polls_completed, s.poll_errors) {
        (Some(n), Some(e)) if n > 0 && e <= n => {
            format!("{:.1}%", (n - e) as f64 * 100. / n as f64)
        }
        _ => "—".into(),
    };
    let mut run = s
        .polls_completed
        .map_or(String::new(), |n| format!("{n} 轮 · "));
    if s.hard_circuit == Some(false) && s.soft_circuit_triggers == Some(0) {
        run += "零熔断 · ";
    }
    run += stop_reason(s);
    let stability = s.poll_errors.map_or("连续运行稳定率".into(), |e| {
        format!("连续运行稳定率 · {e} 轮异常")
    });
    html + &card(&stability, &rate, &run, "gold")
}

fn route_name(pair: &str) -> String {
    let mut parts = pair.split('|');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(asset), Some(long), Some(short), None) => {
            let long = long.replace("_spot", " 现货");
            let short = short.strip_suffix("_perp").unwrap_or(short);
            format!("{asset}  {long} → {short}")
        }
        _ => pair.into(),
    }
}

fn route_count(b: &DashboardBundle) -> usize {
    let n = if b.mode == "cycle" {
        b.allocations.len()
    } else {
        b.paper_pairs.len()
    };
    n.min(MAX_ROUTES)
}

fn routes(b: &DashboardBundle, s: &PaperSummary, html: &mut String) -> Result<()> {
    if route_count(b) == 0 {
        return Ok(());
    }
    let mut rows = Vec::new();
    if b.mode == "cycle" {
        html.push_str("<section><h2>核心配置通道<small>年化净收益 · 分配资金</small></h2>");
        for a in &b.allocations {
            let name = format!(
                "{}  {} → {}",
                a.canonical_asset, a.long_venue, a.short_venue
            );
            let apr = a.net_apr_pct.map_or("—".into(), |v| format!("{v:+.2}%"));
            rows.push((a.notional_usd, name, apr, money(a.notional_usd, 0), "blue"));
        }
    } else {
        let deployed = s
            .deployed_notional_usd
            .map_or(String::new(), |v| format!("部署 {}", money(v, 0)));
        let basis = if !s.missing_position_marks {
            "含浮盈净贡献"
        } else {
            "已实现净贡献"
        };
        write!(
            html,
            "<section><h2>盈亏归因拆解 · {basis}<small>{deployed}</small></h2>"
        )?;
        for p in &b.paper_pairs {
            let v = contribution(p, s);
            let trades = format!("开仓 {} · 平仓 {}", p.opens, p.closes);
            rows.push((v.abs(), route_name(&p.pair), trades, signed(v), color(v)));
        }
    }
    rows.sort_by(|a, b| b.0.total_cmp(&a.0));
    let max = rows[0].0;
    for (weight, name, meta, value, tone) in rows.into_iter().take(MAX_ROUTES) {
        let width = if max > 0. { weight / max * 100. } else { 0. };
        write!(
            html,
            r#"<div class="route"><div class="row"><b class="clip">{}</b><small>{}</small><b class="{tone}">{value}</b></div>
<div class="track"><i class="{tone}" style="width:{width:.2}%"></i></div></div>"#,
            esc(&name),
            esc(&meta)
        )?;
    }
    html.push_str("</section>");
    Ok(())
}

fn comparisons(rows: &[ComparisonRow], html: &mut String) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let best = rows
        .iter()
        .filter_map(|r| r.numeric_return_pct)
        .max_by(f64::total_cmp);
    html.push_str("<section><h2>多轮运行对比<small>收益率最高项标绿框</small></h2>");
    for row in rows {
        let class = if best.is_some() && row.numeric_return_pct == best {
            " best"
        } else {
            ""
        };
        let kind = if row.kind == "cycle" {
            "策略周期"
        } else {
            "模拟盘"
        };
        let primary = row
            .primary_metric
            .replace("equity", "净值")
            .replace("OOS net", "样本外净收益");
        let dd = row
            .max_dd_pct
            .map_or(String::new(), |v| format!(" · 回撤 {v:.3}%"));
        let ret = row
            .numeric_return_pct
            .map_or("—".into(), |v| format!("{v:+.3}%"));
        let tone = row.numeric_return_pct.map_or("blue", color);
        write!(
            html,
            r#"<div class="slot"><div class="run{class}"><div class="clip">{kind} · {}<p>{}{dd}</p></div><b class="{tone}">{ret}</b></div></div>"#,
            esc(&row.label),
            esc(&primary)
        )?;
    }
    html.push_str("</section>");
    Ok(())
}

/// Keep in sync with investor_cn.css. Every optional section adds a gap, border,
/// padding and heading, then exactly the number of rows that are rendered.
pub(super) fn estimate_investor_cn_height(b: &DashboardBundle) -> u32 {
    let mut height = 22 + 68 + 12 + (92 * 2 + 10) + 12 + 80 + 20;
    let panel = 12 + 2 + 26 + 28;
    if !curve::points(b).is_empty() {
        height += panel + 156 + 20;
    }
    let routes = route_count(b) as u32;
    if routes > 0 {
        height += panel + 41 * routes;
    }
    if !b.comparisons.is_empty() {
        height += panel + 54 * b.comparisons.len() as u32;
    }
    height
}

pub fn render_investor_cn_html(b: &DashboardBundle) -> Result<String> {
    ensure!(
        !b.orders_submitted,
        "investor report requires orders_submitted: false"
    );
    let title = match b.mode.as_str() {
        "cycle" => "策略周期运行战报",
        "combined" => "综合实盘运行战报",
        _ => "实盘模拟运行战报",
    };
    let (state, tone) = status(b);
    let empty = PaperSummary {
        missing_position_marks: !b.paper_pairs.iter().any(|p| p.unrealized_spread_usd != 0.),
        ..Default::default()
    };
    let summary = b.paper_summary.as_ref().unwrap_or(&empty);
    let kpis = if b.mode == "cycle" {
        cycle_kpis(b)
    } else {
        paper_kpis(b, summary)
    };
    let mut html = format!(
        r#"<!DOCTYPE html>
<html lang="zh-CN"><head><meta charset="utf-8"><meta name="viewport" content="width=480">
<title>Meridian · {title}</title><style>{}</style></head><body><main>
<header><span class="badge {tone}">{state}</span><div class="brand">MERIDIAN 跨所中性套利</div>
<h1>{title}</h1><p>{}</p></header><div class="grid">{kpis}</div>"#,
        include_str!("investor_cn.css"),
        esc(&subtitle(b))
    );
    curve::render(b, summary, &mut html)?;
    routes(b, summary, &mut html)?;
    comparisons(&b.comparisons, &mut html)?;
    write!(
        html,
        r#"<footer><div class="trust"><div><b>{} 家</b><p>全球所统一引擎</p></div>
<div><b>零实盘下单</b><p>orders_submitted: false</p></div>
<div><b>真实公开盘口</b><p>离线确定性可复现</p></div></div>
<p>仅供研究交流 · 模拟及历史表现不代表未来收益，不构成投资建议</p></footer></main></body></html>"#,
        crate::global::venues::VENUES.len()
    )?;
    Ok(html)
}
