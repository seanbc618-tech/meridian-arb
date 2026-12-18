//! Zero-dependency single-file institutional dark-mode HTML/CSS/JS dashboard renderer.

use super::{
    charts::{
        equity_chart, escape_html, svg_correlation_heatmap, svg_equity_drawdown, svg_liq_gauges,
        svg_oos_folds, svg_paper_pair_pnl, svg_run_comparison, svg_stress_waterfall,
    },
    model::{ComparisonRow, DashboardBundle, Tone},
};
use anyhow::Result;
use std::fmt::Write;

const CSS: &str = r#"
:root{--bg:#0b0f17;--card:#111827;--card2:#162033;--border:#1f2937;--text:#e5e7eb;--muted:#94a3b8;--ok:#10b981;--warn:#f59e0b;--crit:#ef4444;--accent:#38bdf8}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--text);font:14px/1.5 -apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,sans-serif}
header{display:flex;justify-content:space-between;align-items:center;padding:18px 28px;border-bottom:1px solid var(--border);background:#0f1624}
h1{margin:0;font-size:18px;letter-spacing:.3px}.badge{padding:4px 10px;border-radius:999px;font-size:11px;font-weight:600;border:1px solid var(--border);background:var(--card2);color:var(--muted)}
.badge.ok{color:var(--ok);border-color:rgba(16,185,129,.35)}.badge.warn{color:var(--warn);border-color:rgba(245,158,11,.35)}.badge.critical{color:var(--crit);border-color:rgba(239,68,68,.35)}
main{max-width:1360px;margin:0 auto;padding:22px 28px 48px}
.kpis{display:grid;grid-template-columns:repeat(auto-fit,minmax(200px,1fr));gap:14px;margin-bottom:20px}
.kpi{background:var(--card);border:1px solid var(--border);border-radius:10px;padding:14px 16px}
.kpi .lbl{font-size:11px;text-transform:uppercase;letter-spacing:.6px;color:var(--muted)}
.kpi .val{font:700 22px/1.3 ui-monospace,SFMono-Regular,Menlo,monospace;margin:4px 0}
.kpi.ok .val{color:var(--ok)}.kpi.warn .val{color:var(--warn)}.kpi.critical .val{color:var(--crit)}
.kpi .sub{font-size:12px;color:var(--muted)}
.tabs{display:flex;gap:8px;flex-wrap:wrap;margin-bottom:18px;border-bottom:1px solid var(--border);padding-bottom:10px}
.tab{background:var(--card);color:var(--muted);border:1px solid var(--border);border-radius:8px;padding:7px 14px;cursor:pointer;font-weight:600;font-size:13px}
.tab.active{background:var(--card2);color:#fff;border-color:var(--accent)}
.panel{display:none}.panel.active{display:block}
.grid2{display:grid;grid-template-columns:repeat(auto-fit,minmax(420px,1fr));gap:16px;margin-bottom:16px}
.card{background:var(--card);border:1px solid var(--border);border-radius:10px;padding:16px;margin-bottom:16px;overflow-x:auto}
.card h2{margin:0 0 12px;font-size:14px;text-transform:uppercase;letter-spacing:.6px;color:#cbd5e1}
.chart{width:100%;height:auto;display:block}
.empty{color:var(--muted);padding:18px;text-align:center;border:1px dashed var(--border);border-radius:8px}
.toolbar{display:flex;gap:10px;margin-bottom:10px;align-items:center}
input.filter{background:#0b1220;border:1px solid var(--border);color:var(--text);padding:6px 10px;border-radius:6px;width:260px}
table{width:100%;border-collapse:collapse;font-size:13px}th,td{padding:8px 10px;border-bottom:1px solid var(--border);text-align:left;white-space:nowrap}
th{color:var(--muted);font-size:11px;text-transform:uppercase;letter-spacing:.5px;cursor:pointer;user-select:none}
td.num,th.num{text-align:right;font-family:ui-monospace,SFMono-Regular,Menlo,monospace}
tr:hover td{background:rgba(56,189,248,.05)}
.pill{padding:2px 8px;border-radius:999px;font-size:11px;font-weight:600;text-transform:uppercase}
.pill.ok{background:rgba(16,185,129,.15);color:var(--ok)}.pill.warn{background:rgba(245,158,11,.15);color:var(--warn)}.pill.critical{background:rgba(239,68,68,.15);color:var(--crit)}
footer{text-align:center;color:var(--muted);font-size:12px;margin-top:24px}
"#;

const JS: &str = r#"
(function(){
  document.querySelectorAll('.tab').forEach(function(btn){
    btn.addEventListener('click',function(){
      var id=btn.getAttribute('data-tab');
      document.querySelectorAll('.tab').forEach(function(b){b.classList.toggle('active',b===btn)});
      document.querySelectorAll('.panel').forEach(function(p){p.classList.toggle('active',p.id===id)});
    });
  });
  document.querySelectorAll('input.filter').forEach(function(inp){
    inp.addEventListener('input',function(){
      var q=inp.value.toLowerCase();
      var tbl=document.getElementById(inp.getAttribute('data-table'));
      if(!tbl)return;
      tbl.querySelectorAll('tbody tr').forEach(function(tr){
        tr.style.display=tr.textContent.toLowerCase().indexOf(q)>=0?'':'none';
      });
    });
  });
  document.querySelectorAll('table.sortable th').forEach(function(th){
    var colIdx=th.cellIndex;
    var asc=false;
    th.addEventListener('click',function(){
      var tbl=th.closest('table');
      var tbody=tbl.querySelector('tbody');
      var rows=Array.from(tbody.querySelectorAll('tr'));
      asc=!asc;
      rows.sort(function(a,b){
        var av=a.children[colIdx].getAttribute('data-sort')||a.children[colIdx].textContent.trim();
        var bv=b.children[colIdx].getAttribute('data-sort')||b.children[colIdx].textContent.trim();
        var an=parseFloat(av),bn=parseFloat(bv);
        var cmp=(!isNaN(an)&&!isNaN(bn))?(an-bn):av.localeCompare(bv);
        return asc?cmp:-cmp;
      });
      rows.forEach(function(r){tbody.appendChild(r)});
    });
  });
})();
"#;

fn tone_class(t: Tone) -> &'static str {
    match t {
        Tone::Ok => "ok",
        Tone::Warn => "warn",
        Tone::Critical => "critical",
        Tone::Neutral => "neutral",
    }
}

fn opt_fmt(v: Option<f64>, suffix: &str) -> String {
    v.map_or_else(|| "—".into(), |x| format!("{x:.2}{suffix}"))
}

/// Render a deterministic, zero-dependency, offline self-contained HTML dashboard.
pub fn render_dashboard_html(b: &DashboardBundle) -> Result<String> {
    let mut out = String::with_capacity(32 * 1024);
    let mut refresh = String::new();
    let mut badge = String::new();
    if let Some(secs) = b.refresh_secs {
        anyhow::ensure!(secs >= 5, "--refresh-secs must be at least 5");
        refresh = format!(r#"<meta http-equiv="refresh" content="{secs}">"#);
        badge = format!(r#"<span class="badge">AUTO-REFRESH: {secs}s</span> "#);
    }
    writeln!(
        out,
        "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">\
        <meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
        {refresh}<title>{}</title><style>{CSS}</style></head><body>\
        <header><h1>{}</h1><div>{badge}\
        <span class=\"badge\">MODE: {}</span> \
        <span class=\"badge ok\">READ-ONLY · ORDERS_SUBMITTED: FALSE</span>\
        </div></header><main>",
        escape_html(&b.title),
        escape_html(&b.title),
        escape_html(&b.mode.to_ascii_uppercase()),
    )?;

    // KPI Grid
    out.push_str("<section class=\"kpis\">");
    for k in &b.kpis {
        writeln!(
            out,
            "<div class=\"kpi {}\"><div class=\"lbl\">{}</div><div class=\"val\">{}</div><div class=\"sub\">{}</div></div>",
            tone_class(k.tone),
            escape_html(&k.label),
            escape_html(&k.value),
            escape_html(&k.subtitle),
        )?;
    }
    out.push_str("</section>");

    // Tabs
    out.push_str(
        "<nav class=\"tabs\">\
        <button class=\"tab active\" data-tab=\"tab-overview\">Overview &amp; Alerts</button>\
        <button class=\"tab\" data-tab=\"tab-portfolio\">Portfolio &amp; Margin</button>\
        <button class=\"tab\" data-tab=\"tab-oos\">Walk-Forward &amp; Correlation</button>\
        <button class=\"tab\" data-tab=\"tab-stress\">Stress &amp; L2 Capacity</button>\
        <button class=\"tab\" data-tab=\"tab-paper\">7×24 Paper Ledger</button>",
    );
    if !b.comparisons.is_empty() {
        out.push_str(r#"<button class="tab" data-tab="tab-comparison">Run Comparison</button>"#);
    }
    out.push_str("</nav>");

    // Tab 1: Overview & Alerts
    writeln!(
        out,
        "<section id=\"tab-overview\" class=\"panel active\">\
        <div class=\"card\"><h2>Equity &amp; Drawdown Curve</h2>{}</div>\
        <div class=\"card\"><h2>Institutional Desk Alerts ({})</h2>",
        equity_chart(&b.equity_curve, "overviewGrad"),
        b.alerts.len(),
    )?;
    if b.alerts.is_empty() {
        out.push_str("<div class=\"empty\">No alert rows recorded.</div>");
    } else {
        out.push_str(
            "<table class=\"sortable\"><thead><tr><th>Severity</th><th>Pillar</th><th>Code</th>\
            <th class=\"num\">Observed</th><th class=\"num\">Threshold</th><th>Message</th></tr></thead><tbody>",
        );
        for a in &b.alerts {
            let sev = escape_html(&a.severity);
            writeln!(
                out,
                "<tr><td><span class=\"pill {sev}\">{sev}</span></td><td>{}</td><td>{}</td>\
                <td class=\"num\" data-sort=\"{}\">{:.2}</td><td class=\"num\" data-sort=\"{}\">{:.2}</td><td>{}</td></tr>",
                escape_html(&a.pillar),
                escape_html(&a.code),
                a.observed,
                a.observed,
                a.threshold,
                a.threshold,
                escape_html(&a.message),
            )?;
        }
        out.push_str("</tbody></table>");
    }
    out.push_str("</div></section>");

    // Tab 2: Portfolio & Margin
    writeln!(
        out,
        "<section id=\"tab-portfolio\" class=\"panel\">\
        <div class=\"card\"><h2>Liquidation Distance Safety Gauges</h2>{}</div>\
        <div class=\"card\"><h2>Allocated Positions &amp; Asymmetric Margin</h2>\
        <div class=\"toolbar\"><input class=\"filter\" data-table=\"tbl-alloc\" placeholder=\"Filter asset or venue...\"></div>",
        svg_liq_gauges(&b.allocations),
    )?;
    if b.allocations.is_empty() {
        out.push_str("<div class=\"empty\">No allocated portfolio positions loaded.</div>");
    } else {
        out.push_str(
            "<table id=\"tbl-alloc\" class=\"sortable\"><thead><tr><th>Asset</th><th>Long</th><th>Short</th>\
            <th class=\"num\">Notional USD</th><th class=\"num\">Net APR %</th><th class=\"num\">Funding APR %</th>\
            <th class=\"num\">Max DD bps</th><th class=\"num\">Req Margin USD</th><th class=\"num\">Liq Dist %</th></tr></thead><tbody>",
        );
        for r in &b.allocations {
            writeln!(
                out,
                "<tr><td>{}</td><td>{}</td><td>{}</td>\
                <td class=\"num\" data-sort=\"{}\">{:.2}</td>\
                <td class=\"num\" data-sort=\"{}\">{}</td>\
                <td class=\"num\" data-sort=\"{}\">{}</td>\
                <td class=\"num\" data-sort=\"{}\">{}</td>\
                <td class=\"num\" data-sort=\"{}\">{}</td>\
                <td class=\"num\" data-sort=\"{}\">{}</td></tr>",
                escape_html(&r.canonical_asset),
                escape_html(&r.long_venue),
                escape_html(&r.short_venue),
                r.notional_usd,
                r.notional_usd,
                r.net_apr_pct.unwrap_or(-9999.),
                opt_fmt(r.net_apr_pct, "%"),
                r.funding_apr_pct.unwrap_or(-9999.),
                opt_fmt(r.funding_apr_pct, "%"),
                r.max_dd_bps.unwrap_or(0.),
                opt_fmt(r.max_dd_bps, ""),
                r.required_margin_usd.unwrap_or(0.),
                opt_fmt(r.required_margin_usd, ""),
                r.liq_distance_pct.unwrap_or(999.),
                r.liq_distance_pct
                    .map_or_else(|| "∞ Cash".into(), |v| format!("{v:.2}%")),
            )?;
        }
        out.push_str("</tbody></table>");
    }
    out.push_str("</div></section>");

    // Tab 3: Walk-Forward & Correlation
    let corr_svg = b.correlation.as_ref().map_or_else(
        || "<div class=\"empty\">No correlation matrix loaded.</div>".into(),
        svg_correlation_heatmap,
    );
    writeln!(
        out,
        "<section id=\"tab-oos\" class=\"panel\">\
        <div class=\"card\"><h2>Walk-Forward Out-of-Sample Folds</h2>{}</div>\
        <div class=\"card\"><h2>Synchronized Hourly MTM Correlation Heatmap</h2>{}</div>\
        </section>",
        svg_oos_folds(&b.oos_folds),
        corr_svg,
    )?;

    // Tab 4: Stress & Capacity
    writeln!(
        out,
        "<section id=\"tab-stress\" class=\"panel\">\
        <div class=\"card\"><h2>Scenario Stress &amp; Directional Rally Top-Up Shocks</h2>{}</div>\
        <div class=\"card\"><h2>Non-Linear L2 Capacity &amp; Impact Ladder</h2>",
        svg_stress_waterfall(&b.stress_shocks),
    )?;
    if b.friction_rows.is_empty() {
        out.push_str("<div class=\"empty\">Pass --friction-file &lt;global_friction.json&gt; to display L2 capacity ladders.</div>");
    } else {
        out.push_str(
            "<table class=\"sortable\"><thead><tr><th>Asset</th><th>Route</th><th class=\"num\">Live APR %</th>\
            <th class=\"num\">Impact @$25k</th><th class=\"num\">Impact @$100k</th>\
            <th class=\"num\">Max Cap ≤Limit</th><th class=\"num\">Max Profitable Cap</th></tr></thead><tbody>",
        );
        for f in &b.friction_rows {
            writeln!(
                out,
                "<tr><td>{}</td><td>{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td>\
                <td class=\"num\">{}</td><td class=\"num\">${:.0}</td><td class=\"num\">${:.0}</td></tr>",
                escape_html(&f.canonical_asset),
                escape_html(&f.route),
                opt_fmt(f.live_funding_apr_pct, "%"),
                opt_fmt(f.impact_25k_bps, " bps"),
                opt_fmt(f.impact_100k_bps, " bps"),
                f.max_capacity_within_impact_usd,
                f.max_profitable_capacity_usd,
            )?;
        }
        out.push_str("</tbody></table>");
    }
    out.push_str("</div></section>");

    // Tab 5: Paper Execution
    writeln!(
        out,
        r#"<section id="tab-paper" class="panel">
        <div class="card"><h2>Paper Equity &amp; Drawdown Curve</h2>{}</div>
        <div class="card"><h2>Per-Pair Net Realized PnL</h2>{}</div>
        <div class="card"><h2>7×24 Multi-Venue Paper Execution Attribution</h2>"#,
        svg_equity_drawdown(&b.paper_equity_curve),
        svg_paper_pair_pnl(&b.paper_pairs),
    )?;
    if b.paper_pairs.is_empty() {
        out.push_str("<div class=\"empty\">Pass --paper-dir &lt;RUN_DIR&gt; to display 7×24 paper trading attribution.</div>");
    } else {
        out.push_str(
            "<table class=\"sortable\"><thead><tr><th>Pair</th><th class=\"num\">Opens</th><th class=\"num\">Closes</th>\
            <th class=\"num\">Blocked</th><th class=\"num\">Spread USD</th><th class=\"num\">Funding USD</th>\
            <th class=\"num\">Fees USD</th><th class=\"num\">Net PnL USD</th><th class=\"num\">Open Notional</th></tr></thead><tbody>",
        );
        for p in &b.paper_pairs {
            writeln!(
                out,
                "<tr><td>{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td><td class=\"num\">{}</td>\
                <td class=\"num\">{:+.4}</td><td class=\"num\">{:+.4}</td><td class=\"num\">{:.4}</td>\
                <td class=\"num\">{:+.4}</td><td class=\"num\">{:.2}</td></tr>",
                escape_html(&p.pair),
                p.opens,
                p.closes,
                p.blocked,
                p.realized_spread_usd,
                p.funding_usd,
                p.fees_usd,
                p.net_realized_pnl_usd,
                p.ending_open_notional_usd,
            )?;
        }
        out.push_str("</tbody></table>");
    }
    out.push_str("</div></section>");

    if !b.comparisons.is_empty() {
        render_comparison(&mut out, &b.comparisons)?;
    }
    writeln!(
        out,
        "<footer>Meridian (meridian-arb) · Pure Rust Offline HTML Dashboard · Zero External Assets · Zero Order Submission</footer>\
        </main><script>{JS}</script></body></html>"
    )?;
    Ok(out)
}

fn render_comparison(out: &mut String, rows: &[ComparisonRow]) -> Result<()> {
    writeln!(
        out,
        r#"<section id="tab-comparison" class="panel">
        <div class="card"><h2>Run Comparison · Total Return</h2>
        <p>Paper runs show full-run return and drawdown. Cycles show out-of-sample return and worst fold drawdown.</p>{}</div>
        <div class="card"><table class="sortable"><thead><tr>
        <th>Run</th><th>Kind</th><th>Status</th><th class="num">Return</th><th class="num">Max DD</th>
        <th class="num">Equity / OOS net</th><th class="num">Polls / allocated</th></tr></thead><tbody>"#,
        svg_run_comparison(rows)
    )?;
    for row in rows {
        let tone = tone_class(row.status_tone);
        write!(
            out,
            r#"<tr><td>{}</td><td>{}</td><td><span class="pill {tone}">{tone}</span></td>"#,
            escape_html(&row.label),
            escape_html(&row.kind)
        )?;
        for value in [row.numeric_return_pct, row.max_dd_pct] {
            if let Some(v) = value {
                write!(out, r#"<td class="num" data-sort="{v}">{v:.3}%</td>"#)?;
            } else {
                out.push_str(r#"<td class="num">—</td>"#);
            }
        }
        writeln!(
            out,
            r#"<td class="num">{}</td><td class="num">{}</td></tr>"#,
            escape_html(&row.primary_metric),
            escape_html(&row.secondary_metric)
        )?;
    }
    out.push_str("</tbody></table></div></section>");
    Ok(())
}
