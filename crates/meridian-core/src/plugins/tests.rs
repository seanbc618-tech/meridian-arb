use super::*;

#[test]
fn spread_skips_invalid_plugin_prices() {
    for price in [f64::NAN, f64::INFINITY, 0.0, -1.0] {
        assert_eq!(mid_spread_bps(price, 100.0), None);
    }
    assert_eq!(mid_spread_bps(100.0, 100.0), Some(0.0));
}
