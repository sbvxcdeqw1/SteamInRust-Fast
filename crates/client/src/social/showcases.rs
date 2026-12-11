use super::{COMMUNITY, Web, between};
use crate::feed::{after_div, div_inner, tag_of};
use crate::hub::{decode, strip_tags};
use model::{ProfileShowcase, ProfileShowcaseImage, SteamId, art};
use serde_json::Value;
use std::sync::OnceLock;
use std::time::Duration;
use proto::{EProfileCustomizationType as Kind, ProfileCustomization};

fn public_http() -> &'static reqwest::Client {
    static PUBLIC: OnceLock<reqwest::Client> = OnceLock::new();
    PUBLIC.get_or_init(reqwest::Client::new)
}

pub async fn profile_showcases(web: Option<&Web>, id: SteamId, language: &str, replay: Option<(u32, usize)>) -> Result<Vec<ProfileShowcase>, String> {
    let profile = format!("{COMMUNITY}/profiles/{id}/");
    let client = match web { Some(web) => &web.http, None => public_http() };
    let fetch = |url: String| async {
        client.get(url).query(&[("l", language)]).timeout(Duration::from_secs(10))
            .send().await?.error_for_status()?.text().await
    };
    let replay_url = replay.map(|(year, _)| format!("https://store.steampowered.com/replay/{id}/{year}"));
    let (page, review) = tokio::join!(fetch(profile.clone()), async {
        match &replay_url {
            Some(url) => fetch(url.clone()).await.ok(),
            None => None,
        }
    });
    let page = page.map_err(|error| error.to_string())?;
    let mut showcases = parse_showcases(&page, &profile);
    if showcases.is_empty() && page.contains("profile_private_info") {
        return Err("This profile is private".into());
    }
    if showcases.is_empty() && !page.contains("profile_header") {
        return Err("Steam did not return a profile page".into());
    }
    if let (Some((year, position)), Some(url)) = (replay, replay_url) {
        let card = review.as_deref().map(parse_replay).unwrap_or_default();
        merge_replay(&mut showcases, card, year, position, url);
    }
    Ok(showcases)
}

pub(crate) async fn load_showcase_replay(showcases: &mut Vec<ProfileShowcase>, id: SteamId, language: &str, (year, position): (u32, usize)) {
    let url = format!("https://store.steampowered.com/replay/{id}/{year}");
    let Ok(page) = async {
        public_http().get(&url).query(&[("l", language)]).timeout(Duration::from_secs(8))
            .send().await?.error_for_status()?.text().await
    }.await else { return };
    let card = parse_replay(&page);
    if !card.stats.is_empty() || !card.images.is_empty() {
        merge_replay(showcases, card, year, position, url);
    }
}

pub(crate) fn showcase_replay(slots: &[ProfileCustomization]) -> Option<(u32, usize)> {
    slots.iter().filter(|custom| custom.active.unwrap_or(true)).enumerate().find_map(|(position, custom)| {
        if custom.customization_type() != Kind::KEProfileCustomizationTypeReplay {
            return None;
        }
        custom.slots.iter().find_map(|slot| slot.replay_year.filter(|year| *year != 0)).map(|year| (year, position))
    })
}

