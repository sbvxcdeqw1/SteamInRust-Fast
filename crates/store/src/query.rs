//! Store browsing with filters, via Steam's `IStoreQueryService` (the same
//! query engine the Steam store's search and category pages use).

use crate::{Price, Result, StoreClient};
use model::AppId;
use serde::Deserialize;

const ASSETS: &str = "https://shared.akamai.steamstatic.com/store_item_assets/";

/// Sort orders. Numbers are Steam's (found by probing the API).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    #[default]
    Popular,
    TopSellers,
    MostPlayed,
    NewAndTrending,
    TopRated,
    Name,
    Oldest,
}

impl Sort {
    pub const ALL: [Sort; 7] = [Sort::Popular, Sort::TopSellers, Sort::MostPlayed, Sort::NewAndTrending, Sort::TopRated, Sort::Name, Sort::Oldest];
    fn id(self) -> i32 {
        match self {
            Sort::Name => 1,
            Sort::Oldest => 2,
            Sort::TopSellers => 10,
            Sort::Popular => 11,
            Sort::MostPlayed => 13,
            Sort::NewAndTrending => 20,
            Sort::TopRated => 21,
        }
    }
    /// English label (translate with i18n).
    pub fn label(self) -> &'static str {
        match self {
            Sort::Popular => "Popular",
            Sort::TopSellers => "Top sellers",
            Sort::MostPlayed => "Most played",
            Sort::NewAndTrending => "New & trending",
            Sort::TopRated => "Top rated",
            Sort::Name => "Name",
            Sort::Oldest => "Oldest first",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Filters {
    pub sort: Sort,
    pub tags: Vec<u32>,
    pub exclude_tags: Vec<u32>,
    /// In cents, in the store's currency.
    pub max_price: Option<u32>,
    pub only_discounted: bool,
    pub only_free: bool,
    pub games: bool,
    pub dlc: bool,
    pub software: bool,
    pub demos: bool,
    pub soundtracks: bool,
    pub coming_soon: bool,
    /// Minimum review score (1-9; 7 = "Mostly positive" and up).
    pub min_review_score: Option<u32>,
    pub hidden_descriptors: Vec<u32>,
}

impl Default for Filters {
    fn default() -> Self {
        Self {
            sort: Sort::Popular,
            tags: Vec::new(),
            exclude_tags: Vec::new(),
            max_price: None,
            only_discounted: false,
            only_free: false,
            games: true,
            dlc: false,
            software: false,
            demos: false,
            soundtracks: false,
            coming_soon: false,
            min_review_score: None,
            hidden_descriptors: vec![3, 4],
        }
    }
}

#[derive(Debug, Clone)]
pub struct QueryItem {
    pub app_id: AppId,
    pub name: String,
    pub short_description: String,
    pub header: String,
    pub capsule: Option<String>,
    pub price: Price,
    pub formatted_price: Option<String>,
    /// The price before the discount, as Steam formats it (sales only).
    pub formatted_original: Option<String>,
    pub package_id: Option<u32>,
    pub giftable: bool,
    pub review_label: Option<String>,
    pub review_percent: u32,
    pub review_score: u32,
    /// How many reviews.
    pub review_count: u64,
    pub platforms: (bool, bool, bool),
    /// Release date (unix seconds), 0 if unknown.
    pub released: u64,
    /// Steam's top user tags (ids), most applied first.
    pub tags: Vec<u32>,
    /// Not out yet.
    pub coming_soon: bool,
    /// When an unreleased game is due, as Steam shows it ("Q1 2027",
    /// "Dec 2026", "To be announced"); empty if released.
    pub release_text: String,
    pub is_free: bool,
    /// Its demo, if it has one.
    pub demo: Option<AppId>,
    /// When the discount ends (unix seconds, 0 = no end date or no discount).
    pub discount_ends: u64,
}

impl StoreClient {
    /// One page of Steam Store search results in relevance or upcoming release order.
    pub async fn search_page(&self, term: &str, upcoming: bool, hidden: &[u32], start: u32) -> Result<(Vec<QueryItem>, u64)> {
        let hidden_param = hidden.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
        let mut req = self.http.get("https://store.steampowered.com/search/results/").query(&[
            ("term", term),
            ("category1", "998"),
            ("hide_contentdescriptors", &hidden_param),
            ("start", &start.to_string()),
            ("count", "25"),
            ("infinite", "1"),
            ("json", "1"),
            ("cc", &self.country),
            ("l", &self.language),
        ]);
        if upcoming {
            req = req.query(&[("filter", "comingsoon"), ("sort_by", "Released_ASC")]);
        }
        let page: SearchPage = req.send().await?.error_for_status()?.json().await?;
        if page.success != 1 {
            return Err(crate::Error::Unavailable);
        }
        let hits = search_hits(&page.results_html, hidden);
        let ids: Vec<_> = hits.iter().map(|(id, _)| *id).collect();
        let mut cards: std::collections::HashMap<_, _> = self.items(&ids).await?.into_iter().map(|item| (item.app_id, item)).collect();
        // GetItems can omit regional exclusions or return cards in another order.
        let items = hits.into_iter().filter_map(|(id, date)| {
            let mut item = cards.remove(&id)?;
            if upcoming && !date.is_empty() {
                item.coming_soon = true;
                item.release_text = date;
            }
            Some(item)
        }).collect();
        Ok((items, page.total_count))
    }

    /// One page of results and the total number of matches.
    pub async fn query(&self, f: &Filters, start: u32, count: u32) -> Result<(Vec<QueryItem>, u64)> {
        self.query_with_dates(f, start, count, None).await
    }

    /// Popular games with a known release date in the half-open interval.
    pub async fn dated_games(&self, from: u64, to: u64, hidden: &[u32]) -> Result<Vec<QueryItem>> {
        let filters = Filters { hidden_descriptors: hidden.to_vec(), ..Filters::default() };
        let (mut items, _) = self.query_with_dates(&filters, 0, 100, Some((from, to))).await?;
        items.retain(|item| (from..to).contains(&item.released));
        Ok(items)
    }

    async fn query_with_dates(
        &self, f: &Filters, start: u32, count: u32, dates: Option<(u64, u64)>,
    ) -> Result<(Vec<QueryItem>, u64)> {
        let mut filters = serde_json::json!({
            "released_only": !f.coming_soon,
            "coming_soon_only": f.coming_soon,
            "type_filters": {
                "include_games": f.games,
                "include_dlc": f.dlc,
                "include_software": f.software,
                "include_demos": f.demos,
                "include_soundtracks": f.soundtracks,
            },
            "content_descriptors_excluded": f.hidden_descriptors,
        });
        if let Some((from, to)) = dates {
            filters["released_only"] = false.into();
            filters["coming_soon_only"] = false.into();
            filters["release_date_filter"] = serde_json::json!({
                "release_date_type": 1, "start_date": from, "end_date": to.saturating_sub(1),
            });
        }
        if !f.tags.is_empty() {
            filters["tagids_must_match"] = f.tags.iter().map(|t| serde_json::json!({ "tagids": [t] })).collect();
        }
        if !f.exclude_tags.is_empty() {
            filters["tagids_exclude"] = serde_json::json!(f.exclude_tags);
        }
        let mut price = serde_json::Map::new();
        if let Some(max) = f.max_price {
            price.insert("max_price_cents".into(), max.into());
        }
        if f.only_discounted {
            price.insert("min_discount_percent".into(), 1.into());
        }
        if f.only_free {
            price.insert("only_free_items".into(), true.into());
        }
        if !price.is_empty() {
            filters["price_filters"] = price.into();
        }
        if let Some(min) = f.min_review_score {
            filters["review_score_filter"] = serde_json::json!({ "review_score_min": min });
        }
        let input = serde_json::json!({
            "query_name": "SteamInRust",
            "query": { "start": start, "count": count, "sort": f.sort.id(), "filters": filters },
            "context": { "language": self.language, "country_code": self.country.to_uppercase() },
            "data_request": { "include_basic_info": true, "include_assets": true, "include_reviews": true, "include_platforms": true, "include_release": true, "include_tag_count": 12 }
        });
        let resp: Envelope = self
            .http
            .get("https://api.steampowered.com/IStoreQueryService/Query/v1/")
            .query(&[("input_json", input.to_string())])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let total = resp.response.metadata.map(|m| m.total_matching_records).unwrap_or(0);
        Ok((resp.response.store_items.into_iter().filter(|i| i.appid != 0).map(QueryItem::from).collect(), total))
    }
}

impl StoreClient {
    /// Cards (price, art, reviews) for specific apps, e.g. a wishlist.
    pub async fn items(&self, ids: &[AppId]) -> Result<Vec<QueryItem>> {
        let mut out = Vec::new();
        for chunk in ids.chunks(100) {
            let input = serde_json::json!({
                "ids": chunk.iter().map(|id| serde_json::json!({ "appid": id })).collect::<Vec<_>>(),
                "context": { "language": self.language, "country_code": self.country.to_uppercase() },
                "data_request": { "include_basic_info": true, "include_assets": true, "include_reviews": true, "include_platforms": true, "include_release": true, "include_tag_count": 12 }
            });
            let resp: GetItems = self
                .http
                .get("https://api.steampowered.com/IStoreBrowseService/GetItems/v1/")
                .query(&[("input_json", input.to_string())])
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            out.extend(resp.response.store_items.into_iter().filter(|i| i.appid != 0).map(QueryItem::from));
        }
        Ok(out)
    }

    /// Names and art for packages (cart lines are packages, not apps).
    /// (package id, name, header art, first app in it) for each package.
    pub async fn packages(&self, ids: &[u32]) -> Result<Vec<(u32, String, String, AppId)>> {
        let input = serde_json::json!({
            "ids": ids.iter().map(|id| serde_json::json!({ "packageid": id })).collect::<Vec<_>>(),
            "context": { "language": self.language, "country_code": self.country.to_uppercase() },
            "data_request": { "include_assets": true }
        });
        let resp: GetPackages = self
            .http
            .get("https://api.steampowered.com/IStoreBrowseService/GetItems/v1/")
            .query(&[("input_json", input.to_string())])
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        Ok(resp
            .response
            .store_items
            .into_iter()
            .map(|p| {
                let art = p
                    .assets
                    .as_ref()
                    .and_then(|a| Some(format!("{ASSETS}{}", a.asset_url_format.as_deref()?.replace("${FILENAME}", a.header.as_deref()?))))
                    .unwrap_or_else(|| model::art::header(p.included_appids.first().copied().unwrap_or(0)));
                (if p.id != 0 { p.id } else { p.packageid }, p.name, art, p.included_appids.first().copied().unwrap_or(0))
            })
            .collect())
    }
}

#[derive(Deserialize)]
struct SearchPage {
    success: u8,
    results_html: String,
    total_count: u64,
}

fn search_hits(html: &str, hidden: &[u32]) -> Vec<(AppId, String)> {
    html.split("<a ").skip(1).filter_map(|fragment| {
        let (tag, body) = fragment.split_once('>')?;
        if !tag.contains("class=\"search_result_row") {
            return None;
        }
        // Search can also return packages or bundles with multiple app IDs.
        let id = tag.split_once("data-ds-itemkey=\"App_")?.1.split_once('"')?.0.parse().ok()?;
        if let Some((_, desc)) = tag.split_once("data-ds-descids=\"") {
            let desc = desc.split_once('"')?.0;
            if desc.trim_matches(['[', ']']).split(',').filter_map(|v| v.trim().parse::<u32>().ok()).any(|id| hidden.contains(&id)) {
                return None;
            }
        }
        let date = body.split_once("search_released").and_then(|(_, s)| s.split_once('>')).and_then(|(_, s)| s.split_once('<'))
            .map(|(s, _)| crate::html::text(s)).unwrap_or_default();
        Some((id, date))
    }).collect()
}

#[derive(Deserialize)]
struct GetItems {
    response: RawResponse,
}

#[derive(Deserialize)]
struct GetPackages {
    response: RawPackages,
}

#[derive(Deserialize)]
struct RawPackages {
    #[serde(default)]
    store_items: Vec<RawPackage>,
}

#[derive(Deserialize)]
struct RawPackage {
    /// Steam answers with the package id in `id` (older answers: `packageid`).
    #[serde(default)]
    id: u32,
    #[serde(default)]
    packageid: u32,
    #[serde(default)]
    name: String,
    assets: Option<RawAssets>,
    #[serde(default)]
    included_appids: Vec<AppId>,
}

impl From<RawItem> for QueryItem {
    fn from(i: RawItem) -> Self {
        let asset = |file: &Option<String>| -> Option<String> {
            let fmt = i.assets.as_ref()?.asset_url_format.as_deref()?;
            Some(format!("{ASSETS}{}", fmt.replace("${FILENAME}", file.as_deref()?)))
        };
        let assets = i.assets.as_ref();
        let header = assets.and_then(|a| asset(&a.header)).unwrap_or_else(|| model::art::header(i.appid));
        let capsule = assets.and_then(|a| asset(&a.main_capsule));
        let bpo = i.best_purchase_option;
        let parse = |s: &Option<String>| s.as_deref().and_then(|v| v.parse::<u64>().ok());
        let (final_, initial, discount) = match &bpo {
            Some(b) => (parse(&b.final_price_in_cents), parse(&b.original_price_in_cents), b.discount_pct.unwrap_or(0)),
            None => (Some(0), None, 0),
        };
        let reviews = i.reviews.and_then(|r| r.summary_filtered);
        QueryItem {
            app_id: i.appid,
            name: i.name,
            short_description: i.basic_info.map(|info| crate::html::text(&info.short_description)).unwrap_or_default(),
            header,
            capsule,
            price: Price { initial: initial.or(final_), final_, discount, currency: String::new() },
            formatted_price: bpo.as_ref().and_then(|b| b.formatted_final_price.clone()),
            formatted_original: bpo.as_ref().filter(|b| b.discount_pct.unwrap_or(0) > 0).and_then(|b| b.formatted_original_price.clone()),
            package_id: bpo.as_ref().and_then(|b| b.packageid),
            giftable: bpo.as_ref().and_then(|b| b.user_can_purchase_as_gift).unwrap_or(false),
            discount_ends: bpo.as_ref().filter(|b| b.discount_pct.unwrap_or(0) > 0).and_then(|b| b.active_discounts.iter().filter_map(|d| d.discount_end_date).filter(|d| *d > 0).min()).unwrap_or(0),
            review_label: reviews.as_ref().map(|r| r.review_score_label.clone()).filter(|l| !l.is_empty()),
            review_percent: reviews.as_ref().map(|r| r.percent_positive).unwrap_or(0),
            review_score: reviews.as_ref().map(|r| r.review_score).unwrap_or(0),
            review_count: reviews.as_ref().map(|r| r.review_count).unwrap_or(0),
            platforms: i.platforms.map(|p| (p.windows, p.mac, p.steamos_linux)).unwrap_or((true, false, false)),
            released: i.release.as_ref().and_then(|r| r.steam_release_date.or(r.original_release_date)).unwrap_or(0),
            tags: i.tagids,
            coming_soon: i.release.as_ref().and_then(|r| r.is_coming_soon).unwrap_or(false),
            release_text: i.release.as_ref().filter(|r| r.is_coming_soon == Some(true)).map(release_text).unwrap_or_default(),
            is_free: i.is_free.unwrap_or(false),
            demo: i.related_items.and_then(|r| r.demo_appid.first().copied()),
        }
    }
}

#[derive(Deserialize)]
struct Envelope {
    response: RawResponse,
}

#[derive(Deserialize)]
struct RawResponse {
    metadata: Option<RawMeta>,
    #[serde(default)]
    store_items: Vec<RawItem>,
}

#[derive(Deserialize)]
struct RawMeta {
    #[serde(default)]
    total_matching_records: u64,
}

#[derive(Deserialize)]
struct RawItem {
    #[serde(default)]
    appid: AppId,
    #[serde(default)]
    name: String,
    basic_info: Option<RawBasicInfo>,
    assets: Option<RawAssets>,
    best_purchase_option: Option<RawPurchase>,
    reviews: Option<RawReviews>,
    platforms: Option<RawPlatforms>,
    release: Option<RawRelease>,
    #[serde(default)]
    tagids: Vec<u32>,
    is_free: Option<bool>,
    related_items: Option<RawRelated>,
}

#[derive(Deserialize)]
struct RawBasicInfo {
    #[serde(default)]
    short_description: String,
}

#[derive(Deserialize)]
struct RawRelease {
    steam_release_date: Option<u64>,
    original_release_date: Option<u64>,
    is_coming_soon: Option<bool>,
    custom_release_date_message: Option<String>,
    coming_soon_display: Option<String>,
}

/// An unreleased game's due date the way Steam words it.
fn release_text(r: &RawRelease) -> String {
    if let Some(m) = r.custom_release_date_message.as_deref().filter(|m| !m.trim().is_empty()) {
        return m.trim().to_string();
    }
    let Some(t) = r.steam_release_date.filter(|t| *t > 0) else { return "Coming soon".into() };
    let (y, m, d) = ymd(release_day(t) * 86_400);
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let month = MONTHS[(m as usize).saturating_sub(1).min(11)];
    match r.coming_soon_display.as_deref().unwrap_or("date_full") {
        "date_year" => y.to_string(),
        "date_quarter" => format!("Q{} {y}", (m - 1) / 3 + 1),
        "date_month" => format!("{month} {y}"),
        "text_comingsoon" => "Coming soon".into(),
        "text_tba" => "To be announced".into(),
        _ => format!("{d} {month} {y}"),
    }
}

/// The civil day Steam's catalog displays for a release timestamp, using
/// Pacific time. The result is a day index, suitable for UTC date formatting.
pub fn release_day(timestamp: u64) -> u64 {
    let (year, month, date) = ymd(timestamp);
    let weekday = ((timestamp / 86_400 + 4) % 7) as u32; // Sunday = 0
    let hour = (timestamp / 3600) % 24;
    let daylight = year >= 2007 && match month {
        3 => date >= 8 + weekday && (weekday != 0 || date > 14 || hour >= 10),
        4..=10 => true,
        11 => date <= weekday || (date <= 7 && weekday == 0 && hour < 9),
        _ => false,
    };
    timestamp.saturating_sub(if daylight { 7 * 3600 } else { 8 * 3600 }) / 86_400
}

/// Start of a catalog date in Unix seconds, for half-open API query ranges.
pub fn release_day_start(day: u64) -> u64 {
    let earliest = day * 86_400 + 7 * 3600;
    if release_day(earliest) == day { earliest } else { earliest + 3600 }
}

/// Unix seconds to (year, month, day) in UTC.
fn ymd(t: u64) -> (i64, u32, u32) {
    // Howard Hinnant's days-to-civil.
    let z = (t / 86_400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

#[cfg(test)]
mod release_tests {
    use super::{RawRelease, release_day, release_day_start, release_text, ymd};
    fn r(t: u64, display: &str, msg: Option<&str>) -> RawRelease {
        RawRelease { steam_release_date: Some(t), original_release_date: None, is_coming_soon: Some(true), custom_release_date_message: msg.map(String::from), coming_soon_display: Some(display.into()) }
    }
    #[test]
    fn words_due_dates_like_steam() {
        assert_eq!(ymd(1_700_000_000), (2023, 11, 14));
        assert_eq!(release_text(&r(1_700_000_000, "date_full", None)), "14 Nov 2023");
        assert_eq!(release_text(&r(1_700_000_000, "date_month", None)), "Nov 2023");
        assert_eq!(release_text(&r(1_700_000_000, "date_quarter", None)), "Q4 2023");
        assert_eq!(release_text(&r(1_700_000_000, "date_year", None)), "2023");
        assert_eq!(release_text(&r(1_700_000_000, "date_full", Some("Early 2027"))), "Early 2027");
        assert_eq!(release_text(&r(0, "date_full", None)), "Coming soon");
    }

    #[test]
    fn catalog_dates_use_pacific_midnight() {
        for timestamp in [1_797_040_276, 1_797_042_003] {
            assert_eq!(release_text(&r(timestamp, "date_full", None)), "11 Dec 2026");
            assert_eq!(release_day(timestamp), timestamp / 86_400 - 1);
        }
        for midnight in [1_797_062_400, 1_783_839_600, 1_772_956_800, 1_793_516_400] {
            assert_eq!(release_day_start(release_day(midnight)), midnight);
            assert_eq!(release_day(midnight - 1) + 1, release_day(midnight));
        }
    }
}

#[derive(Deserialize)]
struct RawRelated {
    #[serde(default)]
    demo_appid: Vec<AppId>,
}

#[derive(Deserialize)]
struct RawAssets {
    asset_url_format: Option<String>,
    header: Option<String>,
    main_capsule: Option<String>,
}

#[derive(Deserialize)]
struct RawPurchase {
    packageid: Option<u32>,
    final_price_in_cents: Option<String>,
    original_price_in_cents: Option<String>,
    discount_pct: Option<u8>,
    formatted_final_price: Option<String>,
    formatted_original_price: Option<String>,
    user_can_purchase_as_gift: Option<bool>,
    #[serde(default)]
    active_discounts: Vec<RawDiscount>,
}

#[derive(Deserialize)]
struct RawDiscount {
    discount_end_date: Option<u64>,
}

#[derive(Deserialize)]
struct RawReviews {
    summary_filtered: Option<RawSummary>,
}

#[derive(Deserialize)]
struct RawSummary {
    #[serde(default)]
    percent_positive: u32,
    #[serde(default)]
    review_score: u32,
    #[serde(default)]
    review_score_label: String,
    #[serde(default)]
    review_count: u64,
}

#[derive(Deserialize)]
struct RawPlatforms {
    #[serde(default)]
    windows: bool,
    #[serde(default)]
    mac: bool,
    #[serde(default)]
    steamos_linux: bool,
}

#[cfg(test)]
mod package_tests {
    use super::*;

    #[test]
    fn reads_package_ids_from_id() {
        // Trimmed from a real IStoreBrowseService/GetItems answer.
        let json = r#"{"response":{"store_items":[{"item_type":1,"id":244390,"success":1,"name":"Rust","appid":252490,"included_appids":[252490],"best_purchase_option":{"packageid":244390}}]}}"#;
        let r: GetPackages = serde_json::from_str(json).unwrap();
        let p = &r.response.store_items[0];
        assert_eq!((p.id, p.name.as_str(), p.included_appids.clone()), (244390, "Rust", vec![252490]));
    }
}
