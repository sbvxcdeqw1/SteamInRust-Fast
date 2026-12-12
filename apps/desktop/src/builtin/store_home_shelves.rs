//! Store home shelves. Artwork is loaded only as each shelf becomes visible.

use super::{Load, Store, View, feed::Kind, home::{shelf_frame, shelf_insets}};
use egui::{Align, CursorIcon, Label, Layout, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, vec2};
use extensions::Ctx;
use i18n::t;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use store::query::QueryItem;
use ui::{Theme, icons, widgets as w};

const DAY: u64 = 86_400;

fn near_viewport(ui: &Ui, t: &Theme) -> bool {
    ui.next_widget_position().y <= ui.clip_rect().bottom() + t.dense(320.0)
}

fn heading(ui: &mut Ui, t: &Theme, title: &str, action: &str) -> bool {
    let mut clicked = false;
    ui.horizontal_wrapped(|ui| {
        ui.label(w::heading_l(t, title, t.text));
        if !action.is_empty() {
            clicked = w::button(ui, t, Some(icons::CARET_RIGHT), action, w::Kind::Ghost, w::Size::Sm).clicked();
        }
    });
    ui.add_space(t.spacing.sm);
    clicked
}

impl Store {
    pub(super) fn home_shelves(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx) {
        ui.add_space(t.spacing.xl);
        if heading(ui, t, t!("Discounts and offers"), t!("All discounts")) {
            self.open(View::Feed(Kind::Specials));
        }
        let offers = if near_viewport(ui, t) { self.preview_feed(Kind::Specials, 16) } else { Vec::new() };
        self.card_shelf(ui, t, ctx, "home-offers", &offers);

        ui.add_space(t.spacing.xl);
        if heading(ui, t, t!("Release calendar"), t!("View calendar")) {
            self.open(View::Feed(Kind::Calendar));
        }
        let today = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() / DAY;
        if near_viewport(ui, t) {
            let releases = self.calendar_releases(today);
            self.calendar_shelf(ui, t, ctx, today, releases.as_deref());
        } else {
            self.calendar_shelf(ui, t, ctx, today, None);
        }

        if ctx.state.steam_id != 0 {
            ui.add_space(t.spacing.xl);
            if heading(ui, t, t!("Recommendations for you"), t!("Discovery queue")) {
                self.open(View::Discover);
            }
            let recommendations = if near_viewport(ui, t) { self.recommended_cards(ctx) } else { Vec::new() };
            if recommendations.is_empty() && matches!(ctx.state.discovery, Some(Err(_))) {
                ui.label(w::body_m(t, t!("Couldn't load your discovery queue"), t.text_dim));
            } else {
                self.card_shelf(ui, t, ctx, "home-recommendations", &recommendations);
            }

            let add_ons = if near_viewport(ui, t) { self.add_on_cards(ctx) } else { None };
            if !matches!(add_ons, Some(ref items) if items.is_empty()) {
                ui.add_space(t.spacing.xl);
                heading(ui, t, t!("Add-ons for your games"), "");
                self.card_shelf(ui, t, ctx, "home-dlc", &add_ons.unwrap_or_default());
            }
        }
    }

    fn recommended_cards(&mut self, ctx: &mut Ctx) -> Vec<QueryItem> {
        let Some(Ok(ids)) = self.queue_state(ctx) else { return Vec::new() };
        if self.home_recommendations.as_ref().is_none_or(|(key, _)| key != &ids) {
            let (api, lookup) = (self.api.clone(), ids.clone());
            self.home_recommendations = Some((ids, self.fetch(async move { api.items(&lookup).await })));
        }
        let Some((ids, slot)) = &self.home_recommendations else { return Vec::new() };
        match &*slot.lock().unwrap() {
            Load::Ready(items) => ids.iter().filter_map(|id| items.iter().find(|item| item.app_id == *id).cloned()).collect(),
            _ => Vec::new(),
        }
    }

