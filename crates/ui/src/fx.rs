use egui::{Context, Id, Response};
use i18n::t;
use std::{collections::HashMap, sync::Arc};

pub fn set_rates(ctx: &Context, rates: HashMap<String, f64>) {
    ctx.data_mut(|data| data.insert_temp(Id::unique("reference-fx-rates"), Arc::new(rates)));
    ctx.request_repaint();
}

/// Show approximate equivalents on a price without changing the displayed price.
pub fn hover(response: &Response, price: &str, iso: Option<&str>) {
    if !response.contains_pointer() || response.ctx.input(|i| i.pointer.any_down() || i.smooth_scroll_delta != egui::Vec2::ZERO) {
        return;
    }
    let Some(iso) = iso.filter(|s| !s.is_empty()).or_else(|| price_currency(price)) else { return };
    let Some(minor) = model::parse_money(price).filter(|n| *n > 0) else { return };
    let rates = response.ctx.data(|data| data.get_temp::<Arc<HashMap<String, f64>>>(Id::unique("reference-fx-rates")));
    let lines = rates.as_ref().and_then(|rates| equivalents(rates, iso, minor));
    egui::Tooltip::for_widget(response).width(160.0).show(|ui| {
        if let Some(lines) = lines {
            for line in lines.into_iter().flatten() {
                ui.label(line);
            }
        } else {
            ui.label(t!("Exchange rate unavailable"));
        }
    });
}

fn equivalents(rates: &HashMap<String, f64>, source: &str, minor: u64) -> Option<[Option<String>; 2]> {
    let rate = |iso| if iso == "USD" { Some(1.0) } else { rates.get(iso).copied() };
    let base = minor as f64 / rate(source)?;
    Some(["RUB", "USD"].map(|target| {
        if target == source {
            return None;
        }
        let value = (base * rate(target)?).round();
        (value.is_finite() && (0.0..i64::MAX as f64).contains(&value))
            .then(|| format!("≈ {}", model::format_price(value as i64, target)))
    }))
}

fn price_currency(price: &str) -> Option<&str> {
    let (a, b) = (price.find(|c: char| c.is_ascii_digit())?, price.rfind(|c: char| c.is_ascii_digit())?);
    [price[..a].trim(), price[b + 1..].trim()].into_iter().find_map(|part| {
        Some(match part {
            "₸" => "KZT",
            "₽" | "руб." | "руб" | "pуб." | "pуб" => "RUB",
            "$" | "US$" | "$ USD" => "USD",
            "€" => "EUR",
            "£" => "GBP",
            "zł" => "PLN",
            "₴" => "UAH",
            "₺" | "TL" => "TRY",
            "R$" => "BRL",
            "CDN$" | "C$" => "CAD",
            "A$" => "AUD",
            "NZ$" => "NZD",
            "Mex$" | "MX$" => "MXN",
            "S$" => "SGD",
            "HK$" => "HKD",
            "₩" => "KRW",
            "₹" => "INR",
            "Rp" => "IDR",
            "₫" => "VND",
            "₪" => "ILS",
            part if part.len() == 3 && part.bytes().all(|c| c.is_ascii_uppercase()) => part,
            _ => return None,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_store_and_market_amounts() {
        let rates = HashMap::from([("KZT".into(), 500.0), ("RUB".into(), 80.0)]);
        for price in ["KZT 4,270.00", "4 270₸", "4\u{202f}270,00 ₸"] {
            let result = equivalents(&rates, price_currency(price).unwrap(), model::parse_money(price).unwrap()).unwrap();
            assert_eq!(result, [Some("≈ 683,20 ₽".into()), Some("≈ $8.54".into())]);
        }
        assert_eq!(equivalents(&rates, "USD", 100).unwrap(), [Some("≈ 80 ₽".into()), None]);
        assert_eq!(price_currency("Бесплатно"), None);
        assert_eq!(price_currency("CDN$ 4.00"), Some("CAD"));
        assert_eq!(price_currency("¥ 400"), None);
    }
}