pub(crate) async fn showcases_from_slots(conn: &net::Connection, id: SteamId, language: &str, slots: &[ProfileCustomization]) -> Vec<ProfileShowcase> {
    let mut ids: Vec<_> = slots.iter().filter(|s| s.active.unwrap_or(true))
        .flat_map(|group| group.slots.iter().filter_map(|s| s.publishedfileid.filter(|id| *id != 0))).collect();
    ids.sort_unstable();
    ids.dedup();
    let records = if ids.is_empty() {
        Vec::new()
    } else {
        tokio::time::timeout(Duration::from_secs(6), crate::hub::details(conn, ids, language, true))
            .await.ok().and_then(Result::ok).unwrap_or_default()
    };
    let profile = format!("{COMMUNITY}/profiles/{id}/");
    slots.iter().filter(|group| group.active.unwrap_or(true)).filter_map(|group| {
        let (label, media) = match group.customization_type() {
            Kind::KEProfileCustomizationTypeScreenshotShowcase => ("Screenshot Showcase", true),
            Kind::KEProfileCustomizationTypeArtworkShowcase => ("Artwork Showcase", true),
            Kind::KEProfileCustomizationTypeSingleArtworkShowcase => ("Featured Artwork Showcase", true),
            Kind::KEProfileCustomizationTypeWorkshopItem | Kind::KEProfileCustomizationTypeMyWorkshop => ("Workshop Showcase", false),
            Kind::KEProfileCustomizationTypeFavoriteGame => ("Favorite Game", false),
            Kind::KEProfileCustomizationTypeCustomText => ("Custom Info Box", false),
            _ => return None,
        };
        let mut card = ProfileShowcase { title: label.into(), media, link: Some(profile.clone()), ..Default::default() };
        for slot in &group.slots {
            if group.customization_type() == Kind::KEProfileCustomizationTypeFavoriteGame && slot.appid() != 0 {
                let name = slot.title().trim();
                if !name.is_empty() {
                    card.game = Some((slot.appid(), name.into()));
                }
            }
            if group.customization_type() == Kind::KEProfileCustomizationTypeCustomText {
                card.summary = strip_tags(slot.notes()).chars().take(500).collect();
            }
            if let Some(record) = records.iter().find(|r| r.result() == 1 && r.publishedfileid() == slot.publishedfileid()) {
                let resource = if media { [record.image_url(), record.preview_url(), record.file_url()] }
                    else { [record.preview_url(), record.image_url(), ""] };
                if let Some(image) = resource.into_iter().find_map(steam_url) {
                    card.images.push(ProfileShowcaseImage {
                        image: crate::hub::ugc_preview(&image, if media && card.images.is_empty() { 840 } else { 360 }).unwrap_or(image),
                        label: record.title().to_string(),
                        link: Some(format!("{COMMUNITY}/sharedfiles/filedetails/?id={}", record.publishedfileid())),
                        ..Default::default()
                    });
                }
            }
        }
        has_showcase_content(&card).then_some(card)
    }).collect()
}

fn has_showcase_content(card: &ProfileShowcase) -> bool {
    card.game.is_some() || !card.images.is_empty() || !card.stats.is_empty() || !card.summary.trim().is_empty()
}

fn merge_replay(showcases: &mut Vec<ProfileShowcase>, mut card: ProfileShowcase, year: u32, position: usize, url: String) {
    let year_text = year.to_string();
    card.link = Some(url);
    if let Some(existing) = showcases.iter_mut().find(|item| {
        item.title.split(|c: char| !c.is_ascii_digit()).any(|part| part == year_text)
            && item.title.to_ascii_lowercase().contains("steam")
            && item.game.is_none()
    }) {
        if card.stats.is_empty() && card.images.is_empty() {
            existing.link = card.link;
        } else {
            card.title = std::mem::take(&mut existing.title);
            *existing = card;
        }
    } else {
        card.title = format!("Steam Replay {year}");
        showcases.insert(position.min(showcases.len()), card);
    }
}

fn text_at(html: &str, class: &str) -> String {
    div_inner(html, class).map(strip_tags).unwrap_or_default()
}

fn attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    between(tag, &format!(" {name}=\""), "\"")
}

fn steam_url(raw: &str) -> Option<String> {
    let url = reqwest::Url::parse(&decode(raw)).ok()?;
    let host = url.host_str()?;
    (url.scheme() == "https" && url.username().is_empty() && url.password().is_none()
        && (host == "steamcommunity.com" || host == "store.steampowered.com"
            || host == "steamstatic.com" || host.ends_with(".steamstatic.com")
            || host == "images.steamusercontent.com" || host == "steamuserimages-a.akamaihd.net")
        && url.port().is_none())
        .then(|| url.to_string())
}

