use futures_util::future::join_all;
use public_service_support::{node, open_settings, setting, settings_action, Http};
use reqwest::Url;
use serde_json::{json, Value};
use tezbar_extension_sdk::{view, BoxFuture, CoreResult, Extension, ExtensionContext};

const DEFAULT_SYMBOLS: [&str; 5] = ["BTC", "ETH", "BNB", "SOL", "XRP"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Binance,
    CoinGecko,
    Okx,
    Coinbase,
    Kraken,
    CryptoCompare,
}

impl Source {
    const ALL: [Self; 6] = [
        Self::Binance,
        Self::CoinGecko,
        Self::Okx,
        Self::Coinbase,
        Self::Kraken,
        Self::CryptoCompare,
    ];
    fn name(self) -> &'static str {
        match self {
            Self::Binance => "Binance",
            Self::CoinGecko => "CoinGecko",
            Self::Okx => "OKX",
            Self::Coinbase => "Coinbase",
            Self::Kraken => "Kraken",
            Self::CryptoCompare => "CryptoCompare",
        }
    }
    fn fiat(self) -> bool {
        matches!(self, Self::CoinGecko | Self::CryptoCompare)
    }
}

struct Quotes(Http);

impl Extension for Quotes {
    fn id(&self) -> &'static str {
        "com.tezbar.native.crypto-price"
    }
    fn version(&self) -> &'static str {
        "0.1.0"
    }
    fn commands(&self) -> &'static [&'static str] {
        &["menu-bar"]
    }

    fn handle<'a>(
        &'a self,
        ctx: &'a ExtensionContext,
        _: &'a str,
        operation: &'a str,
        payload: &'a Value,
        state: &'a mut Value,
    ) -> BoxFuture<'a, CoreResult> {
        Box::pin(async move {
            match operation {
                "extension:run-command" | "extension:refresh-session" => {
                    let (symbols, primary) =
                        coins(setting(payload, "coins", "BTC | ETH BNB SOL XRP"));
                    let currency = match setting(payload, "currency", "USD") {
                        code @ ("EUR" | "GBP" | "JPY" | "BRL") => code,
                        _ => "USD",
                    };
                    let style = setting(payload, "style", "price");
                    let result = tokio::time::timeout(
                        std::time::Duration::from_secs(49),
                        self.load(ctx, payload, currency, &symbols),
                    )
                    .await
                    .ok()
                    .flatten();
                    if let Some((source, quotes)) = result {
                        *state = render(source, &quotes, &symbols, primary, style);
                        Ok(state.clone())
                    } else if state.is_object() && state.get("root").is_some() {
                        let mut stale = state.clone();
                        stale["root"]["children"]
                            .as_array_mut()
                            .expect("menu items")
                            .insert(0, menu_item("Showing last available prices", None));
                        Ok(stale)
                    } else {
                        Ok(render(Source::Binance, &[], &symbols, primary, style))
                    }
                }
                "extension:invoke-action" if payload["actionId"] == "settings" => {
                    open_settings(ctx).await
                }
                _ => Ok(tezbar_extension_sdk::unchanged()),
            }
        })
    }
}

impl Quotes {
    async fn load(
        &self,
        ctx: &ExtensionContext,
        payload: &Value,
        currency: &str,
        symbols: &[String],
    ) -> Option<(Source, Vec<Quote>)> {
        let selected = setting(payload, "source", "Binance");
        let cc_key = setting(payload, "cryptoCompareApiKey", "").trim();
        let cg_key = setting(payload, "coinGeckoApiKey", "").trim();
        let mut sources = Source::ALL;
        sources.sort_by_key(|s| (currency != "USD" && !s.fiat(), s.name() != selected));
        for source in sources {
            let quotes = match source {
                Source::CoinGecko if !cg_key.is_empty() => {
                    self.gecko(ctx, currency, symbols, cg_key).await
                }
                Source::CryptoCompare if !cc_key.is_empty() => {
                    self.compare(ctx, currency, symbols, cc_key).await
                }
                Source::CoinGecko | Source::CryptoCompare => continue,
                _ => join_all(
                    symbols
                        .iter()
                        .map(|symbol| self.exchange(ctx, source, symbol)),
                )
                .await
                .into_iter()
                .flatten()
                .collect(),
            };
            if !quotes.is_empty() {
                return Some((source, quotes));
            }
        }
        None
    }