    fn add_on_cards(&mut self, ctx: &Ctx) -> Option<Vec<QueryItem>> {
        let mut recent = Vec::new();
        if let Some(Ok(games)) = ctx.state.player_games.get(&ctx.state.steam_id) {
            recent.extend(games.iter().map(|g| (g.last_played, g.app_id)));
        }
        recent.extend(ctx.local.games.iter().map(|g| (g.last_played, g.app_id)));
        recent.sort_unstable_by(|a, b| b.cmp(a));
        let mut seen = HashSet::new();
        let games: Vec<_> = recent.into_iter().map(|(_, id)| id).filter(|id| self.owned.contains(id) && seen.insert(*id)).take(4).collect();
        if games.is_empty() {
            return Some(Vec::new());
        }
        if self.home_add_ons.as_ref().is_none_or(|(key, _)| key != &games) {
            let (api, lookup) = (self.api.clone(), games.clone());
            self.home_add_ons = Some((games, self.fetch(async move {
                let mut ids = Vec::new();
                for id in lookup {
                    if let Ok(game) = api.details(id).await {
                        ids.extend(game.dlc.into_iter().take(6));
                    }
                }
                let mut seen = HashSet::new();
                ids.retain(|id| seen.insert(*id));
                api.items(&ids).await
            })));
        }
        let (_, slot) = self.home_add_ons.as_ref()?;
        match &*slot.lock().unwrap() {
            Load::Ready(items) => Some(items.iter().filter(|item| !self.owned.contains(&item.app_id)).cloned().collect()),
            Load::Failed(_) => Some(Vec::new()),
            Load::Loading => None,
        }
    }

    fn card_shelf(&mut self, ui: &mut Ui, t: &Theme, ctx: &Ctx, key: &str, items: &[QueryItem]) {
        let gap = t.spacing.md;
        let (side, _) = shelf_insets(t);
        let available = (ui.available_width() - side * 2.0).max(1.0);
        let columns = ((available + gap) / (t.dense(188.0) + gap)).floor().clamp(1.0, 4.0) as usize;
        let width = ((available + gap) / columns as f32 - gap).max(1.0);
        let height = width * 0.53 + t.dense(56.0);
        let pages = items.len().div_ceil(columns).max(1);
        let (rect, change) = shelf_frame(ui, t, key, height, pages > 1);
        let page = self.shelf_page.entry(key.into()).or_default();
        *page = (*page).min(pages - 1).saturating_add_signed(change as isize).min(pages - 1);
        if !ui.is_rect_visible(rect) { return; }
        let from = *page * columns;
        let mut row = ui.new_child(UiBuilder::new().id_salt(key).max_rect(rect).layout(Layout::left_to_right(Align::Min)));
        row.spacing_mut().item_spacing.x = gap;
        for i in 0..columns {
            if let Some(item) = items.get(from + i) {
                if self.safe(item.app_id) == Some(true) {
                    self.shelf_tile(&mut row, t, ctx, item, width, true);
                } else {
                    let (tile, _) = row.allocate_exact_size(vec2(width, height), Sense::hover());
                    w::skeleton(&row, t, tile, t.corner_small());
                }
            } else if items.is_empty() {
                let (tile, _) = row.allocate_exact_size(vec2(width, height), Sense::hover());
                w::skeleton(&row, t, tile, t.corner_small());
            }
        }
    }

    fn calendar_releases(&mut self, today: u64) -> Option<Arc<[QueryItem]>> {
        let monday = today.saturating_sub((today + 3) % 7);
        if self.home_calendar.as_ref().is_none_or(|(week, hidden, _)| *week != monday || hidden.iter().ne(self.hidden.iter())) {
            let api = self.api.clone();
            let hidden: Vec<_> = self.hidden.iter().copied().collect();
            let request_hidden = hidden.clone();
            let slot = self.fetch(async move {
                let period = |offset, days| {
                    let start = monday.saturating_add_signed(offset);
                    api.dated_games(store::query::release_day_start(start), store::query::release_day_start(start + days), &request_hidden)
                };
                // Split this week so a busy launch day cannot fill the whole result page.
                let (a, b, c, d, e, f) = tokio::join!(
                    period(-14, 7u64), period(-7, 7), period(0, 4), period(4, 3), period(7, 7), period(14, 7),
                );
                let mut releases = Vec::new();
                let mut failed = None;
                for result in [a, b, c, d, e, f] {
                    match result {
                        Ok(items) => releases.extend(items),
                        Err(error) => failed = Some(error),
                    }
                }
                if releases.is_empty() {
                    if let Some(error) = failed {
                        return Err(error);
                    }
                }
                Ok(Arc::from(releases))
            });
            self.home_calendar = Some((monday, hidden, slot));
        }
        let (_, _, slot) = self.home_calendar.as_ref()?;
        match &*slot.lock().unwrap() {
            Load::Ready(items) => return Some(Arc::clone(items)),
            Load::Loading => return None,
            Load::Failed(_) => {}
        }
        let mut releases = self.preview_feed(Kind::Weekly, 20);
        releases.extend(self.preview_feed(Kind::Calendar, 24));
        Some(Arc::from(releases))
    }

