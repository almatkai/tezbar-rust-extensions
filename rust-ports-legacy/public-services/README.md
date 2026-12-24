# Public service Rust extensions

These four standalone Tezbar extensions target the beta.24 process protocol at `03cc540`. [Source pins](source-pins.json) maps the four queue entries to their Store IDs, upstream commits, native IDs, commands, and reference checksums. Weather uses the new native ID `com.tezbar.native.weather`. Currency Exchange and Bitly reuse the prior Rust revisions recorded in the same file.

| Extension | Commands | Behavior |
| --- | --- | --- |
| Currency Exchange | `index` | Expression and date input, source currency selection, pinned currencies, and copy. ExchangeRate-API and UniRateAPI use the user's key. The AllRatesToday ECB table provides current rates without a key and displays linked attribution. [ExchangeRate-API](https://www.exchangerate-api.com/docs/standard-requests) · [UniRateAPI](https://unirateapi.com/docs) · [AllRatesToday](https://allratestoday.com/docs) |
| Crypto Price | `menu-bar` | Configurable primary and secondary symbols, quote currency, and 24-hour price display. The menu refreshes each minute and identifies the responding source. CoinGecko and CryptoCompare use separate masked keys. Binance, OKX, and Kraken quotes carry the USDT label. [Binance](https://developers.binance.com/docs/binance-spot-api-docs/rest-api/market-data-endpoints) · [OKX](https://www.okx.com/docs-v5/en/#rest-api-market-data-get-ticker) · [Coinbase Exchange](https://docs.cdp.coinbase.com/api-reference/exchange-api/rest-api/products/get-product-stats) · [Kraken](https://docs.kraken.com/api-reference/market-data/get-ticker-information) · [CoinGecko Demo](https://docs.coingecko.com/demo/reference/coins-markets) · [CryptoCompare](https://min-api.cryptocompare.com/documentation) |
| Weather | `index`, `menubar` | Search or use a default location, view current conditions and a multi-day forecast, open hourly rows, and choose units, clock format, and forecast language. The menu refreshes every 30 minutes and can open a day in the forecast view. An empty location uses wttr.in's IP-based lookup. [wttr.in](https://github.com/chubin/wttr.in) |
| Bitly URL Shortener | `index`, `list-links` | Shorten selected text or the clipboard URL, copy the result, optionally paste, and search a group's returned links. Uses the user's masked Bitly token and a group GUID for listing. The list currently shows the API's returned page. [Bitly API](https://dev.bitly.com/api-reference/) |

ExchangeRate-API historical lookups can require a compatible provider plan. Live service requests, actual credentials, and paid endpoints were excluded from verification. Desktop interaction and package import require separate acceptance. CoinGecko supports a finite set of symbol-to-ID mappings, while the exchange providers accept additional symbols when a matching market exists. The fallback displays the quote unit returned by the provider.

## Local verification on Windows

Run from this directory. This builds the extension executables and separate fixture executables. Only the fixtures can redirect provider requests to a numeric loopback origin.

```powershell
$env:CARGO_TARGET_DIR = Join-Path (Get-Location).Path 'target'
$env:CARGO_PROFILE_DEV_DEBUG = '0'
$env:CARGO_PROFILE_TEST_DEBUG = '0'
$env:CARGO_INCREMENTAL = '0'
$manifests = 'Cargo.toml', 'currency-exchange/Cargo.toml', 'bitly-url-shortener/Cargo.toml'
foreach ($manifest in $manifests) {
    cargo test --locked -j1 --manifest-path $manifest --features qa
    if ($LASTEXITCODE -ne 0) { throw "Tests failed for $manifest" }
}
$targets = @{
    'currency-exchange' = 'currency-exchange/Cargo.toml'
    'bitly-url-shortener' = 'bitly-url-shortener/Cargo.toml'
    'crypto-price' = 'crypto-price/Cargo.toml'
    'weather' = 'weather/Cargo.toml'
    'currency-qa-fixture' = 'currency-exchange/Cargo.toml'
    'bitly-qa-fixture' = 'bitly-url-shortener/Cargo.toml'
    'crypto-price-qa-fixture' = 'crypto-price/Cargo.toml'
    'weather-qa-fixture' = 'weather/Cargo.toml'
}
foreach ($bin in $targets.Keys) {
    $features = @()
    if ($bin.EndsWith('-qa-fixture')) { $features = @('--features', 'qa') }
    cargo rustc --locked -j1 --manifest-path $targets[$bin] --bin $bin @features -- -C strip=symbols -C link-arg=/DEBUG:NONE
    if ($LASTEXITCODE -ne 0) { throw "Build failed for $bin" }
}
python test_protocol.py
```

The fake host launches the compiled binaries, exchanges real JSONL frames, and acknowledges synthetic host effects. The loopback server covers provider requests, malformed or denied responses, rendering, search, refresh, and clipboard effects. Each test uses temporary extension data.
