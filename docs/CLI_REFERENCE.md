# Meridian (`meridian-arb`) — Rust CLI Reference

The `meridian-cli` package in `crates/meridian-cli` builds the `meridian` binary using the library in `crates/meridian-core`. From the repository root, run `cargo run -p meridian-cli --locked -- <command>` or `./paper/run.sh <command>`. Examples starting with `meridian` assume the binary is on your `PATH`.

All commands support `-h, --help`. Use `./paper/run.sh help <command>` to display command help. The wrapper also supports `./paper/run.sh test` and forwards any remaining arguments to `cargo test --workspace --locked`. The full offline suite contains 383 tests.

Where supported, `--reports-dir <DIR>` specifies the parent for a fresh `run_*` output directory. Its default is `paper/reports/rust`. `doctor`, `snapshots-inspect`, `archive-inspect`, `stress-l2`, and `global-scan` write only to stdout by default. Switches default to off. A missing `--strategy <NAME>` uses the configured strategy (`hl_okx_basis` in the checked-in configuration). All examples that write files use an isolated temporary directory.

## Paper, replay and reports

| Command | Arguments |
|---|---|
| `list-strategies` | None. Lists registered plugins. |
| `doctor` | Optional `--reports-dir <DIR>`. Runs all five offline preflight checks and prints JSON. Exits nonzero if any check fails. The default paper lock is informational. With an output directory, writes `doctor.json` and `doctor.md` in a fresh `run_*` directory. |
| `config-check` | Optional `--config <PATH>` (repo `paper/config.yaml` by default). Prints the itemized validation report as JSON. Exits nonzero on failed checks or a load error. Read-only. |
| `stress-l2` | Optional `--reports-dir <DIR>`. Drives six deterministic offline scenarios through the paper engine. Prints JSON and exits nonzero if a scenario fails. |
| `accept` | None. Runs the deterministic paper acceptance scenario and prints JSON. |
| `paper` | `--duration-seconds <N>` (120), `--interval-seconds <N>` (10), `--strategy <NAME>`, `--run-dir <DIR>`, `--record-books`. By default logs go to `paper/logs` and state to `paper/state`. An explicit run directory holds both. |
| `snapshots-pack` | Required repeatable `--input <PATH>` in chronological order and `--output <PATH>` for a new JSONL file outside protected directories. Optional inclusive `--start-ms` and `--end-ms`, and `--coins <CSV>`. Validates all frames before publishing. The output is one session. Original empty frames are preserved, and frames emptied by coin filtering are dropped. |
| `snapshots-inspect` | Required repeatable `--input <PATH>`, one session per file. Validates JSONL and reports gaps, FX, spread, top-of-book depth, exchange book age and mark divergence. The cross-session summary and transition table show gaps, touching boundaries, and overlaps in input order. Optional `--reports-dir <DIR>` saves JSON and Markdown. With `--strict`, any invalid session exits nonzero before writing reports. |
| `replay-l2` | Repeatable required `--input <PATH>`. Optional inclusive `--start-ms <i64>` and `--end-ms <i64>` (Unix milliseconds). Optional `--strategy <NAME>`, `--compare-strategies`, `--entry-bps-grid <CSV>`, `--export-csv`, `--reports-dir <DIR>`. CSV export adds frame equity and simulated trade/funding ledgers, with separate files for each batch outcome. Funding amounts use native settlement currency. Compare conflicts with an explicit strategy and runs `hl_okx_basis`, `funding_carry`, and `patient_funding_carry`. Grid values must be finite and can only tighten the active floors. |
| `paper-report` | Required `--run-dir <DIR>`. Repeatable `--compare-dir <DIR>` enables multi-run comparison. Optional `--reports-dir <DIR>`. The single-run report includes the stop reason when the event records one. The JSON `anomalies` block and Markdown `## Anomalies` section highlight slow polls, the longest gap, the deepest drawdown episode, and error-heavy hours. |
| `scan` | `--watch`, `--duration-seconds <N>` (300), `--interval-seconds <N>` (15), `--reports-dir <DIR>`. Duration and interval apply to watch mode. Without watch it takes a single public scan. |
| `global-scan` | Repeat `--venue <NAME>` or omit it to scan `ondo_perp`, `ondo_spot`, `hl_hip3`, `lighter`, `paradex`, `aster`, `ostium`, `hl_perp`, `okx_perp`, `bybit_perp`, `bitget_perp`, `gate_perp`, `dydx_perp`, `backpack_perp`, `kraken_perp`, `deribit_perp`, `binance_perp`, `kucoin_perp`, `mexc_perp`, `bingx_perp`, `extended_perp`, `bitfinex_perp`, `whitebit_perp`, `weex_perp`, `binance_spot`, `okx_spot`, `bybit_spot`, `gate_spot`, `bitget_spot`, `kucoin_spot`, `coinbase_spot`, `kraken_spot`, `mexc_spot`, `bitfinex_spot`, `htx_spot`, `htx_perp`, `cryptocom_spot`, `cryptocom_perp`, `bingx_spot`, `woo_perp`, `poloniex_spot`, and `xt_spot` (42 venues). Repeat `--hip3-dex <DEX>` to scan multiple builders (default `xyz`, duplicate names are rejected). Use repeatable `--asset-class <CLASS>` (crypto, equity, pre_ipo, etf, commodity, fx) or `--asset <SYMBOL>`, `--notional-usd <USD>` (1000), and `--verify-top <N>` (10, set 0 for indicative rankings only). `--max-index-diverge-bps <BPS>` (50) sets the index or fallback reference divergence threshold. `--clean-only` excludes missing or divergent references, other comparability hazards, and RWA market-hours warnings. Optional `--reports-dir <DIR>` saves JSON and Markdown. |
| `global-watch` | Uses the same filters (including repeatable `--hip3-dex`, `--clean-only`, and `--max-index-diverge-bps`), USD notional, and verification limit as `global-scan`. Adds `--duration-seconds` (300) and `--interval-seconds` (15). Writes sample JSONL and persistence reports to a fresh run directory under optional `--reports-dir <DIR>`. |
| `global-watch-report` | Repeat required `--input <PATH>` for separate global watch JSONL sessions. Optional `--reports-dir <DIR>`. Writes offline persistence, per-session, and hourly summaries. |
| `watch-report` | Required repeatable `--input <PATH>`. Optional `--reports-dir <DIR>`. Each file is a separate session. The report shows each session’s Beijing-time window, sample health, longest gap, clearing observations, and best pair. |
| `archive-inspect` | Required `--path <PATH>` for one JSON archive or a directory. Optional `--strict` exits nonzero on an incomplete audit. Optional `--reports-dir <DIR>` enables JSON and Markdown artifacts on successful inspection. |

