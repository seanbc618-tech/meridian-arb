use crate::{
    paper::market::{Market, Markets},
    signals::Snapshot,
    types::{Book, Level},
};
use serde_json::json;

pub(crate) fn fixture(ts: i64, okx: f64, hl: f64) -> Markets {
    let book = |mid: f64| Book {
        bids: vec![Level {
            px: mid * 0.99998,
            sz_base: 1000.,
        }],
        asks: vec![Level {
            px: mid * 1.00002,
            sz_base: 1000.,
        }],
        ts_ms: Some(ts),
        request_sent_ms: Some(ts),
    };
    let ob = book(okx);
    let hb = book(hl);
    [(
        "BTC".into(),
        Market {
            snap: Snapshot {
                coin: "BTC".into(),
                ts_ms: ts,
                okx_bid: okx * 0.99998,
                okx_ask: okx * 1.00002,
                okx_mid: okx,
                okx_index: Some(okx),
                okx_mark: Some(okx),
                hl_bid: hl * 0.99998,
                hl_ask: hl * 1.00002,
                hl_mid: hl,
                hl_oracle: Some(hl),
                hl_mark: Some(hl),
                okx_book: ob,
                hl_book: hb,
                okx_funding_rate: Some(0.0),
                okx_funding_time_ms: None,
                okx_interval_hours: Some(8.0),
                hl_funding_hourly: Some(0.0),
                usdc_usdt_mid: Some(1.),
            },
            settled_okx: Default::default(),
            settled_hl: Default::default(),
            previous_okx_time: None,
            okx_mark_ms: Some(ts),
            hl_oracle_ms: Some(ts),
            okx_tiers: vec![
                json!({"minSz":"0","maxSz":"1000000","mmr":"0.005","imr":"0.01","maxLever":"100"}),
            ],
            hl_tiers: vec![json!({"lowerBound":"0","maxLeverage":50})],
        },
    )]
    .into()
}
