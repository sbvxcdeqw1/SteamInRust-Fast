use serde::Deserialize;
use std::{collections::HashMap, path::Path, time::Duration};

const ENDPOINT: &str = "https://api.frankfurter.dev/v2/rates?base=USD";
const REFRESH: Duration = Duration::from_secs(6 * 60 * 60);
const MAX_CACHE_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

#[derive(Deserialize)]
struct Rate {
    base: String,
    quote: String,
    rate: f64,
}

fn parse_rates(bytes: &[u8]) -> Option<HashMap<String, f64>> {
    let rows: Vec<Rate> = serde_json::from_slice(bytes).ok()?;
    let rates: HashMap<_, _> = rows.into_iter()
        .filter(|r| r.base == "USD" && r.quote.len() == 3 && r.quote.bytes().all(|c| c.is_ascii_uppercase())
            && r.rate.is_finite() && r.rate > 0.0)
        .map(|r| (r.quote, r.rate))
        .collect();
    (rates.contains_key("RUB") && rates.contains_key("KZT")).then_some(rates)
}

fn cache(path: &Path) -> Option<(HashMap<String, f64>, Duration)> {
    let age = path.metadata().ok()?.modified().ok()?.elapsed().ok()?;
    if age > MAX_CACHE_AGE {
        return None;
    }
    Some((parse_rates(&std::fs::read(path).ok()?)?, age))
}

pub fn start(rt: &tokio::runtime::Handle, ctx: egui::Context) {
    let path = client::store::config_dir().join("exchange-rates.json");
    rt.spawn(async move {
        let cached = tokio::task::spawn_blocking({
            let path = path.clone();
            move || cache(&path)
        }).await.ok().flatten();
        let mut delay = Duration::ZERO;
        if let Some((rates, age)) = cached {
            ui::fx::set_rates(&ctx, rates);
            delay = REFRESH.saturating_sub(age);
        }
        let Ok(http) = reqwest::Client::builder().timeout(Duration::from_secs(10)).build() else { return };
        loop {
            tokio::time::sleep(delay).await;
            let fetched = async {
                let bytes = http.get(ENDPOINT).send().await?.error_for_status()?.bytes().await?;
                Ok::<_, reqwest::Error>(bytes)
            }.await;
            match fetched.ok().and_then(|bytes| parse_rates(&bytes).map(|rates| (bytes, rates))) {
                Some((bytes, rates)) => {
                    ui::fx::set_rates(&ctx, rates);
                    let path = path.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        if let Some(dir) = path.parent() {
                            std::fs::create_dir_all(dir)?;
                        }
                        std::fs::write(path, bytes)
                    }).await;
                    delay = REFRESH;
                }
                None => delay = Duration::from_secs(15 * 60),
            }
        }
    });
}
