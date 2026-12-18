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
        paper_summary: None,
        cycle_capital_usd: None,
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
        paper_equity_curve: vec![],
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
            unrealized_spread_usd: 0.,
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

#[test]
fn live_events_use_poll_closes_and_checkpoint_even_after_resume() -> anyhow::Result<()> {
    use std::fs;
    let dir = crate::download::report_directory(&std::env::temp_dir())?;
    fs::write(
        dir.join("state.json"),
        r#"{
        "initial_capital_usd":"1000.0","poll_count":3,"last_ts_ms":30,
        "equity_usd":"900.0","max_drawdown_pct":"25.0","hard_circuit":false,
        "positions":{"BTC":{"notional_usd":"150.0"}}
    }"#,
    )?;
    fs::write(
        dir.join("events.jsonl"),
        r#"{"ts_ms":10,"equity_usd":2000,"pair_key":"BTC","kind":"open","fee_usd":1}
{"ts_ms":10,"equity_usd":950,"pair_key":"BTC","kind":"blocked"}
{"ts_ms":20,"equity_usd":1200,"pair_key":"BTC","kind":"funding_accrual","pnl_usd":3}
{"ts_ms":30,"equity_usd":900,"pair_key":"BTC","kind":"reduce","pnl_usd":-5,"fee_usd":1}
{"ts_ms":40,"equity_usd":500,"pair_key":"BTC","kind":"close","fee_usd":3}
"#,
    )?;
    let run = || super::load_dashboard_bundle(None, Some(&dir), None);
    let b = run()?;
    let points = |curve: &[CurvePoint]| {
        curve
            .iter()
            .map(|p| (p.equity_usd, p.drawdown_pct))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        points(&b.paper_equity_curve),
        [(950., 5.), (1200., 0.), (900., 25.)]
    );
    assert_eq!(points(&b.equity_curve), points(&b.paper_equity_curve));
    assert_eq!(b.kpis[0].value, "$900.00");
    let mobile = super::loader::load_with_options(
        None,
        Some(&dir),
        None,
        &super::DashboardOptions {
            investor_cn: true,
            ..Default::default()
        },
    )?;
    assert_eq!(mobile.paper_equity_curve[0].label, "08:00");
    let card = super::render_investor_cn_html(&mobile)?;
    assert!(card.contains("运行中") && card.contains("仅已实现"));
    let pair = &b.paper_pairs[0];
    assert_eq!((pair.opens, pair.blocked, pair.closes), (1, 1, 0));
    assert_eq!(pair.net_realized_pnl_usd, -4.);
    assert_eq!(pair.ending_open_notional_usd, 150.);
    let html = render_dashboard_html(&b)?;
    assert_eq!(
        html.matches(r#"aria-label="Equity and Drawdown""#).count(),
        2
    );
    assert!(html.contains("Paper Equity &amp; Drawdown Curve"));
    assert!(html.contains("Per-Pair Net Realized PnL"));

    fs::write(
        dir.join("stop_summary.json"),
        r#"{"polls_completed":1,"final_equity_usd":950}"#,
    )?;
    assert_eq!(render_dashboard_html(&run()?)?, html);
    fs::write(
        dir.join("events.jsonl"),
        r#"{"ts_ms":10,"equity_usd":950}
{"ts_ms":20,"equity_usd":1200}
{"ts_ms":30,"equity_usd":900}
{"ts_ms":"#,
    )?;
    assert_eq!(
        points(&run()?.paper_equity_curve),
        points(&b.paper_equity_curve)
    );
    fs::write(dir.join("stop_summary.json"), r#"{"polls_completed":3}"#)?;
    assert!(
        run().is_err(),
        "a corrupt completed run must fail validation"
    );
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn paper_curve_samples_after_drawdown_and_csv_preserves_cycle_overview() -> anyhow::Result<()> {
    use std::fs;
    let dir = crate::download::report_directory(&std::env::temp_dir())?;
    fs::write(
        dir.join("global_paper_report.json"),
        r#"{"initial_equity_usd":100}"#,
    )?;
    let events: String = (1..=360)
        .map(|ts| {
            let eq = if ts == 2 { 200 } else { 100 };
            format!("{{\"ts_ms\":{ts},\"equity_usd\":{eq}}}\n")
        })
        .collect();
    fs::write(dir.join("events.jsonl"), events)?;
    let b = super::load_dashboard_bundle(None, Some(&dir), None)?;
    assert_eq!(b.paper_equity_curve.len(), 180);
    assert_eq!(b.paper_equity_curve[0].label, "P1");
    assert_eq!(b.paper_equity_curve[1].label, "P3");
    assert_eq!(b.paper_equity_curve[1].drawdown_pct, 50.);
    assert_eq!(b.paper_equity_curve[179].label, "P360");

    fs::write(
        dir.join("equity.csv"),
        "poll,ts_ms,equity_usd,drawdown_pct\n1,10,99,1\n",
    )?;
    fs::write(dir.join("global_cycle.json"), "{}")?;
    fs::write(
        dir.join("global_basis_portfolio.json"),
        r#"{"capital_usd":500,"hourly_curve":[{"cumulative_net_usd":3}]}"#,
    )?;
    let b = super::load_dashboard_bundle(Some(&dir), Some(&dir), None)?;
    assert_eq!(b.equity_curve[0].equity_usd, 503.);
    assert_eq!(b.paper_equity_curve.len(), 1);
    assert_eq!(b.paper_equity_curve[0].equity_usd, 99.);
    assert_eq!(b.paper_equity_curve[0].drawdown_pct, 1.);
    fs::remove_dir_all(dir)?;
    Ok(())
}

#[test]
fn paper_pair_pnl_is_diverging_escaped_offline_and_deterministic() {
    let mut pairs = sample_bundle().paper_pairs;
    pairs.push(PaperPairRow {
        pair: r#"<ETH>&"' http://a https://b"#.into(),
        net_realized_pnl_usd: -0.70,
        ..pairs[0].clone()
    });
    let svg = super::charts::svg_paper_pair_pnl(&pairs);
    assert_eq!(svg, super::charts::svg_paper_pair_pnl(&pairs));
    assert!(svg.starts_with("<svg"));
    assert!(svg.contains("&lt;ETH&gt;&amp;&quot;&#39;"));
    for absent in ["<ETH>", "http://", "https://"] {
        assert!(!svg.contains(absent));
    }
    for expected in [
        r#"x="530.00""#,
        r#"x="410.00""#,
        "#10b981",
        "#dc143c",
        "+1.4000 USD",
        "-0.7000 USD",
    ] {
        assert!(svg.contains(expected), "{expected}");
    }
}

#[test]
fn investor_cn_renders_chinese_mobile_card_deterministically_for_paper_and_cycle(
) -> anyhow::Result<()> {
    use super::{
        investor_cn::estimate_investor_cn_height, model::PaperSummary, render_investor_cn_html,
    };
    let mut b = sample_bundle();
    b.mode = "paper".into();
    b.paper_summary = Some(PaperSummary {
        initial_equity_usd: Some(100_000.),
        final_equity_usd: Some(100_500.),
        return_pct: Some(0.5),
        polls_completed: Some(20),
        poll_errors: Some(1),
        hard_circuit: Some(true),
        start_ts_ms: Some(0),
        end_ts_ms: Some(60_000),
        ..Default::default()
    });
    b.paper_pairs[0].pair = "<BTC>&".into();
    b.paper_pairs[0].unrealized_spread_usd = 5.;
    b.allocations[0].canonical_asset = "<BTC>&".into();
    let height = estimate_investor_cn_height(&b);
    assert!(!render_investor_cn_html(&b)?.contains("多轮运行对比"));
    b.comparisons.push(super::comparison::paper(
        Path::new("run<&>"),
        &serde_json::json!({"return_pct":0.3,"stop":{"hard_circuit":false}}),
    )?);
    assert_eq!(estimate_investor_cn_height(&b), height + 68 + 54);
    for (mode, title, routes) in [
        ("paper", "实盘模拟运行战报", "盈亏归因拆解"),
        ("combined", "综合实盘运行战报", "盈亏归因拆解"),
        ("cycle", "策略周期运行战报", "核心配置通道"),
    ] {
        b.mode = mode.into();
        if mode == "cycle" {
            b.paper_summary = None;
        }
        let html = render_investor_cn_html(&b)?;
        assert_eq!(html, render_investor_cn_html(&b)?);
        for text in [
            title,
            routes,
            "width: 480px",
            "<svg",
            "<polyline",
            "低点 $99,800.00",
            "多轮运行对比",
            "run best",
            "run&lt;&amp;&gt;",
            "&lt;BTC&gt;&amp;",
        ] {
            assert!(html.contains(text), "{text}");
        }
        for text in ["<script", "http://", "https://", "<BTC>"] {
            assert!(!html.contains(text));
        }
        if mode != "cycle" {
            for text in [
                "+$6.40",
                "触发风控熔断",
                "95.0%",
                "1970.01.01 08:00 — 01.01 08:01 (BJT)",
            ] {
                assert!(html.contains(text), "{text}");
            }
        }
    }
    Ok(())
}

#[test]
fn export_png_prevalidates_reports_dir_and_missing_chrome_cleanly() -> anyhow::Result<()> {
    use super::{run_dashboard_with_options, DashboardOptions};
    use std::{env, fs, process::Command};
    // Isolate the override from concurrently running tests.
    if env::var_os("MERIDIAN_TEST_MISSING_CHROME").is_none() {
        let status = Command::new(env::current_exe()?)
            .arg("export_png_prevalidates_reports_dir_and_missing_chrome_cleanly")
            .env("MERIDIAN_TEST_MISSING_CHROME", "1")
            .env("MERIDIAN_CHROME_BIN", "/nonexistent/chrome")
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    let root = crate::download::report_directory(&env::temp_dir())?;
    let options = DashboardOptions {
        export_png: true,
        ..Default::default()
    };
    let run = |dest: Option<&Path>| {
        run_dashboard_with_options(&root, Some(&root), None, None, dest, &options)
    };
    assert!(run(None).unwrap_err().to_string().contains("--reports-dir"));
    assert_eq!(fs::read_dir(&root)?.count(), 0);
    fs::write(root.join("global_cycle.json"), r#"{"alerts_status":"ok"}"#)?;
    let dest = root.join("reports");
    let err = run(Some(&dest)).unwrap_err().to_string();
    assert!(err.contains("MERIDIAN_CHROME_BIN") && err.contains("/nonexistent/chrome"));
    let dir = fs::read_dir(dest)?.next().unwrap()?.path();
    assert!(dir.join("global_dashboard.html").is_file());
    assert!(!dir.join("global_dashboard.png").exists());
    fs::remove_dir_all(root)?;
    Ok(())
}