    fn calendar_shelf(&mut self, ui: &mut Ui, t: &Theme, ctx: &Ctx, today: u64, items: Option<&[QueryItem]>) {
        let key = "home-release-days";
        let gap = t.spacing.sm;
        let (side, _) = shelf_insets(t);
        let available = (ui.available_width() - side * 2.0).max(1.0);
        let fit = ((available + gap) / (t.dense(169.0) + gap)).floor().clamp(1.0, 5.0) as usize;
        let columns = ((fit - 1) / 2) * 2 + 1;
        let width = ((available + gap) / columns as f32 - gap).max(1.0);
        let height = width * 0.93 + t.dense(70.0);
        let mut days = BTreeMap::<u64, Vec<&QueryItem>>::new();
        let mut seen = HashSet::new();
        for item in items.unwrap_or_default() {
            if item.released != 0 && seen.insert(item.app_id) {
                days.entry(store::query::release_day(item.released)).or_default().push(item);
            }
        }
        if days.is_empty() {
            if items.is_some() {
                ui.label(w::body_m(t, t!("No dated releases found"), t.text_dim));
                return;
            }
            let (rect, _) = shelf_frame(ui, t, key, height, false);
            if ui.is_rect_visible(rect) {
                w::skeleton(ui, t, rect, t.corner_small());
            }
            return;
        }

        let days: Vec<_> = days.into_iter().collect();
        let today_index = days.partition_point(|(day, _)| *day < today);
        let (pages, initial) = calendar_pages(today_index, days.len(), columns);
        let (rect, change) = shelf_frame(ui, t, key, height, pages.len() > 1);
        let current = initial.saturating_add_signed(self.calendar_page_shift).min(pages.len() - 1);
        let page = (current as isize + change as isize).rem_euclid(pages.len() as isize) as usize;
        if ui.is_rect_visible(rect) {
            let visible_days = &days[pages[page]..][..days.len().min(columns)];
            let row_width = (width + gap) * visible_days.len() as f32 - gap;
            let row_rect = egui::Rect::from_center_size(rect.center(), vec2(row_width, height));
            let mut row = ui.new_child(UiBuilder::new().id_salt(key).max_rect(row_rect).layout(Layout::left_to_right(Align::Min)));
            row.spacing_mut().item_spacing.x = gap;
            for (day, games) in visible_days {
                let mut games = games.clone();
                games.sort_by_key(|item| (!wished(ctx, item.app_id), !self.owned.contains(&item.app_id)));
                let (tile, _) = row.allocate_exact_size(vec2(width, height), Sense::hover());
                self.calendar_day(&mut row, t, ctx, tile, *day, today, &games);
            }
        }
        let selected = if pages.len() > 1 {
            ui.add_space(t.spacing.sm);
            let gap = t.spacing.sm + 2.0;
            let segment_width = ((ui.available_width() + gap) / pages.len() as f32 - gap)
                .clamp(t.dense(8.0), t.dense(35.0));
            w::pager(ui, t, pages.len(), page, 1.0, segment_width)
        } else {
            None
        };
        if let Some(target) = selected.or((change != 0).then_some(page)) {
            self.calendar_page_shift = target as isize - initial as isize;
            ui.ctx().request_repaint();
        }
    }

    fn calendar_day(&mut self, ui: &mut Ui, t: &Theme, ctx: &Ctx, rect: Rect, day: u64, today: u64, games: &[&QueryItem]) {
        let current = day == today;
        let accent = if day > today { t.accent_2 } else { t.accent };
        let blend = if current { 0.19 } else if day > today { 0.10 } else { 0.04 };
        let fill = w::mix(t.raised, accent, blend);
        let border = if current { w::mix(t.border, accent, 0.55) } else { t.border };
        ui.painter().rect(rect, t.corner_small(), fill, Stroke::new(1.0, border), StrokeKind::Inside);

        let mut col = ui.new_child(UiBuilder::new().id_salt(day).max_rect(rect.shrink(t.spacing.sm)).layout(Layout::top_down(Align::Center)));
        let width = col.available_width();
        let label = if current { t!("Today").to_string() } else { ui::date(day * DAY) };
        col.label(w::heading_s(t, label, if current { accent } else { t.text }));
        col.add_space(t.spacing.xs);
        for item in games.iter().take(2) {
            self.shelf_tile(&mut col, t, ctx, item, width, false);
        }
        if games.len() > 2 {
            let n = games.len() - 2;
            let button = w::button(&mut col, t, None, &t!("+{n} more games", n = n), w::Kind::Ghost, w::Size::Sm);
            egui::Popup::menu(&button).show(|ui| {
                egui::ScrollArea::vertical().max_height(t.dense(280.0)).show(ui, |ui| {
                    for item in games.iter().skip(2) {
                        if self.safe(item.app_id) == Some(true)
                            && w::button(ui, t, None, &item.name, w::Kind::Ghost, w::Size::Sm).clicked()
                        {
                            self.open(View::App(item.app_id));
                            ui.close();
                        }
                    }
                });
            });
        }
    }

