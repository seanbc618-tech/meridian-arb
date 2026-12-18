use super::{
    charts::escape_html,
    model::{
        AlertRow, AllocationRow, CorrMatrix, CurvePoint, DashboardBundle, FoldBar,
        FrictionCapacityRow, KpiCard, PaperPairRow, ShockBar, Tone,
    },
    render_dashboard_html, run_dashboard,
};
use std::path::Path;

fn sample_bundle() -> DashboardBundle {
    DashboardBundle {
        comparisons: vec![],
        refresh_secs: None,
        title: "Meridian <script>alert(1)</script> Desk".into(),
        mode: "combined".into(),
        orders_submitted: false,
        kpis: vec![KpiCard {
            label: "Desk Status".into(),
            value: "OK".into(),
            subtitle: "Tier-A 4".into(),
            tone: Tone::Ok,
        }],
        alerts: vec![AlertRow {
            code: "OOS_APR".into(),
            severity: "ok".into(),
            pillar: "walk_forward".into(),
            observed: 8.5,
            threshold: 0.,
            message: "Healthy <OOS> https://example.invalid".into(),
        }],
        equity_curve: vec![
            CurvePoint {
                label: "H0".into(),
                equity_usd: 100_000.,
                drawdown_pct: 0.,
            },
            CurvePoint {
                label: "H1".into(),
                equity_usd: 99_800.,
                drawdown_pct: 0.2,
            },
            CurvePoint {
                label: "H2".into(),
                equity_usd: 100_500.,
                drawdown_pct: 0.,
            },
        ],
        oos_folds: vec![
            FoldBar {
                fold_index: 1,
                oos_net_usd: 140.5,
                oos_net_apr_pct: 6.2,
                oos_max_dd_bps: 12.,
                selected_pairs: 4,
            },
            FoldBar {
                fold_index: 2,
                oos_net_usd: -25.0,
                oos_net_apr_pct: -1.1,
                oos_max_dd_bps: 18.,
                selected_pairs: 3,
            },
        ],
        allocations: vec![AllocationRow {
            canonical_asset: "BTC".into(),
            long_venue: "mexc_spot".into(),
            short_venue: "extended_perp".into(),
            notional_usd: 25_000.,
            net_apr_pct: Some(10.5),
            funding_apr_pct: Some(11.4),
            max_dd_bps: Some(15.),
            required_margin_usd: Some(33_333.33),
            liq_distance_pct: Some(32.67),
            long_is_spot: true,
        }],
        correlation: Some(CorrMatrix {
            labels: vec!["BTC mexc→ext".into(), "ETH mexc→ext".into()],
            matrix: vec![vec![1.0, 0.42], vec![0.42, 1.0]],
            effective_independent_bets: 1.72,
            redundancy_threshold: 0.75,
        }),
        stress_shocks: vec![ShockBar {
            id: "rally_up_35pct".into(),
            category: "margin_topup".into(),
            pnl_usd: -37_333.,
            within_limit: false,
        }],
        friction_rows: vec![FrictionCapacityRow {
            canonical_asset: "BTC".into(),
            route: "mexc_spot → extended_perp".into(),
            live_funding_apr_pct: Some(11.39),
            max_capacity_within_impact_usd: 250_000.,
            max_profitable_capacity_usd: 250_000.,
            impact_25k_bps: Some(0.28),
            impact_100k_bps: Some(0.52),
        }],
        paper_pairs: vec![PaperPairRow {
            pair: "BTC mexc_spot->extended_perp".into(),
            opens: 1,
            closes: 1,
            blocked: 0,
            realized_spread_usd: 1.25,
            funding_usd: 0.45,
            fees_usd: 0.30,
            net_realized_pnl_usd: 1.40,
            ending_open_notional_usd: 0.,
        }],
    }
}

#[test]
fn dashboard_html_is_offline_escaped_and_byte_identical() {
    let b = sample_bundle();
    let html1 = render_dashboard_html(&b).unwrap();
    let html2 = render_dashboard_html(&b).unwrap();
    assert_eq!(html1, html2, "dashboard HTML must be byte-identical");
    assert!(!html1.contains("http://") && !html1.contains("https://"));
    assert!(!html1.contains("<script>alert(1)</script>"));
    assert!(html1.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    assert!(html1.contains("aria-label=\"Equity and Drawdown\""));
    assert!(html1.contains("aria-label=\"Walk-Forward OOS Folds\""));
    assert!(html1.contains("aria-label=\"Correlation Matrix\""));
    assert!(html1.contains("aria-label=\"Stress and Margin Shocks\""));
    assert!(html1.contains("aria-label=\"Liquidation Distance Gauges\""));
    assert_eq!(escape_html("a&b<c>\"'"), "a&amp;b&lt;c&gt;&quot;&#39;");
}

#[test]
fn dashboard_refuses_empty_inputs_fail_closed() {
    let err = run_dashboard(Path::new("."), None, None, None, None).unwrap_err();
    assert!(err.to_string().contains("cycle-dir"));
}

#[test]
fn comparison_escapes_labels_and_refreshes_offline() -> anyhow::Result<()> {
    use super::{run_dashboard_with_options, DashboardOptions};
    use std::fs;
    let root = crate::download::report_directory(&std::env::temp_dir())?;
    let paper = root.join("run<&>");
    let cycle = root.join("cycle");
    fs::create_dir(&paper)?;
    fs::create_dir(&cycle)?;
    fs::write(
        paper.join("global_paper_report.json"),
        r#"{"return_pct":-0.2,"polls_completed":42,"stop":{"max_drawdown_pct":0.4,"hard_circuit":false,"final_equity_usd":998}}"#,
    )?;
    fs::write(
        cycle.join("global_cycle.json"),
        r#"{"alerts_status":"critical","oos_net_usd":10}"#,
    )?;
    fs::write(
        cycle.join("global_walk_forward.json"),
        r#"{"oos_total_return_pct":1.2,"worst_fold_oos_dd_bps":35}"#,
    )?;
    let mut options = DashboardOptions {
        compare_paper_dir: vec![paper],
        refresh_secs: Some(5),
        ..Default::default()
    };
    let run = |options: &DashboardOptions| {
        run_dashboard_with_options(Path::new("."), Some(&cycle), None, None, None, options)
    };
    let out = run(&options)?;
    let rows = &out.bundle.comparisons;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[1].status_tone, Tone::Warn);
    assert_eq!(rows[1].numeric_return_pct, Some(-0.2));
    assert_eq!(rows[0].status_tone, Tone::Critical);
    assert_eq!(rows[0].max_dd_pct, Some(0.35));
    assert_eq!(rows[0].numeric_return_pct, Some(1.2));
    let html = render_dashboard_html(&out.bundle)?;
    assert_eq!(html, render_dashboard_html(&run(&options)?.bundle)?);
    for expected in [
        r#"<meta http-equiv="refresh" content="5">"#,
        "AUTO-REFRESH: 5s",
        "run&lt;&amp;&gt;",
        r#"aria-label="Run Comparison""#,
        r#"data-sort="-0.2""#,
    ] {
        assert!(html.contains(expected), "{expected}");
    }
    for absent in ["http://", "https://", "run<&>"] {
        assert!(!html.contains(absent));
    }
    options.refresh_secs = Some(1);
    assert!(run(&options).is_err());
    fs::remove_dir_all(root)?;
    Ok(())
}