fn parse_showcases(html: &str, profile: &str) -> Vec<ProfileShowcase> {
    let mut area = div_inner(html, "profile_customization_area").unwrap_or_default();
    let mut out = Vec::new();
    while let Some(block) = div_inner(area, "profile_customization") {
        area = after_div(area, "profile_customization");
        if tag_of(block, "profile_recentgame_header").is_some() {
            continue;
        }
        let title = text_at(block, "profile_customization_header");
        let Some(body) = div_inner(block, "profile_customization_block") else { continue };
        if title.is_empty() || body.trim().is_empty() {
            continue;
        }
        let mut card = ProfileShowcase { title, link: Some(profile.to_string()), ..Default::default() };
        let mut stats = body;
        while let Some(stat) = div_inner(stats, "showcase_stat") {
            let (label, value) = (text_at(stat, "label"), text_at(stat, "value"));
            if !label.is_empty() && !value.is_empty() {
                card.stats.push((label, value));
            }
            stats = after_div(stats, "showcase_stat");
        }
        if tag_of(body, "favoritegame_showcase").is_some() {
            let title_html = div_inner(body, "showcase_item_detail_title").unwrap_or_default();
            let app = between(title_html, "https://steamcommunity.com/app/", "\"").and_then(|id| id.trim_end_matches('/').parse().ok());
            card.game = app.map(|id| (id, strip_tags(title_html)));
            card.summary = text_at(body, "game_info_achievement_summary");
            card.images = showcase_images(div_inner(body, "achievement_icons").unwrap_or_default(), Some("game_info_achievement"));
        } else if let Some(media) = div_inner(body, "screenshot_showcase") {
            card.media = true;
            card.summary = text_at(media, "screenshot_showcase_itemname");
            let mut slots = media;
            while card.images.len() < 4 {
                let Some(slot) = div_inner(slots, "showcase_slot") else { break };
                if let Some(mut item) = first_image(slot) {
                    if let Some(large) = crate::hub::ugc_preview(&item.image, if card.images.is_empty() { 840 } else { 360 }) {
                        item.image = large;
                    }
                    card.images.push(item);
                }
                slots = after_div(slots, "showcase_slot");
            }
        } else if tag_of(body, "workshop_showcase_item").is_some() {
            let mut items = body;
            while card.images.len() < 12 {
                let Some(slot) = div_inner(items, "workshop_showcase_item") else { break };
                if let Some(mut image) = tag_of(slot, "workshop_showcase_item_image").and_then(image_tag) {
                    image.link = between(slot, "href=\"", "\"").and_then(steam_url);
                    card.images.push(image);
                }
                items = after_div(items, "workshop_showcase_item");
            }
        } else if tag_of(body, "achievement_showcase").is_some() {
            card.images = showcase_images(body, Some("showcase_achievement"));
        } else if tag_of(body, "awards_showcase").is_some() {
            card.images = showcase_images(body, Some("showcase_award"));
        } else {
            card.images = showcase_images(body, None);
            if card.images.is_empty() && card.stats.is_empty() {
                card.summary = strip_tags(body).chars().take(500).collect();
            }
        }
        if has_showcase_content(&card) {
            out.push(card);
        }
    }
    out
}

fn showcase_images(mut html: &str, class: Option<&str>) -> Vec<ProfileShowcaseImage> {
    let mut images = Vec::new();
    if let Some(class) = class {
        while images.len() < 24 {
            let (Some(tag), Some(body)) = (tag_of(html, class), div_inner(html, class)) else { break };
            if let Some(mut item) = first_image(body) {
                let tooltip = attr(tag, "data-tooltip-html").or_else(|| attr(tag, "data-tooltip-text")).map(decode).unwrap_or_default();
                let name = text_at(&tooltip, "achievement_tooltip_name");
                let percent = text_at(&tooltip, "achievement_tooltip_percent");
                item.label = if name.is_empty() { strip_tags(&tooltip) } else { [name, percent].join(" ").trim().to_string() };
                item.caption = text_at(body, "showcase_award_count");
                images.push(item);
            }
            html = after_div(html, class);
        }
    } else {
        images.extend(html.split("<img").skip(1).filter_map(|img| image_tag(img.split_once('>')?.0)).take(24));
    }
    images
}

fn image_tag(tag: &str) -> Option<ProfileShowcaseImage> {
    let image = ["data-src", "data-delayed-image", "src"].into_iter().filter_map(|name| attr(tag, name)).find_map(steam_url)?;
    Some(ProfileShowcaseImage { image, label: attr(tag, "alt").map(decode).unwrap_or_default(), ..Default::default() })
}

fn first_image(body: &str) -> Option<ProfileShowcaseImage> {
    let tag = body.split_once("<img")?.1.split_once('>')?.0;
    let mut item = image_tag(tag)?;
    item.link = between(body, "href=\"", "\"").and_then(steam_url);
    Some(item)
}