    async fn exchange(
        &self,
        ctx: &ExtensionContext,
        source: Source,
        symbol: &str,
    ) -> Option<Quote> {
        let quote = if source == Source::Coinbase {
            "USD"
        } else {
            "USDT"
        };
        let (endpoint, pair) = match source {
            Source::Binance => (
                "https://api.binance.com/api/v3/ticker/24hr".into(),
                format!("{symbol}USDT"),
            ),
            Source::Okx => (
                "https://www.okx.com/api/v5/market/ticker".into(),
                format!("{symbol}-USDT"),
            ),
            Source::Coinbase => (
                format!("https://api.exchange.coinbase.com/products/{symbol}-USD/stats"),
                String::new(),
            ),
            Source::Kraken => (
                "https://api.kraken.com/0/public/Ticker".into(),
                format!("{}USDT", if symbol == "BTC" { "XBT" } else { symbol }),
            ),
            _ => return None,
        };
        let mut url = Url::parse(&endpoint).ok()?;
        match source {
            Source::Binance => {
                url.query_pairs_mut()
                    .append_pair("symbol", &pair)
                    .append_pair("type", "MINI");
            }
            Source::Okx => {
                url.query_pairs_mut().append_pair("instId", &pair);
            }
            Source::Kraken => {
                url.query_pairs_mut().append_pair("pair", &pair);
            }
            _ => {}
        }
        let value = self.0.get(ctx, url, None).await.ok()?;
        let q = match source {
            Source::Binance if value["symbol"] == pair => fields(
                symbol,
                quote,
                &value,
                ["lastPrice", "lowPrice", "highPrice", "quoteVolume"],
            ),
            Source::Okx if value["code"] == "0" && value["data"][0]["instId"] == pair => fields(
                symbol,
                quote,
                &value["data"][0],
                ["last", "low24h", "high24h", "volCcy24h"],
            ),
            Source::Coinbase => fields(symbol, quote, &value, ["last", "low", "high", "volume"]),
            Source::Kraken if value["error"].as_array().is_some_and(Vec::is_empty) => {
                let result = value["result"].as_object()?;
                let row = result.get(&pair).or_else(|| {
                    (result.len() == 1)
                        .then(|| result.values().next())
                        .flatten()
                })?;
                Quote::new(
                    symbol,
                    quote,
                    [&row["c"][0], &row["l"][1], &row["h"][1], &row["v"][1]],
                )
            }
            _ => None,
        }?;
        Some(q)
    }

    async fn gecko(
        &self,
        ctx: &ExtensionContext,
        currency: &str,
        symbols: &[String],
        key: &str,
    ) -> Vec<Quote> {
        let ids = symbols
            .iter()
            .filter_map(|symbol| gecko_id(symbol))
            .collect::<Vec<_>>()
            .join(",");
        if ids.is_empty() {
            return Vec::new();
        }
        let mut url = Url::parse("https://api.coingecko.com/api/v3/coins/markets").unwrap();
        url.query_pairs_mut()
            .append_pair("vs_currency", &currency.to_ascii_lowercase())
            .append_pair("ids", &ids);
        let Ok(value) = self.0.get(ctx, url, Some(("x-cg-demo-api-key", key))).await else {
            return Vec::new();
        };
        value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| {
                let id = row["id"].as_str()?;
                let symbol = symbols.iter().find(|s| gecko_id(s) == Some(id))?;
                fields(
                    symbol,
                    currency,
                    row,
                    ["current_price", "low_24h", "high_24h", "total_volume"],
                )
            })
            .collect()
    }

    async fn compare(
        &self,
        ctx: &ExtensionContext,
        currency: &str,
        symbols: &[String],
        key: &str,
    ) -> Vec<Quote> {
        let mut url = Url::parse("https://min-api.cryptocompare.com/data/pricemultifull").unwrap();
        url.query_pairs_mut()
            .append_pair("fsyms", &symbols.join(","))
            .append_pair("tsyms", currency);
        let auth = format!("Apikey {key}");
        let Ok(value) = self.0.get(ctx, url, Some(("authorization", &auth))).await else {
            return Vec::new();
        };
        symbols
            .iter()
            .filter_map(|symbol| {
                fields(
                    symbol,
                    currency,
                    &value["RAW"][symbol][currency],
                    ["PRICE", "LOW24HOUR", "HIGH24HOUR", "TOTALVOLUME24HTO"],
                )
            })
            .collect()
    }
}

fn gecko_id(symbol: &str) -> Option<&'static str> {
    Some(match symbol {
        "BTC" => "bitcoin",
        "ETH" => "ethereum",
        "BNB" => "binancecoin",
        "SOL" => "solana",
        "XRP" => "ripple",
        "DOGE" => "dogecoin",
        "ADA" => "cardano",
        "LTC" => "litecoin",
        "AVAX" => "avalanche-2",
        "DOT" => "polkadot",
        "LINK" => "chainlink",
        _ => return None,
    })
}

