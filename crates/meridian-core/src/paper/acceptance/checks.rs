use super::fixture;
use crate::{
    paper::{
        engine::{Engine, State},
        execution::execute,
    },
    Config,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};

pub fn check(cfg: &Config) -> Result<Value> {
    let mut cfg = cfg.clone();
    cfg.strategy = "hl_okx_basis".into();
    let start = 60_000;
    let mut engine = Engine::new(cfg.clone(), None, start)?;
    for n in 0..120 {
        let ts = start + n * 5000;
        engine.step(&fixture(ts, 100., 100.), ts)?;
    }
    ensure!(
        engine.state.portfolio.positions.is_empty(),
        "flat replay opened exposure"
    );
    let ts = start + 120 * 5000;
    let edge = fixture(ts, 99.5, 100.);
    let first = &edge.get("BTC").context("missing edge fixture")?.snap;
    ensure!(
        execute(first, true, 10., &cfg, 0, 0, false).hedged,
        "book fill failed"
    );
    for (send, fill, forced) in [
        (0, 0, true),
        (cfg.risk.second_leg_send_deadline_ms + 1, 0, false),
        (0, cfg.risk.second_leg_fill_deadline_ms + 1, false),
    ] {
        let outcome = execute(first, true, 10., &cfg, send, fill, forced);
        ensure!(
            !outcome.hedged
                && !outcome.residual
                && outcome.fills.len() == 2
                && outcome.fills[0].buy != outcome.fills[1].buy,
            "one-leg flatten failed"
        );
    }
    let mut thin = fixture(ts, 99.5, 100.);
    let snap = &mut thin.get_mut("BTC").context("missing BTC fixture")?.snap;
    snap.okx_book
        .asks
        .first_mut()
        .context("missing fixture ask")?
        .sz_base = 20.;
    snap.okx_book.bids.clear();
    let outcome = execute(snap, true, 10., &cfg, 0, 0, true);
    ensure!(
        !outcome.hedged && outcome.residual && outcome.fills.len() == 1,
        "simulator lost unresolved exposure"
    );
    engine.step(&edge, ts)?;
    ensure!(
        engine.state.portfolio.positions.is_empty(),
        "entered before confirmation"
    );
    let ts = ts + 5000;
    engine.step(&fixture(ts, 99.5, 100.), ts)?;
    ensure!(
        engine.state.portfolio.positions.contains_key("BTC"),
        "confirmed entry failed"
    );
    let mut concurrent = Engine::new(cfg.clone(), None, start)?;
    for at in [start, start + 10_000] {
        let mut markets = fixture(at, 99.5, 100.);
        let mut eth = fixture(at, 99.5, 100.)
            .remove("BTC")
            .context("missing BTC fixture")?;
        eth.snap.coin = "ETH".into();
        markets.insert("ETH".into(), eth);
        concurrent.step(&markets, at)?;
    }
    let wallet = &concurrent.state.portfolio;
    ensure!(
        !wallet.positions.is_empty(),
        "default cadence never entered"
    );
    let leverage_okx = wallet
        .positions
        .values()
        .map(|p| p.qty * p.okx_entry_px)
        .sum::<f64>()
        / wallet.okx_usdt;
    let leverage_hl = wallet
        .positions
        .values()
        .map(|p| p.qty * p.hl_entry_px)
        .sum::<f64>()
        / wallet.hl_usdc;
    ensure!(
        leverage_okx <= cfg.leverage && leverage_hl <= cfg.leverage,
        "same-cycle collateral reused"
    );
    let settlement = crate::timeutil::HOUR_MS;
    let mut settled = fixture(settlement, 99.5, 100.);
    let funding_market = settled.get_mut("BTC").context("missing BTC fixture")?;
    funding_market.previous_okx_time = Some(settlement);
    funding_market.settled_okx.insert(settlement, 0.0001);
    funding_market.settled_hl.insert(settlement, 0.0002);
    let snap = &mut funding_market.snap;
    snap.okx_funding_time_ms = Some(settlement + 8 * crate::timeutil::HOUR_MS);
    snap.okx_funding_rate = Some(0.009);
    snap.hl_funding_hourly = Some(0.009);
    let qty = engine
        .state
        .portfolio
        .positions
        .get("BTC")
        .context("missing confirmed BTC position")?
        .qty;
    let expected = qty * (100. * 0.0002 - 99.5 * 0.0001);
    engine.step(&settled, settlement)?;
    engine.step(&settled, settlement)?;
    ensure!(
        (engine.state.portfolio.funding - expected).abs() < 1e-10,
        "funding sign, unit or duplicate settlement"
    );
    let ts = settlement;
    let state: State = serde_json::from_value(serde_json::to_value(&engine.state)?)?;
    let mut engine = Engine::new(cfg, Some(state), ts)?;
    let ts = ts + 5000;
    engine.step(&fixture(ts, 97., 100.), ts)?;
    ensure!(
        engine.state.portfolio.positions.is_empty(),
        "single-trade stop failed"
    );
    ensure!(
        engine
            .events
            .iter()
            .any(|e| e["reason"] == "single_trade_loss"),
        "missing single-trade stop event"
    );
    let mut risk = crate::risk::RiskState::new(&engine.cfg);
    risk.roll_day("day-one", engine.cfg.capital_usd);
    risk.observe_equity(engine.cfg.capital_usd * 0.9);
    risk.roll_day("day-two", engine.cfg.capital_usd);
    ensure!(
        risk.hard_circuit && risk.soft_circuit && !risk.can_open().0,
        "circuit reset across day boundary"
    );
    let mut banned = fixture(ts, 99.5, 100.);
    let snap = &mut banned.get_mut("BTC").context("missing BTC fixture")?.snap;
    snap.coin = "SKHYNIX".into();
    ensure!(
        crate::universe::is_banned_from_cfg(&snap.coin, &engine.cfg)
            && crate::signals::evaluate_entry(snap, &engine.cfg, ts).action == "reject",
        "blacklist"
    );
    Ok(
        json!({"ok":true,"aggregate_entry_leverage":{"okx":leverage_okx,"hl":leverage_hl},"flat_heartbeats":120,"confirmation":true,"one_leg_send_fill_and_rejection":true,"unresolved_exposure_detected":true,"state_round_trip":true,"single_trade_stop":true,"funding_once":true,"sticky_circuit":true,"blacklist":true}),
    )
}
