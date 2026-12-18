//! Pure zero-IO SVG chart builders & strict HTML escaping.

use super::model::{
    AllocationRow, ComparisonRow, CorrMatrix, CurvePoint, FoldBar, PaperPairRow, ShockBar,
};
use std::fmt::Write;

/// Escape HTML special characters so untrusted data can never inject markup or script.
pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    // Keep URL-like text from report fields inert in the offline artifact.
    out.replace("://", "&#58;//")
}

/// Dual-panel SVG showing Equity curve (top) and inverted Drawdown % (bottom).
pub fn svg_equity_drawdown(points: &[CurvePoint]) -> String {
    equity_chart(points, "eqGrad")
}

pub(super) fn equity_chart(points: &[CurvePoint], gradient: &str) -> String {
    if points.is_empty() {
        return "<div class=\"empty\">No equity curve data available.</div>".into();
    }
    let w = 820.0_f64;
    let h = 290.0_f64;
    let pad_l = 64.0_f64;
    let pad_r = 20.0_f64;
    let eq_top = 18.0_f64;
    let eq_h = 155.0_f64;
    let dd_top = 200.0_f64;
    let dd_h = 68.0_f64;
    let plot_w = w - pad_l - pad_r;

    let min_eq = points
        .iter()
        .map(|p| p.equity_usd)
        .fold(f64::INFINITY, f64::min);
    let max_eq = points
        .iter()
        .map(|p| p.equity_usd)
        .fold(f64::NEG_INFINITY, f64::max);
    let eq_span = (max_eq - min_eq).max(1.0);
    let max_dd = points
        .iter()
        .map(|p| p.drawdown_pct)
        .fold(0.1_f64, f64::max);

    let x_at = |i: usize| -> f64 {
        if points.len() <= 1 {
            pad_l + plot_w / 2.
        } else {
            pad_l + (i as f64 / (points.len() - 1) as f64) * plot_w
        }
    };
    let y_eq = |v: f64| eq_top + eq_h - ((v - min_eq) / eq_span) * eq_h;
    let y_dd = |d: f64| dd_top + (d / max_dd) * dd_h;

    let mut eq_pts = String::new();
    let mut dd_pts = String::new();
    for (i, p) in points.iter().enumerate() {
        let x = x_at(i);
        let _ = write!(eq_pts, "{x:.1},{:.1} ", y_eq(p.equity_usd));
        let _ = write!(dd_pts, "{x:.1},{:.1} ", y_dd(p.drawdown_pct));
    }
    let last_x = x_at(points.len() - 1);
    let first_x = x_at(0);
    let eq_base = eq_top + eq_h;
    let markers = if let [p] = points {
        format!(
            r##"<circle cx="{first_x}" cy="{:.1}" r="3" fill="#10b981"/><circle cx="{first_x}" cy="{:.1}" r="3" fill="#ef4444"/>"##,
            y_eq(p.equity_usd),
            y_dd(p.drawdown_pct)
        )
    } else {
        String::new()
    };

    format!(
        "<svg viewBox=\"0 0 {w} {h}\" class=\"chart\" role=\"img\" aria-label=\"Equity and Drawdown\">\
        <defs><linearGradient id=\"{gradient}\" x1=\"0\" y1=\"0\" x2=\"0\" y2=\"1\">\
        <stop offset=\"0%\" stop-color=\"#10b981\" stop-opacity=\"0.35\"/>\
        <stop offset=\"100%\" stop-color=\"#10b981\" stop-opacity=\"0.02\"/></linearGradient></defs>\
        <line x1=\"{pad_l}\" y1=\"{eq_top}\" x2=\"{last_x:.1}\" y2=\"{eq_top}\" stroke=\"#1f2937\" stroke-dasharray=\"3,3\"/>\
        <line x1=\"{pad_l}\" y1=\"{eq_base}\" x2=\"{last_x:.1}\" y2=\"{eq_base}\" stroke=\"#334155\"/>\
        <text x=\"6\" y=\"{:.1}\" fill=\"#94a3b8\" font-size=\"11\">${max_eq:.0}</text>\
        <text x=\"6\" y=\"{:.1}\" fill=\"#94a3b8\" font-size=\"11\">${min_eq:.0}</text>\
        <polygon points=\"{first_x:.1},{eq_base:.1} {eq_pts}{last_x:.1},{eq_base:.1}\" fill=\"url(#{gradient})\"/>\
        <polyline points=\"{eq_pts}\" fill=\"none\" stroke=\"#10b981\" stroke-width=\"2.2\"/>\
        <line x1=\"{pad_l}\" y1=\"{dd_top}\" x2=\"{last_x:.1}\" y2=\"{dd_top}\" stroke=\"#334155\"/>\
        <text x=\"6\" y=\"{:.1}\" fill=\"#94a3b8\" font-size=\"10\">DD 0%</text>\
        <text x=\"6\" y=\"{:.1}\" fill=\"#f87171\" font-size=\"10\">-{max_dd:.2}%</text>\
        <polygon points=\"{first_x:.1},{dd_top:.1} {dd_pts}{last_x:.1},{dd_top:.1}\" fill=\"rgba(239,68,68,0.28)\"/>\
        <polyline points=\"{dd_pts}\" fill=\"none\" stroke=\"#ef4444\" stroke-width=\"1.6\"/>\
        {markers}</svg>",
        eq_top + 10.,
        eq_base,
        dd_top + 10.,
        dd_top + dd_h,
    )
}