fn coins(text: &str) -> (Vec<String>, usize) {
    let mut symbols = Vec::new();
    let mut primary = None;
    for token in text.split_whitespace().take(64) {
        if token == "|" {
            primary.get_or_insert(symbols.len().max(1));
        } else if token.len() <= 12 && token.bytes().all(|b| b.is_ascii_alphanumeric()) {
            let symbol = token.to_ascii_uppercase();
            if !symbols.contains(&symbol) {
                symbols.push(symbol);
            }
            if symbols.len() == 16 {
                break;
            }
        }
    }
    if symbols.is_empty() {
        return (DEFAULT_SYMBOLS.map(str::to_owned).to_vec(), 1);
    }
    (symbols, primary.unwrap_or(1))
}

struct Quote {
    symbol: String,
    unit: String,
    price: f64,
    low: Option<f64>,
    high: Option<f64>,
    volume: Option<f64>,
}

impl Quote {
    fn new(symbol: &str, unit: &str, [price, low, high, volume]: [&Value; 4]) -> Option<Self> {
        fn number(value: &Value) -> Option<f64> {
            value
                .as_f64()
                .or_else(|| value.as_str()?.parse().ok())
                .filter(|n| n.is_finite() && *n >= 0.0)
        }
        Some(Self {
            symbol: symbol.into(),
            unit: unit.into(),
            price: number(price).filter(|p| *p > 0.0)?,
            low: number(low).filter(|p| *p > 0.0),
            high: number(high).filter(|p| *p > 0.0),
            volume: number(volume),
        })
    }

    fn price_display(&self) -> String {
        format!("{} {}", amount(self.price), self.unit)
    }

    fn status(&self, style: &str) -> String {
        let price = self.price_display();
        let Some((low, high)) = self.low.zip(self.high) else {
            return price;
        };
        let down = (self.price - low).max(0.0);
        let up = (high - self.price).max(0.0);
        match style {
            "down24h-price-up24h" => format!("{}  {price}  {}", amount(down), amount(up)),
            "down24hPercent-price-up24hPercent" => format!(
                "{:.1}%  {price}  {:.1}%",
                100.0 * down / self.price,
                100.0 * up / self.price
            ),
            _ => price,
        }
    }
}
fn amount(value: f64) -> String {
    if value == 0.0 || value >= 1.0 {
        format!("{value:.2}")
    } else if value < 0.000001 {
        format!("{value:.3e}")
    } else {
        format!("{value:.6}").trim_end_matches('0').into()
    }
}

fn fields(symbol: &str, unit: &str, value: &Value, keys: [&str; 4]) -> Option<Quote> {
    Quote::new(symbol, unit, keys.map(|key| &value[key]))
}

fn menu_item(title: &str, action: Option<&str>) -> Value {
    let mut props = json!({"title":title});
    if let Some(action) = action {
        props["actionId"] = json!(action);
    }
    node("MenuBarExtra.Item", props, vec![])
}

fn render(
    source: Source,
    quotes: &[Quote],
    symbols: &[String],
    primary: usize,
    style: &str,
) -> Value {
    let mut status = Vec::new();
    let mut children = Vec::new();
    for (index, symbol) in symbols.iter().enumerate() {
        let Some(quote) = quotes.iter().find(|quote| &quote.symbol == symbol) else {
            continue;
        };
        if index < primary {
            status.push(quote.status(style));
            let mut items = vec![menu_item(&quote.price_display(), None)];
            for (label, value) in [
                ("24h low", quote.low),
                ("24h high", quote.high),
                ("24h volume", quote.volume),
            ] {
                if let Some(value) = value {
                    items.push(menu_item(&format!("{label} · {}", amount(value)), None));
                }
            }
            children.push(node("MenuBarExtra.Section", json!({"title":symbol}), items));
        } else {
            children.push(menu_item(
                &format!("{symbol} · {}", quote.price_display()),
                None,
            ));
        }
    }
    if !quotes.is_empty() {
        children.push(menu_item(&format!("Source: {}", source.name()), None));
        if status.is_empty() {
            status.push(quotes[0].price_display());
        }
    } else {
        children.push(menu_item("Price sources unavailable", None));
    }
    children.push(menu_item("Open Extension Preferences", Some("settings")));
    let title = if status.is_empty() {
        "Crypto unavailable".into()
    } else {
        status.join(" | ")
    };
    let mut result = view(
        "Crypto Price",
        node("MenuBarExtra", json!({"title":title}), children),
        vec![settings_action()],
    );
    result["refreshMs"] = json!(60_000);
    result
}

pub async fn run(http: Http) -> Result<(), String> {
    tezbar_extension_sdk::serve(Quotes(http))
        .await
        .map_err(|_| "Crypto Price protocol stopped".into())
}