```sh
demo="$(mktemp -d /tmp/meridian-cli.XXXXXX)"
./paper/run.sh list-strategies
./paper/run.sh accept
./paper/run.sh stress-l2 --reports-dir "$demo/reports"
./paper/run.sh doctor
./paper/run.sh doctor --reports-dir "$demo/reports"
./paper/run.sh config-check
cp paper/config.yaml "$demo/config.yaml"
./paper/run.sh config-check --config "$demo/config.yaml"
./paper/run.sh paper --duration-seconds 25 --interval-seconds 10 --record-books --run-dir "$demo/paper"
./paper/run.sh snapshots-inspect --input "$demo/paper/snapshots.jsonl" --strict
./paper/run.sh replay-l2 --input "$demo/paper/snapshots.jsonl" --compare-strategies --entry-bps-grid 32,36,40 --reports-dir "$demo/reports"
./paper/run.sh replay-l2 --input /tmp/session-a/snapshots.jsonl --input /tmp/session-b/snapshots.jsonl --start-ms 1796083200000 --end-ms 1796086800000 --reports-dir "$demo/reports"
./paper/run.sh paper-report --run-dir "$demo/paper" --reports-dir "$demo/reports"
./paper/run.sh scan --watch --duration-seconds 25 --interval-seconds 10 --reports-dir "$demo/watch"
./paper/run.sh watch-report --input "$demo"/watch/run_*/scan_watch_samples.jsonl --reports-dir "$demo/reports"
./paper/run.sh archive-inspect --path backtest/data/btc_30d.json --strict
```

## Archive downloads and historical simulation

| Command | Arguments |
|---|---|
| `download` | Required `--output-dir <DIR>`. Optional `--coin <COIN>` (BTC), `--days <N>` (30). Downloads public HL/OKX hourly history. |
| `download-venue` | Required `--venue <VENUE>`, `--coin <COIN>`, `--start-ms <MS>`, `--end-ms <MS>`, `--output-dir <DIR>`. Venue adapters include `okx`, `hl`, `bitget`, `gate`, `kraken`, and `dydx`. |
| `download-fx` | Required `--start-ms <MS>`, `--end-ms <MS>`, `--output-dir <DIR>`. Archives public Kraken USDC/USD and USDT/USD hourly closes. |
| `backtest` | `--strategy <NAME>`, `--days <N>` (30), `--coin <COIN>` (BTC), `--archive <PATH>`, `--venue-archive-dir <DIR>`, `--left <VENUE>`, `--right <VENUE>`, `--reports-dir <DIR>`. The two archive source options are mutually exclusive. The venue archive option requires a cross-venue strategy. When omitted, the left/right venues come from strategy configuration (`okx` / `bitget`). `--refresh` is refused. Linear strategies accept `--export-csv` for hourly equity and closed trades. |
| `backtest-compare` | Supply repeatable `--archive <PATH>` or one `--venue-archive-dir <DIR>`. Linear mode defaults to the three neutral strategies and accepts `--days <N>` matching every archive. Venue mode defaults to `cross_venue_basis`, also supports `cross_venue_funding`, and accepts repeatable `--coin <COIN>` and `--pair <LEFT:RIGHT>` (or `LEFT/RIGHT`). Omit the filters to discover all available non-locked combinations. Repeat `--strategy <NAME>` to select strategies. Optional `--reports-dir <DIR>`. Linear mode accepts `--export-csv` and writes a distinct equity and closed-trade CSV for each run. Venue mode writes `backtest_compare_venues.json` and `backtest_compare_venues.md` after all runs finish. |
| `backtest-btc` | `--days <N>` (30), `--strategy <NAME>`, `--reports-dir <DIR>`. Runs against the frozen BTC cache. |
| `backtest-universe` | `--days <N>` (30), `--reports-dir <DIR>`. Runs across cached linear pairs. |
| `backtest-venues` | `--reports-dir <DIR>`. Runs the frozen cross-venue shortlist. |

```sh
end=$(( $(date -u +%s) / 3600 * 3600000 ))
start=$(( end - 7 * 86400000 ))
./paper/run.sh download --coin BTC --days 10 --output-dir "$demo/linear"
./paper/run.sh download-venue --venue okx --coin BTC --start-ms "$start" --end-ms "$end" --output-dir "$demo/venues"
./paper/run.sh download-fx --start-ms "$start" --end-ms "$end" --output-dir "$demo/venues"
./paper/run.sh backtest --coin BTC --days 30 --reports-dir "$demo/reports"
./paper/run.sh backtest-compare --archive backtest/data/btc_30d.json --reports-dir "$demo/reports"
./paper/run.sh backtest-compare --venue-archive-dir /tmp/meridian-venue-archives --coin BTC --pair okx:bitget --reports-dir "$demo/reports"
./paper/run.sh backtest-btc --reports-dir "$demo/reports"
./paper/run.sh backtest-universe --reports-dir "$demo/reports"
./paper/run.sh backtest-venues --reports-dir "$demo/reports"
```

Use a directory populated by `download-venue` and, for cross-quote pairs, `download-fx`. The archive simulator requires coverage metadata, which some older cached files lack. Declared data gaps appear as `INVALID_DECLARED_GAP` rows with unavailable metrics shown as null in JSON.


## Research and diagnostics

| Command | Arguments |
|---|---|
| `research-snapshot` | `--reports-dir <DIR>`, `--detailed` for contract overlap, raw per-coin books and seven-day funding. |
| `edge-search` | `--reports-dir <DIR>`. Combines an hourly-close shortlist and a public book snapshot. |
| `stress-alt-basis` | `--reports-dir <DIR>`. Runs alt close-fill stress. |
| `stress-alt-intrabar` | `--reports-dir <DIR>`, `--fetch` to archive a fresh public snapshot. Defaults to frozen data. |
| `rtt` | `--reports-dir <DIR>`. Measures five samples per public endpoint. |
| `help` | Optional command name. Prints root or command help. |

```sh
./paper/run.sh research-snapshot --reports-dir "$demo/reports"
./paper/run.sh edge-search --reports-dir "$demo/reports"
./paper/run.sh stress-alt-basis --reports-dir "$demo/reports"
./paper/run.sh stress-alt-intrabar --reports-dir "$demo/reports"
./paper/run.sh rtt --reports-dir "$demo/reports"
./paper/run.sh help backtest
```