/// Bar chart of Walk-Forward OOS folds (net USD & APR labels).
pub fn svg_oos_folds(folds: &[FoldBar]) -> String {
    if folds.is_empty() {
        return "<div class=\"empty\">No walk-forward OOS folds available.</div>".into();
    }
    let w = 820.0_f64;
    let h = 230.0_f64;
    let pad_l = 60.0_f64;
    let pad_r = 20.0_f64;
    let top = 26.0_f64;
    let bot = 192.0_f64;
    let span = folds
        .iter()
        .map(|f| f.oos_net_usd.abs())
        .fold(1.0_f64, f64::max);
    let mid_y = (top + bot) / 2.;
    let half_h = (bot - top) / 2. - 8.;
    let slot = (w - pad_l - pad_r) / folds.len() as f64;
    let bar_w = (slot * 0.62).clamp(16., 90.);

    let mut body = format!(
        "<svg viewBox=\"0 0 {w} {h}\" class=\"chart\" role=\"img\" aria-label=\"Walk-Forward OOS Folds\">\
        <line x1=\"{pad_l}\" y1=\"{mid_y:.1}\" x2=\"{:.1}\" y2=\"{mid_y:.1}\" stroke=\"#475569\" stroke-width=\"1.2\"/>\
        <text x=\"6\" y=\"{:.1}\" fill=\"#94a3b8\" font-size=\"11\">+${span:.0}</text>\
        <text x=\"6\" y=\"{:.1}\" fill=\"#94a3b8\" font-size=\"11\">$0</text>\
        <text x=\"6\" y=\"{:.1}\" fill=\"#94a3b8\" font-size=\"11\">-${span:.0}</text>",
        w - pad_r,
        top + 10.,
        mid_y + 4.,
        bot,
    );
    for (i, f) in folds.iter().enumerate() {
        let cx = pad_l + slot * (i as f64 + 0.5);
        let bh = (f.oos_net_usd.abs() / span) * half_h;
        let (y, color, ty) = if f.oos_net_usd >= 0. {
            (mid_y - bh, "#10b981", mid_y - bh - 5.)
        } else {
            (mid_y, "#ef4444", mid_y + bh + 13.)
        };
        let _ = write!(
            body,
            "<rect x=\"{:.1}\" y=\"{y:.1}\" width=\"{bar_w:.1}\" height=\"{:.1}\" rx=\"4\" fill=\"{color}\"/>\
            <text x=\"{cx:.1}\" y=\"{ty:.1}\" text-anchor=\"middle\" fill=\"#e2e8f0\" font-size=\"11\">{:+.1}</text>\
            <text x=\"{cx:.1}\" y=\"{:.1}\" text-anchor=\"middle\" fill=\"#94a3b8\" font-size=\"11\">F{} ({:+.1}%)</text>",
            cx - bar_w / 2.,
            bh.max(2.),
            f.oos_net_usd,
            h - 10.,
            f.fold_index,
            f.oos_net_apr_pct,
        );
    }
    body.push_str("</svg>");
    body
}

