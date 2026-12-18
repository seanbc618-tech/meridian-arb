use super::*;
use crate::config::load_config;
use serde_json::Map;

fn cfg() -> Config {
    load_config(None).unwrap()
}

fn book(venue: &str, coin: &str, quote: &str, bids: &[[f64; 2]], asks: &[[f64; 2]]) -> Value {
    json!({
        "venue": venue,
        "coin": coin,
        "symbol": format!("{coin}-{venue}"),
        "quote": quote,
        "bids": bids,
        "asks": asks,
        "exchange_ts_ms": 1_700_000_000_000i64,
        "size_known": true,
        "error": null,
    })
}

fn fx_ok() -> Value {
    json!({
        "USDT": {"bid": 0.9998, "ask": 0.9999, "bid_size_quote": 5_000_000.0, "ask_size_quote": 5_000_000.0},
        "USDC": {"bid": 0.9998, "ask": 0.9999, "bid_size_quote": 5_000_000.0, "ask_size_quote": 5_000_000.0}
    })
}

#[test]
fn kraken_far_bid_is_not_the_touch() {
    let (bids, asks) = sort_book(
        vec![
            Level {
                px: 0.01,
                sz_base: 20_000.0,
            },
            Level {
                px: 70.23,
                sz_base: 170.0,
            },
        ],
        vec![
            Level {
                px: 498.0,
                sz_base: 2.0,
            },
            Level {
                px: 70.25,
                sz_base: 33.0,
            },
        ],
    );
    assert!((bids[0].px - 70.23).abs() < 1e-9);
    assert!((asks[0].px - 70.25).abs() < 1e-9);
}

#[test]
fn okx_contract_multiplier_is_applied_before_notional() {
    let lv = level(Some(100.0), Some(10.0), 0.01).unwrap();
    assert!((lv.sz_base - 0.1).abs() < 1e-12);
    let vwap = walk_vwap(&[lv], 10.0, Some).unwrap();
    assert!((vwap - 100.0).abs() < 1e-9);
    assert!(walk_vwap(
        &[Level {
            px: 100.0,
            sz_base: 0.05
        }],
        10.0,
        Some
    )
    .is_none());
}

#[test]
fn thin_book_does_not_clear_and_missing_fx_skips() {
    let cfg = cfg();
    let now = 1_700_000_000_000i64;
    let mut books = Map::new();
    // 1 SOL at the touch cannot fill 10_000 USD.
    books.insert(
        "okx|SOL".into(),
        book("okx", "SOL", "USDT", &[[70.0, 1.0]], &[[70.01, 1.0]]),
    );
    books.insert(
        "bitget|SOL".into(),
        book("bitget", "SOL", "USDT", &[[80.0, 1.0]], &[[80.01, 1.0]]),
    );
    let scored = score_books(&cfg, &books, &fx_ok(), now, &["SOL".into()]).unwrap();
    let row = scored["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["pair"] == "okx/bitget" && r["coin"] == "SOL")
        .unwrap();
    assert_eq!(row["clears_shared_notional"], false);
    assert_eq!(row["status"], "scored");
    assert!(row["hurdle_bps"].as_f64().unwrap() > 27.0);
    assert!(row["top_of_book_edge_bps"].as_f64().unwrap() > row["hurdle_bps"].as_f64().unwrap());
    let mut no_fx = Map::new();
    no_fx.insert(
        "okx|SOL".into(),
        book(
            "okx",
            "SOL",
            "USDT",
            &[[70.0, 10_000.0]],
            &[[70.2, 10_000.0]],
        ),
    );
    no_fx.insert(
        "hl|SOL".into(),
        book(
            "hl",
            "SOL",
            "USDC",
            &[[71.0, 10_000.0]],
            &[[71.2, 10_000.0]],
        ),
    );
    let skipped = score_books(&cfg, &no_fx, &json!({}), now, &["SOL".into()]).unwrap();
    let locked = &skipped["locked_hl_okx_rows"].as_array().unwrap()[0];
    assert_eq!(locked["status"], "skipped");
    assert!(locked["skip_reason"].as_str().unwrap().contains("fx"));
    assert!(skipped["rows"]
        .as_array()
        .unwrap()
        .iter()
        .all(|r| r["pair"] != "hl/okx" || r["status"] == "skipped"));
}

#[test]
fn deep_same_quote_book_clears_only_at_its_own_hurdle() {
    let cfg = cfg();
    let now = 1_700_000_000_000i64;
    let mut books = Map::new();
    // Buy OKX at 100, sell Bitget at 101. Each local book is not crossed.
    books.insert(
        "okx|SOL".into(),
        book("okx", "SOL", "USDT", &[[99.9, 500.0]], &[[100.0, 500.0]]),
    );
    books.insert(
        "bitget|SOL".into(),
        book(
            "bitget",
            "SOL",
            "USDT",
            &[[101.0, 500.0]],
            &[[101.1, 500.0]],
        ),
    );
    let scored = score_books(&cfg, &books, &fx_ok(), now, &["SOL".into()]).unwrap();
    let row = scored["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["coin"] == "SOL" && r["pair"] == "okx/bitget")
        .unwrap();
    assert_eq!(row["clears_shared_notional"], true);
    assert!((row["hurdle_bps"].as_f64().unwrap() - 28.0).abs() < 1e-9);
    assert!(row["best_fillable_edge_bps"].as_f64().unwrap() > 28.0);
    // About 10 bps, deep enough, still under the 28 bp hurdle.
    let mut tight = Map::new();
    tight.insert(
        "okx|SOL".into(),
        book("okx", "SOL", "USDT", &[[99.95, 500.0]], &[[100.0, 500.0]]),
    );
    tight.insert(
        "bitget|SOL".into(),
        book(
            "bitget",
            "SOL",
            "USDT",
            &[[100.05, 500.0]],
            &[[100.10, 500.0]],
        ),
    );
    let tight_score = score_books(&cfg, &tight, &fx_ok(), now, &["SOL".into()]).unwrap();
    let tight_row = tight_score["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["coin"] == "SOL" && r["pair"] == "okx/bitget")
        .unwrap();
    assert_eq!(tight_row["clears_shared_notional"], false);
    assert!(tight_row["best_fillable_edge_bps"].as_f64().unwrap() < 28.0);
    books
        .get_mut("okx|SOL")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("quote_volume_24h".into(), json!(400.0));
    let thin_day = score_books(&cfg, &books, &fx_ok(), now, &["SOL".into()]).unwrap();
    let blocked = thin_day["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["coin"] == "SOL" && r["pair"] == "okx/bitget")
        .unwrap();
    assert_eq!(blocked["volume_supports_shared_notional"], false);
    assert_eq!(blocked["clears_shared_notional"], false);
    assert!(blocked["best_fillable_edge_bps"].as_f64().unwrap() > 28.0);
}

#[test]
fn banned_name_is_not_scored() {
    let cfg = cfg();
    let scored = score_books(&cfg, &Map::new(), &fx_ok(), 0, &["SKHYNIX".into()]).unwrap();
    assert_eq!(scored["rows"], json!([]));
    assert_eq!(scored["locked_hl_okx_rows"], json!([]));
}