Pass replay sessions in chronological order without overlap. Every frame is validated, including frames outside the inclusive window. Each session starts with a fresh entry confirmation while portfolio and risk state carry over. The same input and window options apply to comparison and grid runs.


```bash
./paper/run.sh global-scan --asset NVDA --asset BTC --notional-usd 1000 --verify-top 5
```

## Global reference prices

For global scans and watches, `--clean-only` excludes pairs without comparable
reference prices and pairs above the divergence threshold. Reference selection
prefers an index, then a mark, then the bid/ask midpoint for spot legs.
`index_divergence_bps` still requires two indexes. The reference source and
fallback divergence are available as `reference_price_source` and
`reference_divergence_bps`.

## `global-carry`

Evaluate settled historical funding on constant USD notional. Live mode supports
`ondo_spot`, `binance_spot`, `okx_spot`, `bybit_spot`, `gate_spot`, `bitget_spot`, `kucoin_spot`, `coinbase_spot`, `kraken_spot`, `mexc_spot`, and `bitfinex_spot` (long only), plus `ondo_perp`, `hl_hip3`, `hl_perp`, `aster`,
`bitget_perp`, `gate_perp`, `lighter`, `bybit_perp`, `okx_perp`,
`deribit_perp`, `binance_perp`, `kucoin_perp`, `mexc_perp`, `bingx_perp`, `extended_perp`, `kraken_perp`, `dydx_perp`, and `backpack_perp`. The window is 1–90 days (default 14).
Use `--hip3-dex` (default `xyz`) or `--long-symbol` and `--short-symbol`
to select non-default exchange tickers.

```sh
./paper/run.sh global-carry --asset NVDA --long-venue ondo_spot --short-venue aster --days 14 --reports-dir /tmp/carry --save-archive
./paper/run.sh global-carry --archive /tmp/carry/run_EXAMPLE/global_carry_archive.json --notional-usd 10000 --extra-slip-bps 0
```

The default notional is $10,000. Extra slippage is a round-trip cost in bps
(default 0). With `--reports-dir`, each run writes `global_carry.json`,
`global_carry.md`, and `global_carry_archive.json` in a new run directory.
`--save-archive` requires `--reports-dir`. With no report directory, the
command prints JSON to stdout and writes no files. Archive replay is offline.
Returns include settled funding, round-trip taker fees, and specified slippage.
APR is simple annualization of carry and excludes price-basis mark-to-market.

## `global-carry-matrix`

Repeat `--asset`, `--long-venue` and `--short-venue` to evaluate all
distinct-venue combinations with the historical carry venues. Ondo Spot is
long-only. Defaults are 30 days, $10,000 notional, 0 bps extra round-trip
slippage and HIP-3 builder `xyz`.

```sh
./paper/run.sh global-carry-matrix --asset NVDA --asset BTC --long-venue ondo_spot --long-venue hl_perp --short-venue aster --short-venue bitget_perp --reports-dir /tmp/carry-matrix --export-csv
./paper/run.sh global-carry-matrix --archive-file /tmp/carry-matrix/run_EXAMPLE/global_carry_matrix_archives.json
```

With `--reports-dir`, the command saves JSON, Markdown and a replayable
archive bundle. Add `--export-csv` to save the ranked rows as CSV. Offline
replay preserves fetch-time skips and can use different cost and notional inputs.

## `global-portfolio`

Allocate capital offline from a matrix archive. All candidate archives must
share the same UTC start and end timestamps. Each dollar of pair notional
consumes one dollar of capital, one dollar of asset budget, and one dollar on
each venue's budget, tracked by venue name across long and short legs.

```sh
./paper/run.sh global-portfolio --archive-file /tmp/matrix/global_carry_matrix_archives.json --reports-dir /tmp/portfolio --export-csv
```

Defaults are `--capital-usd 100000`, `--extra-slip-bps 4`,
`--max-per-asset-pct 25`, `--max-per-venue-pct 40`, `--max-pairs 8`,
`--min-net-apr-pct 3` and `--max-carry-dd-bps 25`. Without
`--reports-dir` the command prints JSON. With it, the command also saves
JSON and Markdown, and `--export-csv` adds the daily curve CSV.
The carry-only consistency ratio uses daily gross returns and sample standard
deviation. Annualized carry and the ratio exclude price mark-to-market.

Set optional `--max-long-venue-pct` or `--max-short-venue-pct` (each greater
than 0 and at most 100) to apply independent limits by side. The unspecified
side uses `--max-per-venue-pct`. With neither flag, that limit applies to the
sum of both sides at each venue. In split mode, combined exposure is reported
for visibility. Exclusions use `long_venue_cap_reached` and
`short_venue_cap_reached` in split mode, or `venue_cap_reached` in combined mode.

## `global-basis-carry`

Combine hourly close-to-close price basis and settled funding for equal base
units. Live public hourly candles were verified for `hl_hip3`, `hl_perp`,
`aster`, `bitget_perp`, `bybit_perp`, `okx_perp`, `gate_perp`,
`lighter`, `deribit_perp`, `binance_perp`, `kucoin_perp`, `mexc_perp`, `bingx_perp`, `extended_perp`, `kraken_perp`, `dydx_perp`, `backpack_perp`, `binance_spot`, `okx_spot`, `bybit_spot`, `gate_spot`, `bitget_spot`, `kucoin_spot`, `coinbase_spot`, `mexc_spot`, and `bitfinex_spot`. Ondo Spot and Perps candle routes returned
HTTP 401 and are unsupported in live mode. Offline archives can supply observed
Ondo closes. Prices must be expressed in comparable USD or USD-stablecoin quote
units. The calculation applies no historical FX conversion.

Optional `--min-entry-basis-bps <BPS>` waits for the first completed aligned
close where the short price premium meets the threshold. A final close cannot
open a position. Funding accrues strictly after entry through the exit close.
Pre-entry marks stay flat, and an untriggered pair incurs zero PnL and fees.
The report includes entry status, entry timestamp and wait in hours. For an
untriggered pair, the wait field reports the number of observed aligned bars.

```sh
./paper/run.sh global-basis-carry --asset BTC --long-venue hl_perp --short-venue aster --days 30 --reports-dir /tmp/basis --export-csv
./paper/run.sh global-basis-carry --archive-file /tmp/basis/run_EXAMPLE/global_basis_carry_archive.json
```