fn parse_replay(html: &str) -> ProfileShowcase {
    let mut card = ProfileShowcase::default();
    let Some(value) = html.match_indices("data-yearinreview_").find_map(|(start, _)| {
        let (key, tail) = html[start..].split_once("=\"")?;
        let (account, year) = key.strip_prefix("data-yearinreview_")?.split_once('_')?;
        account.parse::<u32>().ok()?;
        year.parse::<u32>().ok()?;
        serde_json::from_str::<Value>(&decode(tail.split_once('"')?.0)).ok()
    }) else { return card };
    let data = &value["playtime_stats"];
    if let Some(games) = data["game_summary"].as_array() {
        let games = games.iter().filter(|game| ["demo", "playtest"].iter().all(|field| game[field].as_u64().unwrap_or(0) == 0));
        card.stats.push(("Games played".into(), games.clone().count().to_string()));
        card.stats.push(("New games".into(), games.filter(|game| game["new_this_year"].as_u64() == Some(1)).count().to_string()));
    }
    for (label, value) in [("Sessions played", &data["total_stats"]["total_sessions"]), ("Achievements unlocked", &data["summary_stats"]["total_achievements"])] {
        if let Some(value) = value.as_u64() {
            card.stats.push((label.into(), value.to_string()));
        }
    }
    if let Some(games) = data["games"].as_array() {
        card.images.extend(games.iter().filter_map(|game| {
            let id = u32::try_from(game["appid"].as_u64()?).ok()?;
            let share = game["stats"]["total_playtime_percentagex100"].as_u64()?;
            Some(ProfileShowcaseImage {
                image: art::capsule(id),
                caption: if (1..50).contains(&share) { "<1%".into() } else { format!("{}%", (share + 50) / 100) },
                link: Some(format!("https://store.steampowered.com/app/{id}/")),
                portrait: true,
                ..Default::default()
            })
        }).take(5));
    }
    card
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_empty_workshop_slot_and_uses_only_the_workshop_art() {
        let html = r#"<div class="profile_customization_area">
            <div class="profile_customization"><div class="profile_customization_header">Workshop Showcase</div>
                <div class="profile_customization_block"><div class="showcase_slot"></div></div></div>
            <div class="profile_customization"><div class="profile_customization_header">Workshop Showcase</div>
                <div class="profile_customization_block"><div class="workshop_showcase_item showcase_slot">
                    <a href="https://steamcommunity.com/sharedfiles/filedetails/?id=123">
                    <img class="workshop_showcase_item_image" src="https://images.steamusercontent.com/ugc/1/ABC/"></a>
                    <img src="https://community.akamai.steamstatic.com/app_icon.jpg">
                </div></div></div></div>"#;
        let cards = parse_showcases(html, "https://steamcommunity.com/profiles/1/");
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].images.len(), 1);
        assert_eq!(cards[0].images[0].image, "https://images.steamusercontent.com/ugc/1/ABC/");
        assert_eq!(cards[0].images[0].link.as_deref(), Some("https://steamcommunity.com/sharedfiles/filedetails/?id=123"));
    }

    #[test]
    fn screenshot_showcase_keeps_primary_and_side_images_with_links() {
        let html = r#"<div class="profile_customization_area"><div class="profile_customization">
            <div class="profile_customization_header">Screenshot Showcase</div>
            <div class="profile_customization_block"><div class="screenshot_showcase">
                <div class="screenshot_showcase_primary showcase_slot">
                    <a href="https://steamcommunity.com/sharedfiles/filedetails/?id=123">
                        <img src="https://images.steamusercontent.com/ugc/1/ABC/?imw=361&amp;imh=506&amp;impolicy=Letterbox">
                    </a><div class="screenshot_showcase_itemname">Game title</div>
                    <img src="https://community.akamai.steamstatic.com/icon_rate.png">
                </div>
                <div class="screenshot_showcase_smallscreenshot showcase_slot">
                    <a href="https://steamcommunity.com/sharedfiles/filedetails/?id=456">
                        <img src="https://images.steamusercontent.com/ugc/2/DEF/?imw=57">
                    </a>
                </div>
            </div></div></div></div>"#;
        let cards = parse_showcases(html, "https://steamcommunity.com/profiles/1/");
        assert_eq!(cards.len(), 1);
        assert!(cards[0].media);
        assert_eq!(cards[0].summary, "Game title");
        assert_eq!(cards[0].images.len(), 2);
        assert_eq!(cards[0].images[0].image, "https://images.steamusercontent.com/ugc/1/ABC/?imw=840&ima=fit");
        assert_eq!(cards[0].images[0].link.as_deref(), Some("https://steamcommunity.com/sharedfiles/filedetails/?id=123"));
        assert_eq!(cards[0].images[1].image, "https://images.steamusercontent.com/ugc/2/DEF/?imw=360&ima=fit");
    }

    #[test]
    fn replay_replaces_the_rendered_community_showcase() {
        let mut cards = vec![
            ProfileShowcase { title: "Любимая игра".into(), ..Default::default() },
            ProfileShowcase { title: "Итоги Steam 2025 года".into(), summary: "28 Запущенные игры".into(), ..Default::default() },
        ];
        let replay = ProfileShowcase { stats: vec![("Games played".into(), "28".into())], ..Default::default() };
        merge_replay(&mut cards, replay, 2025, 1, "https://store.steampowered.com/replay/1/2025".into());
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[1].title, "Итоги Steam 2025 года");
        assert_eq!(cards[1].stats[0].1, "28");
        assert!(cards[1].summary.is_empty());
    }
}