/// Square diverging heatmap for synchronized hourly MTM correlation.
pub fn svg_correlation_heatmap(corr: &CorrMatrix) -> String {
    let n = corr.labels.len();
    if n == 0 || corr.matrix.len() != n {
        return "<div class=\"empty\">No correlation matrix available.</div>".into();
    }
    let cell = 44.0_f64;
    let label_w = 185.0_f64;
    let top_h = 26.0_f64;
    let w = label_w + n as f64 * cell + 16.;
    let h = top_h + n as f64 * cell + 16.;
    let mut out = format!(
        "<svg viewBox=\"0 0 {w:.0} {h:.0}\" class=\"chart\" role=\"img\" aria-label=\"Correlation Matrix\">\
        <text x=\"6\" y=\"16\" fill=\"#94a3b8\" font-size=\"11\">N_eff {:.2} · Warn ≥ {:.2}</text>",
        corr.effective_independent_bets, corr.redundancy_threshold
    );
    for (i, label) in corr.labels.iter().enumerate() {
        let y = top_h + i as f64 * cell;
        let short = if label.len() > 24 {
            &label[..24]
        } else {
            label
        };
        let _ = write!(
            out,
            "<text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"end\" fill=\"#cbd5e1\" font-size=\"10\">{}</text>",
            label_w - 8.,
            y + cell * 0.62,
            escape_html(short),
        );
        for (j, val) in corr.matrix[i].iter().copied().enumerate() {
            let x = label_w + j as f64 * cell;
            let fill = if i == j {
                "#1e293b".to_owned()
            } else if val >= corr.redundancy_threshold {
                format!("rgba(239,68,68,{:.2})", (0.35 + val.abs() * 0.55).min(0.9))
            } else if val >= 0. {
                format!("rgba(245,158,11,{:.2})", (0.12 + val * 0.55).min(0.75))
            } else {
                format!("rgba(56,189,248,{:.2})", (0.15 + val.abs() * 0.65).min(0.8))
            };
            let _ = write!(
                out,
                "<rect x=\"{x:.1}\" y=\"{y:.1}\" width=\"{:.1}\" height=\"{:.1}\" rx=\"4\" fill=\"{fill}\" stroke=\"#0f172a\"/>\
                <text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"middle\" fill=\"#f8fafc\" font-size=\"10\">{val:.2}</text>",
                cell - 3.,
                cell - 3.,
                x + cell / 2. - 1.5,
                y + cell * 0.58,
            );
        }
    }
    out.push_str("</svg>");
    out
}