    fn shelf_tile(&mut self, ui: &mut Ui, t: &Theme, ctx: &Ctx, item: &QueryItem, width: f32, price: bool) {
        ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(width);
            let (art, hit) = ui.allocate_exact_size(vec2(width, width * if price { 0.53 } else { 0.465 }), Sense::click());
            if self.safe(item.app_id) != Some(true) {
                w::skeleton(ui, t, art, t.corner_small());
                return;
            }
            w::image_or_skeleton(ui, t, art, &item.header, t.corner_small());
            hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &item.name));
            if self.owned.contains(&item.app_id) {
                super::in_library_badge(ui, t, art);
            } else if wished(ctx, item.app_id) {
                if price {
                    ui.painter().text(art.left_top() + vec2(7.0, 7.0), egui::Align2::LEFT_TOP, icons::HEART, w::font(t.dense(18.0)), t.accent);
                } else {
                    let fg = t.text_on(t.accent);
                    let label = ui.painter().layout_no_wrap(t!("In wishlist").into(), t.typography.caption.font(), fg);
                    let badge = Rect::from_min_size(art.min + vec2(t.spacing.sm, t.spacing.sm), label.size() + vec2(14.0, 8.0));
                    ui.painter().rect_filled(badge, t.corner_small(), t.accent);
                    ui.painter().galley(badge.min + vec2(7.0, 4.0), label, fg);
                }
            }
            if hit.hovered() || hit.has_focus() {
                ui.painter().rect_stroke(art, t.corner_small(), egui::Stroke::new(1.5, t.text), egui::StrokeKind::Inside);
            }
            let hit = hit.on_hover_cursor(CursorIcon::PointingHand);
            super::feed::game_hover_preview(t, item, &hit);
            if hit.clicked() {
                self.open(View::App(item.app_id));
            }
            if price {
                ui.add(Label::new(w::body_m(t, &item.name, t.text)).truncate());
                if let Some(price) = item.formatted_price.as_deref().or_else(|| item.is_free.then(|| t!("Free"))) {
                    w::price_tag(ui, t, price, item.formatted_original.as_deref(), item.price.discount.min(100) as u8);
                }
            }
        });
    }
}

fn wished(ctx: &Ctx, id: u32) -> bool {
    ctx.state.wishlist.as_ref().is_some_and(|wish| wish.iter().any(|(app, _)| *app == id))
}

/// Center the initial day when possible; clamp it to a full shelf at either end.
fn calendar_pages(today_index: usize, days: usize, columns: usize) -> (Vec<usize>, usize) {
    let last = days.saturating_sub(columns);
    let center = today_index.saturating_sub(columns / 2).min(last);
    let mut pages: Vec<_> = std::iter::successors(Some(center), |&start| {
        (start > 0).then(|| start.saturating_sub(columns))
    }).collect();
    pages.reverse();
    let initial = pages.len() - 1;
    pages.extend(std::iter::successors(Some(center), |&start| {
        (start < last).then(|| (start + columns).min(last))
    }).skip(1));
    (pages, initial)
}

#[cfg(test)]
mod tests {
    use super::calendar_pages;

    #[test]
    fn centered_calendar_keeps_the_first_and_last_page() {
        assert_eq!(calendar_pages(5, 15, 5), (vec![0, 3, 8, 10], 1));
        assert_eq!(calendar_pages(0, 3, 5), (vec![0], 0));
        assert_eq!(calendar_pages(6, 7, 5), (vec![0, 2], 1));
        assert_eq!(calendar_pages(0, 7, 5), (vec![0, 2], 0));
    }
}