Defaults are 30 days, $10,000 notional, 4 bps extra slippage and HIP-3 builder
`xyz`. The holdings start and end at the first and last shared closes, with
funding included at both boundary times. Drawdown marks the combined curve
at hourly closes. Missing closes are never interpolated. Gap coverage is
reported so a sparse curve can be identified before interpreting drawdown.
Reports include JSON, Markdown, the replayable archive, and optional hourly CSV.

## `global-venues`

List the registered venue capabilities offline. Repeat `--venue` to select
venues or omit it to list all 20. Repeat `--hip3-dex` to show separate HIP-3
builders (default `xyz`). Baseline taker fees can differ from live
instrument-specific quotes.

```sh
./paper/run.sh global-venues
./paper/run.sh global-venues --venue lighter --venue okx_perp --probe-rtt --samples 3 --reports-dir /tmp/global-venues
```

`--probe-rtt` measures concurrent public snapshot discovery, including the
adapter's HTTP work and parsing. `--samples` accepts 1–10 (default 3).
Percentiles use nearest rank over successful samples. With `--reports-dir`,
the command saves `global_venues.json` and `global_venues.md`.

## `global-shadow`

Replay one or more recorded global-watch sessions offline via repeatable
`--input`. Accepts JSONL files or directories containing
`global_watch_samples.jsonl` (the watcher output) or `global_watch_events.jsonl`.

```sh
./paper/run.sh global-shadow --input /tmp/watch/run_EXAMPLE --max-long-venue-pct 100 --max-short-venue-pct 35 --reports-dir /tmp/shadow --export-csv
```

Defaults are $100,000 capital, 4 bps extra round-trip slippage, 25% per asset,
40% combined per venue and eight positions. Setting either side cap applies
independent caps, with the unspecified side using the combined cap value.
Entry requires verified depth, at least 5% indicative APR and at most 168
hours to fee breakeven. The default exit APR is 0% and the sticky drawdown
threshold is 2%. `--allow-market-hours-warning` permits the separate
market-hours flag, while hard comparability tags still block entry and trigger exits.
`quote_currency_mismatch` is informational in both clean-only scans and shadow replay. Funding is indicative and gaps over one hour are skipped.
Reports include JSON, Markdown, events JSONL and optional equity CSV.

## `global-basis-matrix`

Compare multiple assets and venue pairs over one requested window. Repeat
`--asset`, `--long-venue` and `--short-venue`. Defaults are 30 days, $10,000
notional, 4 bps extra slippage and HIP-3 builder `xyz`. The matrix fetches
each venue symbol once and reports unavailable pairs as skips. Rows rank by
combined net APR, then lower drawdown and pair identity. Calmar uses the
combined hourly close drawdown. The verified Binance history endpoints
and subsequent venue additions bring support to 29 carry venues and 26 basis venues. Bitfinex status snapshots and Paradex continuous funding index updates are excluded from historical carry.

```sh
./paper/run.sh global-basis-matrix --asset BTC --asset ETH --long-venue binance_perp --short-venue hl_perp --reports-dir /tmp/basis-matrix --export-csv
./paper/run.sh global-basis-matrix --archive-file /tmp/basis-matrix/run_EXAMPLE/global_basis_matrix_archives.json
```

Report directories receive a replayable archive, JSON and Markdown.
`--export-csv` adds a CSV and requires `--reports-dir`.

## `global-basis-portfolio`

Allocate a combined price-basis and settled funding portfolio offline. Repeat
`--archive-file` to combine matrix bundles. Candidates must share at least
two actual UTC hourly closes. Requested window boundaries may differ.
The portfolio uses the union of selected closes and carries forward the last
known pair mark. It charges round-trip costs upfront.

```sh
./paper/run.sh global-basis-portfolio --archive-file /tmp/crypto/global_basis_matrix_archives.json --archive-file /tmp/rwa/global_basis_matrix_archives.json --rank-by calmar --reports-dir /tmp/basis-portfolio --export-csv
```

Defaults are $100,000 capital, 4 bps extra slippage, eight pairs, 25% per
asset, 40% combined per venue, 2% minimum combined APR and 100 bps maximum
pair drawdown. Optional long and short caps work as in `global-portfolio`.
`--rank-by` accepts `apr` (default), `calmar`, or `funding-apr`. Reports include JSON and
Markdown with optional daily CSV. Daily MTM returns include the initial cost
in the first UTC day and use sample standard deviation for annualized Sharpe.
Portfolio APR and drawdown use full capital.

## `global-walk-forward`

Replay overlapping basis-matrix archives offline with repeatable
`--archive-file`. The `--train-days`, `--test-days` and `--step-days` flags
default to seven each. The portfolio caps, selection gates and `--rank-by`
match `global-basis-portfolio`. Training and test windows are half-open.
Only training observations determine pairs and sizes. Every test fold
starts a fresh position and charges full round-trip costs by default.

Optional `--min-entry-basis-bps <BPS>` applies only to OOS entries. With
`--carry-over`, the retained size stays open and only additions wait for a
qualifying close. Untriggered additions stay flat and consume zero turnover.
The gated report counts skipped pair-fold additions and reports each pair’s
executed notional and any new entry timestamp. Fold OOS APR uses the scheduled
test duration, and reported utilization uses executed size.

```sh
./paper/run.sh global-walk-forward --archive-file /tmp/matrix/global_basis_matrix_archives.json --rank-by calmar --reports-dir /tmp/walk-forward --export-csv
```

JSON and Markdown reports are saved when requested. CSV export adds the
fold table. The summary uses additive fixed-capital OOS return and annualizes
by the sum of scheduled test-fold days. Overlapping folds are independent
trials and their calendar overlap is counted in each trial. APR decay is
mean training APR minus mean fold OOS APR in percentage points.

`--rank-by funding-apr` orders training candidates by realized funding-only
net APR. The combined APR and drawdown filters continue to apply.
`--carry-over` requires `--step-days` equal to `--test-days`. It charges
half the round-trip rate on each notional increase or decrease, including the
initial entry and final liquidation. Turnover sums one-way changes in pair
notional. Basis marks and funding attribution still use each fold's own
hourly slice. This option changes costs and does not stitch a continuous
position price series across fold boundaries.

## `global-rotate`

Compare rotation schedules offline on one or more `--archive-file <PATH>`
inputs. Supply a saved `global_basis_matrix_archives.json` bundle or a single
basis-carry archive per flag. Cached inputs can cover all 42 registered venues,
including crypto spot and perpetuals, equities, commodities and FX.