/// Horizontal bar chart for Stress P&L & Margin Rally Top-Up deficits.
pub fn svg_stress_waterfall(shocks: &[ShockBar]) -> String {
    if shocks.is_empty() {
        return "<div class=\"empty\">No stress or margin shocks available.</div>".into();
    }
    let w = 820.0_f64;
    let row_h = 26.0_f64;
    let h = 24. + shocks.len() as f64 * row_h;
    let label_w = 220.0_f64;
    let plot_w = w - label_w - 110.;
    let max_abs = shocks
        .iter()
        .map(|s| s.pnl_usd.abs())
        .fold(1.0_f64, f64::max);
    let mut out = format!(
        "<svg viewBox=\"0 0 {w} {h:.0}\" class=\"chart\" role=\"img\" aria-label=\"Stress and Margin Shocks\">"
    );
    for (i, s) in shocks.iter().enumerate() {
        let y = 14. + i as f64 * row_h;
        let bw = (s.pnl_usd.abs() / max_abs) * plot_w;
        let fill = if !s.within_limit {
            "#ef4444"
        } else if s.pnl_usd >= 0. {
            "#10b981"
        } else {
            "#f59e0b"
        };
        let _ = write!(
            out,
            "<text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"end\" fill=\"#cbd5e1\" font-size=\"11\">{}</text>\
            <rect x=\"{label_w}\" y=\"{:.1}\" width=\"{:.1}\" height=\"16\" rx=\"3\" fill=\"{fill}\"/>\
            <text x=\"{:.1}\" y=\"{:.1}\" fill=\"#e2e8f0\" font-size=\"11\">{:+.0} USD</text>",
            label_w - 10.,
            y + 12.,
            escape_html(&s.id),
            y,
            bw.max(3.),
            label_w + bw.max(3.) + 8.,
            y + 12.,
            s.pnl_usd,
        );
    }
    out.push_str("</svg>");
    out
}

/// Horizontal liquidation-distance safety gauges with 25% institutional danger threshold line.
pub fn svg_liq_gauges(allocs: &[AllocationRow]) -> String {
    if allocs.is_empty() {
        return "<div class=\"empty\">No portfolio positions available.</div>".into();
    }
    let w = 820.0_f64;
    let row_h = 28.0_f64;
    let h = 28. + allocs.len() as f64 * row_h;
    let label_w = 240.0_f64;
    let plot_w = w - label_w - 90.;
    let thresh_x = label_w + (25. / 60.) * plot_w;
    let mut out = format!(
        "<svg viewBox=\"0 0 {w} {h:.0}\" class=\"chart\" role=\"img\" aria-label=\"Liquidation Distance Gauges\">\
        <line x1=\"{thresh_x:.1}\" y1=\"8\" x2=\"{thresh_x:.1}\" y2=\"{:.1}\" stroke=\"#ef4444\" stroke-dasharray=\"4,3\"/>\
        <text x=\"{:.1}\" y=\"14\" fill=\"#f87171\" font-size=\"10\">25% floor</text>",
        h - 8.,
        thresh_x + 4.,
    );
    for (i, a) in allocs.iter().enumerate() {
        let y = 22. + i as f64 * row_h;
        let label = format!("{} {}→{}", a.canonical_asset, a.long_venue, a.short_venue);
        let pct = a.liq_distance_pct.unwrap_or(60.);
        let bw = (pct.clamp(0., 60.) / 60.) * plot_w;
        let fill = if pct < 25. {
            "#ef4444"
        } else if pct < 35. {
            "#f59e0b"
        } else {
            "#10b981"
        };
        let txt = a
            .liq_distance_pct
            .map_or_else(|| "∞ Cash".into(), |v| format!("{v:.1}%"));
        let _ = write!(
            out,
            "<text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"end\" fill=\"#cbd5e1\" font-size=\"11\">{}</text>\
            <rect x=\"{label_w}\" y=\"{y:.1}\" width=\"{plot_w:.1}\" height=\"16\" rx=\"4\" fill=\"#1e293b\"/>\
            <rect x=\"{label_w}\" y=\"{y:.1}\" width=\"{:.1}\" height=\"16\" rx=\"4\" fill=\"{fill}\"/>\
            <text x=\"{:.1}\" y=\"{:.1}\" fill=\"#e2e8f0\" font-size=\"11\">{txt}</text>",
            label_w - 10.,
            y + 12.,
            escape_html(&label),
            bw.max(4.),
            label_w + plot_w + 10.,
            y + 12.,
        );
    }
    out.push_str("</svg>");
    out
}

