use super::{esc, money, CurvePoint, DashboardBundle, PaperSummary};
use anyhow::Result;
use std::fmt::Write;

pub(super) fn points(b: &DashboardBundle) -> &[CurvePoint] {
    if b.paper_equity_curve.is_empty() {
        &b.equity_curve
    } else {
        &b.paper_equity_curve
    }
}

pub(super) fn render(b: &DashboardBundle, s: &PaperSummary, html: &mut String) -> Result<()> {
    let curve = points(b);
    let Some(first) = curve.first() else {
        return Ok(());
    };
    let paper = !b.paper_equity_curve.is_empty() || b.mode == "paper";
    let capital = if paper {
        s.initial_equity_usd
    } else {
        b.cycle_capital_usd
    };
    let base = capital.unwrap_or(first.equity_usd);
    let mut low = 0;
    let mut high = 0;
    for (i, p) in curve.iter().enumerate() {
        if p.equity_usd < curve[low].equity_usd {
            low = i;
        }
        if p.equity_usd > curve[high].equity_usd {
            high = i;
        }
    }
    let min = base.min(curve[low].equity_usd);
    let max = base.max(curve[high].equity_usd);
    let pad_l = 56.;
    let last = curve.len() - 1;
    let x = |i: usize| pad_l + 344. * i as f64 / last.max(1) as f64;
    let y = |v: f64| {
        if max > min {
            116. - (v - min) / (max - min) * 94.
        } else {
            69.
        }
    };
    let title = if paper {
        "实时净值曲线"
    } else {
        "策略周期净值曲线"
    };
    let end = money(curve[last].equity_usd, 2);
    write!(
        html,
        r##"<section><h2>{title}<small>终值 {end}</small></h2>
<svg viewBox="0 0 410 156" role="img" aria-label="{title}">
<defs><linearGradient id="eqGrad" x2="0" y2="1"><stop stop-color="#34d399" stop-opacity=".32"/><stop offset="1" stop-color="#34d399" stop-opacity="0"/></linearGradient></defs>"##
    )?;
    for (i, v) in [base, max, (min + max) / 2., min].into_iter().enumerate() {
        let axis = y(v);
        let (stroke, dash) = if i == 0 {
            ("#94a3b8", "4 4")
        } else if (axis - y(base)).abs() < 14. {
            continue;
        } else {
            ("#1e293b", "none")
        };
        let label = money(v, 0);
        let size = (80. / label.len() as f64).min(9.);
        write!(
            html,
            r#"<line x1="56" x2="400" y1="{axis:.1}" y2="{axis:.1}" stroke="{stroke}" stroke-dasharray="{dash}"/><text x="50" y="{:.1}" text-anchor="end" style="font-size:{size:.1}px">{label}</text>"#,
            axis + 3.
        )?;
    }
    let mut indices: Vec<usize> = if curve.len() <= 140 {
        (0..curve.len()).collect()
    } else {
        let step = (curve.len() - 1) as f64 / 139.;
        let mut idxs: Vec<usize> = (0..140)
            .map(|k| ((k as f64) * step).round() as usize)
            .map(|i| i.min(last))
            .collect();
        idxs.extend([0, low, high, last]);
        idxs.sort_unstable();
        idxs.dedup();
        idxs
    };
    let mut line = String::new();
    for i in indices.drain(..) {
        write!(line, "{:.2},{:.2} ", x(i), y(curve[i].equity_usd))?;
    }
    write!(
        html,
        r##"<polygon points="56,134 {line}{:.2},134" fill="url(#eqGrad)"/><polyline points="{line}" stroke="#34d399" stroke-width="1.9" stroke-linejoin="round" stroke-linecap="round" fill="none"/>"##,
        x(last)
    )?;
    for (i, label, color, dy) in [
        (high, "峰值", "#34d399", -8.),
        (low, "低点", "#fb7185", 14.),
    ] {
        if low == high && dy > 0. {
            continue;
        }
        let v = curve[i].equity_usd;
        let (cx, cy) = (x(i), y(v));
        let (anchor, dx) = if cx > 228. {
            ("end", -5.)
        } else {
            ("start", 5.)
        };
        write!(
            html,
            r#"<circle cx="{cx:.2}" cy="{cy:.2}" r="3" fill="{color}"/><text x="{:.2}" y="{:.2}" text-anchor="{anchor}" fill="{color}">{label} {}</text>"#,
            cx + dx,
            cy + dy,
            money(v, 2)
        )?;
    }
    let ticks = last.min(4);
    for k in 0..=ticks {
        let i = k * last / ticks.max(1);
        let anchor = if i == 0 {
            "start"
        } else if i == last {
            "end"
        } else {
            "middle"
        };
        write!(
            html,
            r#"<text x="{:.2}" y="149" text-anchor="{anchor}">{}</text>"#,
            x(i),
            esc(&curve[i].label)
        )?;
    }
    let note = if paper {
        s.total_fees_usd.map_or("模拟手续费暂无数据".into(), |v| {
            format!("模拟手续费合计 {}", money(v, 2))
        })
    } else {
        "历史组合 · 按小时计价".into()
    };
    write!(
        html,
        r#"</svg><p class="note">{note}<span>零实盘下单</span></p></section>"#
    )?;
    Ok(())
}