```sh
meridian global-rotate --archive-file /tmp/matrix/run_EXAMPLE/global_basis_matrix_archives.json \
  --cadence-days 3,7,14 --train-days 7,14 --regime-grid all,spiky,mean-reverting,persistent \
  --objective rorm-calmar --json --reports-dir /tmp/rotation --export-csv
```

The example uses the default 24 schedules. Day lists must contain positive
integers and are sorted and deduplicated. Each cadence sets both the test
window and step. `all` disables the minimum regime filter. The other entries
set training-only minimums, with `structural` also available. Carry-over is
always on. `--min-entry-basis-bps` delays only new size until a qualifying close.

The portfolio flags match `global-basis-portfolio` for capital, slippage,
pair count, allocation caps, quality filters, correlation, quote mismatch and
weighting. Use `--regime-grid` in place of `--min-regime`. Training pairs
default to `--rank-by funding-apr`. Schedule ranking uses `--objective` with
`rorm-calmar` (default), `rorm-apr`, `net-apr` or `calmar`.

- `--opportunity-apr-pct` defaults to 6 and must be finite and nonnegative.
  Each changed pair costs absolute notional change × transfer hours / 8760 ×
  opportunity APR / 100, including initial entries and subsequent exits.
- `--perp-leverage` defaults to 3 and accepts values in (1, 20].
  `--min-liq-distance-pct` defaults to 25 and accepts values in (0, 100).
  The buffer flag reports breaches without excluding schedules.
- Net APR uses full capital. RoRM APR uses mean required margin across all
  folds. Both annualize after transfer costs over scheduled OOS days.
  Calmar divides the respective APR by the worst fold drawdown in percent.
  Undefined ratios sort last. Ties favor higher net dollars, then shorter
  cadence, shorter training and ascending regime order.

Markdown goes to stdout by default. `--json` prints the report including
`best_schedule`, ranked `schedules` and `skipped_schedules`. Only insufficient
common history skips a schedule. If none fit, the command fails before writing.
`--reports-dir` creates a fresh `run_*` containing `global_rotate.json` and
`global_rotate.md`. `--export-csv` requires that directory flag and adds
`global_rotate.csv` with one row per ranked schedule. No orders are submitted.

### `global-scorecard`

Replay one or more basis matrix bundles with repeatable `--archive-file <PATH>`.
Adjust funding persistence with `--window-days` (7), round-trip slippage with
`--extra-slip-bps` (4), and Tier A gates with `--min-apr-pct` (2),
`--max-dd-bps` (50), and `--min-persistence-pct` (60). Persistence counts complete
non-overlapping windows, using the full held interval when it is shorter than one window.
The four pillar scores and failed Tier A gates are included in the JSON.
Optional `--reports-dir` saves JSON and Markdown. Add `--export-csv` to also save CSV.

### `global-rebalance`

Use `--target-file` with a position array or portfolio report containing
`allocations`. Optional `--current-file` defaults to a flat start.
`--scan-file` reads saved comparability and L2 checks for opening or increasing
positions. `--no-require-live-l2` relaxes L2 checks, and
`--allow-market-hours-warning` allows the market-hours warning independently.

Reductions consume the optional `--max-turnover-usd` budget first.
`--min-trade-usd` defaults to $500, with full closes exempt from the deadband.
Cost estimates use both venue taker fees and half the round-trip
`--extra-slip-bps` (default 4). Use `--reports-dir` for JSON and Markdown and
`--export-csv` for CSV. The command plans offline and submits zero orders.

Optional gates `--min-live-apr-pct`, `--max-live-breakeven-hours`, and
`--min-live-exec-spread-bps <BPS>` apply to opens and increases. Missing
or below-threshold L2 execution spread blocks the action with
`live_exec_spread_below_min`. Closes and reductions can still proceed.
All three gates default to off.

### `global-preflight`

Use `--target-file` with a portfolio report or position array. Preflight
fetches public quotes and L2 books for the target legs at each target notional.
Use `--notional-override-usd` to override all sizes. A zero target defaults to
$1,000. Repeat `--hip3-dex` to configure builder names; generic `hl_hip3`
uses the first builder (default `xyz`), and explicitly named builders use their
own public markets. Set the reference divergence limit with
`--max-index-diverge-bps`. With `--reports-dir`, pass the resulting
`global_preflight.json` to `global-rebalance --scan-file`.

`global-preflight` also attempts public, instrument-specific live funding
enrichment for matched perpetual legs with missing rates. Unavailable funding
is reported separately and leaves APR and breakeven unavailable.

### `global-doctor`

Runs six offline checks covering the registry, fees, historical coverage,
blacklist, read-only behavior, and settlement quotes and spot-short safety. Use `--json` for structured stdout and `--reports-dir` to save
the JSON and Markdown reports. A failed check returns a nonzero exit code.

Binance, OKX, Bybit, and Gate USDT spot support live books and historical hourly closes.
Spot positions are long-only with zero funding across carry and basis tools.

### `global-desk-brief`

Combine exported reports offline. Supply at least one of `--scorecard`,
`--walk-forward`, `--preflight`, or `--rebalance`, each with a JSON path.
The brief includes the offline doctor results and renders Markdown to stdout
by default. Use `--json` for JSON stdout or `--reports-dir` to save both formats.

```sh
./paper/run.sh global-desk-brief --scorecard /tmp/study/global_scorecard.json --rebalance /tmp/drill/global_rebalance_plan.json --reports-dir /tmp/desk
```

### `global-stress`

Read a saved `global_basis_portfolio.json` with `--portfolio <PATH>`.
`--leverage` defaults to 2 and `--max-loss-pct` to 5. Markdown is the
default stdout format. Use `--json` for structured stdout and
`--reports-dir` to save both formats. Pass the exported `global_stress.json`
to `global-desk-brief --stress <PATH>` to include portfolio stress and tail risk.

The loss limit measures the adverse change from baseline for funding and
cost repricing, and the immediate loss for funding inversion and basis
widening. Custody losses are shown separately. The collateral proxy is
allocated pair notional divided by assumed leverage, with a single budget
per pair. It excludes venue maintenance margin and cross-margin offsets.
Custody shocks use gross reported venue exposure. Historical tails measure
the change between marks exactly 1, 24 or 168 hours apart. Missing endpoints
are skipped and an unavailable horizon is reported as null.