/// Signed percentage returns share one zero line and scale across runs.
pub fn svg_run_comparison(rows: &[ComparisonRow]) -> String {
    let height = 34 * rows.len() + 16;
    let scale = rows
        .iter()
        .filter_map(|row| row.numeric_return_pct)
        .map(f64::abs)
        .fold(0., f64::max);
    let mut svg = format!(
        r##"<svg class="chart" viewBox="0 0 900 {height}" role="img" aria-label="Run Comparison">
        <path d="M530 4V{height}" stroke="#64748b"/>"##
    );
    for (i, row) in rows.iter().enumerate() {
        let y = 34 * i + 24;
        let label = escape_html(&row.label);
        let short = if row.label.chars().count() > 30 {
            format!(
                "{}…",
                escape_html(&row.label.chars().take(29).collect::<String>())
            )
        } else {
            label.clone()
        };
        let _ = write!(
            svg,
            r##"<g><title>{label}</title><text x="4" y="{y}" font-size="13" fill="#cbd5e1">{} · {short}</text>"##,
            escape_html(&row.kind)
        );
        let value = if let Some(ret) = row.numeric_return_pct {
            let width = if scale > 0. {
                ret.abs() / scale * 245.
            } else {
                0.
            };
            let (x, color) = if ret < 0. {
                (530. - width, "#ef4444")
            } else {
                (530., "#10b981")
            };
            let _ = write!(
                svg,
                r#"<rect x="{x:.2}" y="{}" width="{width:.2}" height="18" rx="3" fill="{color}"/>"#,
                y - 14
            );
            format!("{ret:+.3}%")
        } else {
            "—".into()
        };
        let _ = write!(
            svg,
            r##"<text x="890" y="{y}" text-anchor="end" fill="#e5e7eb" font-size="14">{value}</text></g>"##
        );
    }
    svg.push_str("</svg>");
    svg
}

/// Signed realized PnL on a common USD scale centered at zero.
pub fn svg_paper_pair_pnl(pairs: &[PaperPairRow]) -> String {
    if pairs.is_empty() {
        return r#"<div class="empty">No paper pair PnL available.</div>"#.into();
    }
    let height = 32 * pairs.len() + 26;
    let scale = pairs
        .iter()
        .map(|p| p.net_realized_pnl_usd.abs())
        .fold(0., f64::max);
    let mut svg = format!(
        r##"<svg class="chart" viewBox="0 0 900 {height}" role="img" aria-label="Per-Pair Net Realized PnL">
        <text x="530" y="13" text-anchor="middle" fill="#94a3b8" font-size="12">$0</text>
        <path d="M530 18V{height}" stroke="#64748b"/>"##
    );
    for (i, p) in pairs.iter().enumerate() {
        let y = 32 * i + 40;
        let net = p.net_realized_pnl_usd;
        let width = if scale > 0. {
            net.abs() / scale * 240.
        } else {
            0.
        };
        let (x, color) = if net < 0. {
            (530. - width, "#dc143c")
        } else if net > 0. {
            (530., "#10b981")
        } else {
            (530., "#94a3b8")
        };
        let label = escape_html(&p.pair);
        let short = if p.pair.chars().count() > 36 {
            format!(
                "{}…",
                escape_html(&p.pair.chars().take(35).collect::<String>())
            )
        } else {
            label.clone()
        };
        let _ = write!(
            svg,
            r##"<g><title>{label} · {net:+.4} USD</title>
            <text x="4" y="{y}" font-size="12" fill="#cbd5e1">{short}</text>
            <rect x="{x:.2}" y="{}" width="{width:.2}" height="18" rx="3" fill="{color}"/>
            <text x="895" y="{y}" text-anchor="end" font-size="13" fill="#e5e7eb">{net:+.4} USD</text></g>"##,
            y - 14,
        );
    }
    svg.push_str("</svg>");
    svg
}