Coinbase Exchange discovery uses one public product list and up to six concurrent
USD major ticker requests. Its Exchange candle windows support 60–90 days.
Kraken Spot uses bulk USD metadata and tickers and supports zero-funding carry.
Its public hourly OHLC retention is around 30 days, so it is excluded from basis-MTM.

### `global-cycle`

Run the institutional desk workflow in a single `run_*` directory.

```sh
./paper/run.sh global-cycle --archive-file /tmp/basis/global_basis_matrix_archives.json \
  --offline-preflight /tmp/desk/global_preflight.json --reports-dir /tmp/cycles --json
```

Repeat `--archive-file` for multiple matrix bundles or individual basis-carry
archives. Walk-forward defaults to 14-day train, test and step, with carry-over
and funding-APR ranking. Use `--no-carry-over` to disable carry-over or
`--skip-walk-forward` for short archives. Without `--offline-preflight`, the
cycle fetches public preflight data. Offline replay copies the supplied
preflight JSON and uses its saved gates without network I/O.

The manifest uses paths relative to its own run directory, so identical
offline inputs produce identical artifacts. The CLI prints the manifest
location to stderr. Stdout shows the desk brief unless `--json` is supplied.

MEXC Spot joins the public USDT product list and bulk best-bid/ask feed,
using a modeled taker fee of 5 bps. Bitfinex Spot uses native fiat USD
quotes and a modeled 20 bps taker fee. Both support paginated hourly
spot candles and have zero funding settlements.

### `global-correlation`

Replay one or more `--archive-file` inputs offline. By default the command takes
the top 12 pairs by combined APR with equal weights. Change the count with
`--top-pairs` (1–50), or supply `--portfolio` to use its positive allocations
and their relative notionals. Set modeled slippage with `--extra-slip-bps`
(default 4). The command flags absolute correlations at or above
`--redundancy-threshold` (default 0.75), including negative correlations.
Use `--json` for JSON stdout or `--reports-dir` to save JSON and Markdown.

HTX adds linear USDT swaps and USDT spot, bringing the catalog to 36 venues,
31 carry venues, and 28 historical basis venues. Swap L2 sizes use the
instrument's contract multiplier. HTX swap history supports 90 days. HTX spot
carry is long-only with zero funding. Its public hourly candle endpoint returns
only the latest 2,000 bars and ignores requested dates. Live HTX spot basis
requests are capped at 83 days.

`global-basis-portfolio`, `global-walk-forward`, and `global-cycle` accept
`--min-persistence-pct` (0–100) and `--max-pair-corr` (above 0 through 1).
Persistence uses complete 24-hour buckets from the evaluation window start.
Correlation gates positive Pearson values and requires at least two shared
consecutive-hour increments. The cycle exports portfolio correlation when
capital is allocated. `global-desk-brief --correlation <PATH>` accepts that
JSON report as an optional input.

Crypto.com Exchange adds USD spot and USD linear crypto perpetuals. The
registry had 38 venues, 33 carry venues, 30 historical basis venues, 13
spot venues, 24 perpetual venues, and one oracle. BTC spot and perpetual
hourly candle history and hourly perpetual settlements support 90-day replay.
The spot fee assumption is 50 bps, the published Level 1 taker fee without CRO
benefits. The perpetual model uses 5 bps. Targeted preflight fetches public Crypto.com mark and index valuations. Bulk discovery still avoids per-symbol requests.

BingX USDT spot and WOO X USDT perpetuals use public quotes and order books;
WOO X bulk marks are indicative and execution checks use its public order book.
Poloniex and XT USDT spot bring the registry to 42 venues,
37 historical carry, 34 historical basis, 16 spot, 25 perpetual, and one
oracle, with bounded 90-day BTC hourly history and 20 bps default taker fees.

`global-stress` includes `quote_depeg_50bps`, `quote_depeg_100bps`, and
`quote_depeg_200bps` in its market loss limit and reports cross-quote notional.

`global-alerts` accepts `--cycle-dir`, or individual input reports via
`--desk-brief`, `--walk-forward`, `--stress`, `--correlation`, `--preflight`,
`--rebalance`, and `--portfolio`. Use `--json` for JSON stdout and
`--reports-dir` for persisted JSON and Markdown. `--fail-on-critical` returns
exit code 1 after producing the report. Threshold overrides are
`--min-oos-apr-pct`, `--max-oos-dd-bps`, `--min-neff`,
`--max-custody-venue-pct`, `--max-quote-mismatch-pct`,
`--min-preflight-ready-pct`, and `--require-stress-within-limit <true|false>`.
`global-cycle` writes both alert files and includes status and counts in its
manifest, bringing a full run to 19 files.

`global-basis-portfolio`, `global-walk-forward`, and `global-cycle` accept
`--weight-mode greedy|inv-vol` and optional `--max-per-pair-pct` (above 0
through 100). Greedy is the default. Inverse volatility sizes the ranked pool
using sample hourly MTM volatility with a 0.01 bps floor. A series with fewer
than two hourly increments uses the same sizing floor. Its raw volatility is
reported as zero. Walk-forward reports each selected route's training
volatility and uses the training notional for its subsequent OOS fold.

The same three commands accept `--max-quote-mismatch-pct` (0 through 100)
and `--min-regime structural|persistent|mean-reverting|spiky`. Both filters
are opt-in. The treasury cap applies to total configured capital. Zero allows
only same-quote routes. The stress/alert share uses allocated capital, so it
can exceed the cap percentage when utilization is below 100%. The regime
gate admits the selected class and stronger classes. Walk-forward evaluates
the gate and sizes the treasury budget using training data only.

`global-regime` diagnoses cached pair and basis-matrix archives. Repeat
`--archive-file` to combine archives. `--extra-slip-bps` defaults to 4,
`--min-days` defaults to 7 for AR(1), and `--top` caps the Markdown table
(default 25). `--json` always includes every row. `--reports-dir` writes
`global_regime.json` and `global_regime.md` to a run directory.

Complete half-open 24-hour buckets start at the archive start. Days with no
settlement have zero net carry. Adjacent days touching zero contribute to the
sign-flip denominator without adding a flip. Missing observations or
inapplicable diagnostics render as null in JSON. A route with no complete
day is classified as spiky with unavailable daily statistics.

### Global paper trading

```sh
meridian global-paper --targets-file targets.json --reports-dir /tmp/global-paper --max-polls 2
meridian global-paper --targets-file targets.json --resume-dir <RUN_DIR> --hot-reload-targets
meridian global-paper --replay-snapshots <RUN_DIR>/snapshots.jsonl --reports-dir /tmp/paper-replay
meridian global-paper-report --run-dir <RUN_DIR> --json
```

Targets may be a position array with `target_notional_usd` or a portfolio
report with `allocations` and `notional_usd`. Live mode defaults to 60-second
polls and a 3,600-second run. Use `--duration-seconds` for longer sessions
and `--stop-on-hard-circuit` to stop after a circuit trip. `--max-polls`
counts polls in the current invocation. Optional anti-whipsaw overrides
(`--max-hold-dd-bps`, `--exit-live-apr-pct`, `--min-live-apr-pct`,
`--min-live-exec-spread-bps`, `--exit-confirm-polls`, `--reentry-cooldown-secs`,
`--min-hold-secs`) apply to new live runs and offline `--replay-snapshots` A/B
sweeps (refused on `--resume-dir`). SIGINT and SIGTERM stop gracefully
after the current poll. The runtime requires Unix directory locking and
uses public data with zero orders. Replay uses the source directory's
`config.json` when present (plus any CLI overrides) and writes a fresh run. The report reads a
completed run and writes JSON and Markdown there or into `--reports-dir`.

`--hot-reload-targets` is off by default and conflicts with `--replay-snapshots`.
Enable it on a new or resumed live run to reread `--targets-file` at the start
of each poll. Replace the file atomically when rotating targets. A valid empty
array clears all targets. Unreadable files, partial JSON, duplicate routes,
blacklisted assets and spot shorts leave the previous targets active and add
`hot_reload_targets_failed:` plus the cause to the poll's `preflight_errors`.

#### Live paper webhooks

```sh
meridian global-paper --targets-file targets.json --reports-dir /tmp/global-paper \
  --notify-webhook-url "$WEBHOOK_URL" --notify-format telegram \
  --notify-telegram-chat-id "$CHAT_ID" --notify-min-severity ok
```

Use `--notify-webhook-url <URL>` to opt in on a new or resumed live run.
All four notification flags conflict with `--replay-snapshots`. Choose
`--notify-format generic` (default), `slack` or `telegram`. Telegram requires
a nonblank `--notify-telegram-chat-id`. The runtime checks the HTTP(S) URL
and rejects private exchange paths before starting. Process arguments can
expose credentials. Keep webhook URLs out of shared shell history.

`--notify-min-severity` defaults to `warn` and includes higher levels.

| Severity | When a notification is sent |
|---|---|
| `critical` | Hard circuit trip, `hard_drawdown` close or run ending with the hard circuit latched |
| `warn` | Soft circuit trip or forced close for `funding_flip`, `position_drawdown` or `comparability_hazard` |
| `ok` | Normal stop after duration, poll limit or termination signal |

A circuit trip, each forced close and the final summary are separate events.
Routine polls, funding accruals and blocked actions stay silent. A background
worker makes one attempt per alert with a five-second timeout. A full queue
or failed delivery produces a redacted warning and polling continues.
All messages carry `orders_submitted: false`.

### Pack paper sessions

```sh
meridian global-paper-pack --input /tmp/run_a --input /tmp/run_b/snapshots.jsonl \
  --assets BTC,ETH --start-ms 0 --output /tmp/ab/snapshots.jsonl
meridian global-paper --replay-snapshots /tmp/ab/snapshots.jsonl --reports-dir /tmp/ab/replay
meridian global-calibrate --input /tmp/ab/snapshots.jsonl --json
```

Repeat `--input <PATH>` in chronological order. A directory supplies its
`snapshots.jsonl`. Timestamps may tie but must never decrease, including
across files. Every row must have schema version 1 and `orders_submitted: false`.
Blacklisted assets in either collection or the filter fail the entire command,
even outside the selected interval.

Both `--start-ms` and `--end-ms` are optional inclusive signed millisecond
bounds. The optional `--assets <CSV>` matches canonical names case-insensitively
in targets and observations. A poll with neither a matching target nor a
matching observation is dropped when this filter is active. Surviving polls
are numbered from 1. The required `--output <PATH>` must be new and outside
`backtest/data`, `paper/reports` and `research`. Invalid inputs or an empty
result leave no output directory. Standard output is a JSON summary with
input and poll counts, assets, time span, bytes written, destination and
`orders_submitted: false`.

The packed journal represents one continuous session. Replay carries state
across source files and uses defaults unless the output directory contains
a `config.json` or you pass overrides. To reset calibration streaks between
sessions, pass the original inputs separately to `global-calibrate`.

### Offline paper calibration

```sh
meridian global-calibrate --input /tmp/run_a --input /tmp/run_b/snapshots.jsonl \
  --quantile-pct 90 --min-samples 5 --reports-dir /tmp/calibration --json
```

Repeat `--input <PATH>` for each recorded `global-paper` session. Supply a
run directory or the journal file itself. Each session must have at least
one schema-v1 poll, consecutive indices starting at 1, nondecreasing
timestamps and `orders_submitted: false`. A corrupt row, including a blank
or truncated line, fails the whole command before any output directory is
created. No checkpoint or network access is needed.

Standard output is Markdown by default. `--json` selects JSON. Optional
`--reports-dir <DIR>` saves both `global_calibrate.json` and
`global_calibrate.md` under a fresh `DIR/run_*`. The report includes route
and venue diagnostics, poll error rate and the rationale for each suggestion.
The command never changes a running session or applies the suggestions.

`--quantile-pct` defaults to 90 and accepts 50 through 99.9. `--min-samples`
defaults to 5 and must be positive. The minimum applies per route to paired
bounces for cost, finite spreads for basis and entry, and observations for
exit confirmation. Smaller samples remain visible in the report.

| Suggested flag | Calculation |
|---|---|
| `--extra-slip-bps` | Take half the chosen round-trip bounce percentile for each eligible route. Use p90 across routes, round up to 0.5 bps and limit to 2–25 bps. |
| `--max-hold-dd-bps` | Multiply the largest within-session basis range by 1.5, round up to 25 bps and limit to 100–400 bps. |
| `--exit-confirm-polls` | For the longest recovered negative funding or hard comparability hazard streak, use 2 polls for none, 3 for 1–2, 5 for 3–4 and 6 for 5 or more. |
| `--min-live-exec-spread-bps` | Subtract the unrounded p90 half-cost from the pooled median executable spread and limit to −10 through 2 bps. |

With insufficient evidence, the respective fallbacks are 2 bps, 100 bps,
2 polls and −3 bps. Use the slippage estimate in research commands that
accept `--extra-slip-bps`. Evaluate the other three flags with
`global-paper --replay-snapshots` before starting a new paper run.

### `global-notify` delivery and offline previews

```sh
meridian global-notify --input global_alerts.json --format slack --dry-run --json
meridian global-notify --input global_cycle.json --min-severity critical --webhook-url "$WEBHOOK_URL" --json
meridian global-notify --input global_paper_report.json --format telegram --telegram-chat-id "$CHAT_ID" --dry-run
```

`--input` accepts saved `global_alerts.json`, `global_cycle.json`,
`stop_summary.json` or `global_paper_report.json`. Choose `--format generic`
(default), `slack` or `telegram`. Telegram always requires `--telegram-chat-id`.
The default output is the payload. `--json` includes it with the severity,
dispatch and skip flags, HTTP status, redacted destination and
`orders_submitted: false`.

`--min-severity` accepts `ok`, `warn` (default) or `critical` in ascending
order. Alerts and cycles use the saved status. Paper hard circuits are
critical. Soft circuit triggers, poll errors, slow or missing polls, unavailable
exit execution or negative returns produce a warning. Other paper runs are OK.

Omit `--webhook-url` or set `--dry-run` to preview offline. Below-threshold
events also skip delivery. Supplied URLs must use HTTP or HTTPS and pass the
public-route checks. Delivery sends one JSON POST with a 10-second timeout.
The CLI masks the path and query as `scheme://host/<redacted>`. Treat webhook
arguments as secrets because the operating system may expose process arguments.

### Margin tiers & liquidation distance

```sh
meridian global-margin --portfolio-file <PORTFOLIO_JSON> --perp-leverage 3 --min-liq-distance-pct 25 --json --reports-dir /tmp/global-margin
```

`global-margin` evaluates an exported `global_basis_portfolio.json` offline,
reporting per-position asymmetric collateral (1× cash spot vs tiered perp
margin), exact long/short liquidation distance %, portfolio capital efficiency,
and ±20/35/50% directional rally/crash top-up deficits. `global-cycle` also
runs `global-margin` automatically (`--perp-leverage`, `--min-liq-distance-pct`),
producing 21 deterministic files per full cycle.

### `global-treasury` offline collateral and transfers

Use an exported `global_basis_portfolio.json` to inspect initial funding,
then supply a cash snapshot to plan transfers.

```sh
meridian global-treasury --portfolio-file global_basis_portfolio.json
meridian global-treasury --portfolio-file global_basis_portfolio.json \
  --balances-file balances.json --perp-leverage 3 --perp-reserve-buffer-pct 20 \
  --opportunity-apr-pct 6 --min-transfer-usd 50 --json --reports-dir /tmp/global-treasury
```

Only `--portfolio-file` is required. Missing balances default to zero,
including when the entire file is omitted. Supply one finite, nonnegative
USD amount per venue. The 42 registered venues and HIP-3 names such as
`hl_hip3_xyz` are supported. These three JSON inputs are equivalent.

```json
{"mexc_spot":35000,"extended_perp":25000}
```
```json
[{"venue":"mexc_spot","usd":35000},{"venue":"extended_perp","usd":25000}]
```
```json
{"balances":[{"venue":"mexc_spot","usd":35000},{"venue":"extended_perp","usd":25000}]}
```

| Option | Default | Meaning |
|---|---:|---|
| `--perp-leverage` | 3 | Target leverage in (1, 20], capped per leg by its margin tier |
| `--perp-reserve-buffer-pct` | 20 | Extra cash as a percentage of perpetual initial margin, from 0 to 200. Spot requires full cash and no reserve |
| `--opportunity-apr-pct` | 6 | Nonnegative annual opportunity cost applied during transit, using 8,760 hours per year |
| `--min-transfer-usd` | 50 | Inclusive minimum per transfer. Set to 0 to allow any positive amount |

Positive `net_delta_usd` is available to transfer. The planner uses matching
settlement quotes (USD, USDT, USDC) first, then considers conversions.
Skipped transfers can leave a shortfall even if total cash is sufficient.
Check `total_unfunded_deficit_usd` and `fully_funded` (shortfall at most
USD 0.000001). An underfunded plan is a valid report. The planner never
moves funds or submits orders.

Stdout defaults to Markdown. `--json` prints JSON. An explicit
`--reports-dir` saves both `global_treasury.json` and `global_treasury.md`
in a fresh `run_*` directory after validation.

### Non-linear L2 impact ladder & transfer drag

```sh
meridian global-friction --rebalance-file <REBALANCE_JSON> --opportunity-apr-pct 6 --json --reports-dir /tmp/global-friction
meridian global-friction --live-targets <TARGETS_JSON> --max-impact-bps 10 --hold-days 30 --json --reports-dir /tmp/global-friction
```

`global-friction` combines offline cross-venue transfer latency & dead-capital
drag (`--rebalance-file`) with live non-linear L2 order-book VWAP capacity
ladders across `$1k → $250k` (`--live-targets`, public books only, zero orders).

### `global-dashboard` and multi-run comparison

```sh
meridian global-dashboard --cycle-dir <CYCLE_RUN_DIR> --reports-dir /tmp/global-dashboard
meridian global-dashboard --paper-dir run-a --compare-paper-dir run-b --compare-cycle-dir cycle-c --refresh-secs 30 --reports-dir /tmp/global-dashboard
meridian global-dashboard --cycle-dir <CYCLE_RUN_DIR> --paper-dir <PAPER_RUN_DIR> --friction-file <FRICTION_JSON> --reports-dir /tmp/global-dashboard
```

`global-dashboard` reads completed `global-cycle`, `global-paper`, and optional
`global-friction` reports offline and renders a standalone, zero-CDN, dark-mode
interactive HTML desk (`global_dashboard.html`) with inline SVG charts and
sortable/filterable tables. `global-cycle` also emits `global_dashboard.html`
automatically (22 byte-identical files per full cycle).

Supply at least one `--paper-dir` or `--cycle-dir`. Repeat `--compare-paper-dir`
and `--compare-cycle-dir` to include additional runs alongside the primary runs
in **Run Comparison**. The sortable table and bar chart show paper returns and
cycle out-of-sample returns. Missing walk-forward percentages display as a dash.

`--refresh-secs N` (minimum 5, off by default) adds a header badge and tells
the browser to reload the current HTML file every N seconds. To display updated
data, regenerate the HTML at the same path. Without `--reports-dir` the command
prints HTML to stdout, or the JSON summary and bundle with `--json`.
