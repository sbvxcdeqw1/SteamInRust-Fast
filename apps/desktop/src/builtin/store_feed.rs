use super::{AppId, Load, Shared, Store, Theme, Ui, View, icons, pos2, t, vec2, w};
use egui::{Align, CursorIcon, Label, Layout, Rect, Sense, UiBuilder};
use std::collections::HashSet;
use std::time::{SystemTime, UNIX_EPOCH};
use store::query::{Filters, QueryItem, Sort};

const BROWSE_BATCH: u32 = 48;
const SEARCH_BATCH: u32 = 25;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) enum Kind {
    Catalog,
    Trending,
    TopSellers,
    Specials,
    Weekly,
    Calendar,
    Free,
    Search(String),
}

impl Kind {
    pub(super) const HOME_TABS: [Self; 7] = [
        Self::Trending, Self::TopSellers, Self::Calendar, Self::Specials, Self::Free, Self::Weekly, Self::Catalog,
    ];

    pub(super) fn arg(&self) -> &'static str {
        match self {
            Self::Catalog => "catalog",
            Self::Trending => "trending",
            Self::TopSellers => "top-sellers",
            Self::Specials => "specials",
            Self::Weekly => "weekly",
            Self::Calendar => "calendar",
            Self::Free => "free",
            Self::Search(_) => "search",
        }
    }

    pub(super) fn title(&self) -> String {
        match self {
            Self::Catalog => t!("Game catalog").into(),
            Self::Trending => t!("Popular new releases").into(),
            Self::TopSellers => t!("Top sellers").into(),
            Self::Specials => t!("Specials").into(),
            Self::Weekly => t!("Games of the week").into(),
            Self::Calendar => t!("Release calendar").into(),
            Self::Free => t!("Popular free games").into(),
            Self::Search(q) => t!("Results for “{q}”", q = q),
        }
    }

    pub(super) fn tab_title(&self) -> String {
        if *self == Self::Calendar { t!("Coming Soon").into() } else { self.title() }
    }

    fn batch_size(&self) -> u32 {
        match self {
            Self::Calendar | Self::Search(_) => SEARCH_BATCH,
            _ => BROWSE_BATCH,
        }
    }
}

#[derive(Default)]
pub(super) struct Feed {
    items: Vec<QueryItem>,
    seen: HashSet<AppId>,
    hidden: Vec<u32>,
    next: u32,
    exhausted: bool,
    empty_pages: u8,
    pending: Option<Shared<(Vec<QueryItem>, u64)>>,
    error: Option<String>,
}

impl Feed {
    fn receive(&mut self, batch: u32) {
        let Some(slot) = &self.pending else { return };
        let result = {
            let mut slot = slot.lock().unwrap();
            if matches!(*slot, Load::Loading) {
                return;
            }
            std::mem::replace(&mut *slot, Load::Loading)
        };
        self.pending = None;
        match result {
            Load::Ready((items, total)) => {
                let before = self.items.len();
                self.items.extend(items.into_iter().filter(|item| self.seen.insert(item.app_id)));
                self.empty_pages = if before == self.items.len() { self.empty_pages + 1 } else { 0 };
                self.next += batch;
                self.exhausted = u64::from(self.next) >= total || self.empty_pages >= 3;
            }
            Load::Failed(message) => self.error = Some(message),
            Load::Loading => unreachable!(),
        }
    }
}

impl Store {
    fn take_feed(&mut self, kind: &Kind) -> Feed {
        let hidden: Vec<_> = self.hidden.iter().copied().collect();
        let mut feed = self.feeds.remove(kind).filter(|feed| feed.hidden == hidden)
            .unwrap_or_else(|| Feed { hidden, ..Default::default() });
        feed.receive(kind.batch_size());
        feed
    }

    fn load_feed(&self, kind: &Kind, feed: &mut Feed) {
        if feed.pending.is_some() || feed.exhausted || feed.error.is_some() {
            return;
        }
        let (api, kind, hidden, start) = (self.api.clone(), kind.clone(), feed.hidden.clone(), feed.next);
        feed.pending = Some(self.fetch(async move {
            match kind {
                Kind::Calendar => api.search_page("", true, &hidden, start).await,
                Kind::Search(term) => api.search_page(&term, false, &hidden, start).await,
                Kind::Catalog | Kind::Trending | Kind::TopSellers | Kind::Specials | Kind::Free => {
                    let sort = match kind {
                        Kind::Trending => Sort::NewAndTrending,
                        Kind::TopSellers | Kind::Specials | Kind::Free => Sort::TopSellers,
                        _ => Sort::Popular,
                    };
                    let filters = Filters { sort, only_discounted: kind == Kind::Specials, only_free: kind == Kind::Free, hidden_descriptors: hidden, ..Default::default() };
                    api.query(&filters, start, BROWSE_BATCH).await
                }
                Kind::Weekly => {
                    let filters = Filters { sort: Sort::NewAndTrending, hidden_descriptors: hidden, ..Default::default() };
                    let (mut items, _) = api.query(&filters, 0, BROWSE_BATCH).await?;
                    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
                    let since = now.saturating_sub(7 * 86_400);
                    items.retain(|item| !item.coming_soon && (since..=now).contains(&item.released));
                    Ok((items, 0))
                }
            }
        }));
    }

    pub(super) fn feed_page(&mut self, ui: &mut Ui, theme: &Theme, kind: Kind) {
        ui.label(w::heading_l(theme, kind.title(), theme.text));
        self.feed_rows(ui, theme, kind);
    }

    pub(super) fn preview_feed(&mut self, kind: Kind, limit: usize) -> Vec<QueryItem> {
        let mut feed = self.take_feed(&kind);
        if feed.items.is_empty() {
            self.load_feed(&kind, &mut feed);
        }
        let items = feed.items.iter().take(limit).cloned().collect();
        self.feeds.insert(kind, feed);
        items
    }

    pub(super) fn feed_rows(&mut self, ui: &mut Ui, theme: &Theme, kind: Kind) {
        self.feed_list(ui, theme, kind, false);
    }

    pub(super) fn feed_list(&mut self, ui: &mut Ui, theme: &Theme, kind: Kind, home: bool) {
        let mut feed = self.take_feed(&kind);
        if kind == Kind::Weekly {
            ui.label(w::body_m(theme, t!("Trending Steam releases from the last 7 days"), theme.text_dim));
        }
        ui.add_space(theme.spacing.sm);
        let gap = theme.spacing.sm;
        let available = ui.available_width();
        let preview = if home && available >= theme.dense(820.0) { (available * 0.30).min(theme.dense(388.0)) } else { 0.0 };
        let cols = if home { 1 } else { (((available + gap) / (theme.dense(560.0) + gap)).floor() as usize).clamp(1, 4) };
        let list_width = available - if preview > 0.0 { preview + gap } else { 0.0 };
        let cell = ((list_width + gap) / cols as f32 - gap).max(1.0);
        let row_height = theme.dense(if home || cols > 1 { 86.0 } else { 72.0 });
        let pitch = row_height + gap;
        let clip = ui.clip_rect();
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let top = ui.next_widget_position().y;
            let len = feed.items.len().div_ceil(cols);
            let first = (((clip.top() - top) / pitch).floor() as usize).min(len);
            let last = (((clip.bottom() - top) / pitch).ceil() as usize).clamp(first, len);
            ui.add_space(first as f32 * pitch);
            for row in first..last {
                let items = &feed.items[row * cols..((row + 1) * cols).min(feed.items.len())];
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for item in items {
                        let Some(response) = game_row(ui, theme, item, cell, row_height) else { continue };
                        game_hover_preview(theme, item, &response);
                        if response.clicked() {
                            self.open(View::App(item.app_id));
                        }
                    }
                });
                ui.add_space(gap);
            }
            ui.add_space((len - last) as f32 * pitch);
        });
        let tail = ui.next_widget_position().y;
        if tail <= clip.bottom() + 3.0 * pitch || (feed.next == 0 && kind != Kind::Catalog) {
            self.load_feed(&kind, &mut feed);
        }
        if let Some(message) = &feed.error {
            w::empty(ui, theme, icons::WARNING, t!("The store didn't load"), message);
            if w::button(ui, theme, Some(icons::REFRESH), t!("Try again"), w::Kind::Secondary, w::Size::Sm).clicked() {
                feed.error = None;
                self.load_feed(&kind, &mut feed);
            }
        } else if feed.pending.is_some() || !feed.exhausted {
            let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), row_height), Sense::hover());
            if ui.is_rect_visible(rect) {
                w::skeleton(ui, theme, rect, theme.corner_small());
            }
        } else if feed.items.is_empty() {
            ui.label(w::body_m(theme, t!("No results"), theme.text_dim));
        }
        self.feeds.insert(kind, feed);
    }

}

pub(super) fn game_hover_preview(t: &Theme, item: &QueryItem, response: &egui::Response) {
    if !response.hovered() || response.ctx.input(|i| i.pointer.any_down() || i.smooth_scroll_delta != egui::Vec2::ZERO) {
        return;
    }
    let width = t.dense(300.0).min((response.ctx.content_rect().width() - t.dense(32.0)).max(1.0));
    let mut tooltip = egui::Tooltip::for_widget(response).width(width).gap(t.spacing.sm).accessible_name(&item.name);
    tooltip.popup = tooltip.popup
        .align(egui::RectAlign::RIGHT_START)
        .align_alternatives(&[egui::RectAlign::LEFT_START, egui::RectAlign::BOTTOM_START, egui::RectAlign::TOP_START])
        .frame(w::component_frame(t, &t.components.store_card));
    tooltip.show(|ui| {
        ui.set_width(width);
        let (cover, _) = ui.allocate_exact_size(vec2(width, width * 215.0 / 460.0), Sense::hover());
        w::image_or_skeleton(ui, t, cover, &item.header, t.corner_small());
        ui.add(egui::Label::new(w::heading_m(t, &item.name, t.text)).wrap());
        if item.review_count > 0 {
            let count = super::thousands(item.review_count);
            let summary = item.review_label.as_ref().map(|label| format!("{label} ({count})"))
                .unwrap_or_else(|| t!("{count} user reviews", count = count));
            ui.label(w::body_s(t, summary, t.text_dim));
            w::review_bar(ui, t, item.review_percent.min(100) as u8, ui.available_width());
        }
        if !item.short_description.is_empty() {
            let mut description = egui::text::LayoutJob::simple(
                item.short_description.clone(), t.typography.body_s.font(), t.text_dim, width,
            );
            description.wrap.max_rows = 3;
            description.wrap.overflow_character = Some('…');
            ui.label(description);
        }
        ui.horizontal_wrapped(|ui| {
            if let Some(date) = release_date(item) {
                ui.label(w::body_s(t, date, t.text_dim));
            }
            if let Some(price) = item.formatted_price.as_deref().or_else(|| item.is_free.then(|| t!("Free"))) {
                w::price_tag(ui, t, price, item.formatted_original.as_deref(), item.price.discount.min(100) as u8);
            }
        });
    });
}

fn game_row(ui: &mut Ui, theme: &Theme, item: &QueryItem, width: f32, height: f32) -> Option<egui::Response> {
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let response = ui.interact(rect, ui.make_persistent_id(("feed-game", item.app_id)), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &item.name));
    let card = &theme.components.store_card;
    let look = theme.look(card, w::interact(ui, &response, false));
    w::paint_box(ui, theme, rect, card, &look, 0.0);
    let body = rect.shrink(theme.spacing.xs);
    let image = Rect::from_min_size(body.min, vec2((body.height() * 460.0 / 215.0).min(body.width() * 0.32), body.height()));
    w::image_or_skeleton(ui, theme, image, &item.header, theme.corner_small());
    let mut text = ui.new_child(UiBuilder::new()
        .max_rect(Rect::from_min_max(pos2(image.right() + theme.spacing.sm, body.top()), body.max))
        .layout(Layout::left_to_right(Align::Center)));
    text.set_clip_rect(body.intersect(ui.clip_rect()));
    let price = if !item.coming_soon {
        item.formatted_price.as_deref().or_else(|| item.is_free.then(|| t!("Free")))
    } else {
        None
    };
    if let Some(price) = price.filter(|_| text.available_width() >= theme.dense(200.0)) {
        text.allocate_ui_with_layout(text.available_size(), Layout::right_to_left(Align::Center), |ui| {
            w::price_tag(ui, theme, price, item.formatted_original.as_deref(), item.price.discount.min(100) as u8);
            row_title(ui, theme, item, None);
        });
    } else {
        row_title(&mut text, theme, item, price);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(rect, theme.corner_small(), egui::Stroke::new(1.5, theme.text), egui::StrokeKind::Inside);
    }
    Some(response)
}

fn release_date(item: &QueryItem) -> Option<String> {
    if item.coming_soon {
        Some(i18n::tr_dyn(&item.release_text))
    } else {
        (item.released != 0).then(|| ui::date(store::query::release_day(item.released) * 86_400))
    }
}

fn row_title(ui: &mut Ui, theme: &Theme, item: &QueryItem, inline_price: Option<&str>) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.add(Label::new(w::body_l(theme, &item.name, theme.text)).truncate().selectable(false));
        if let Some(date) = release_date(item) {
            ui.add(Label::new(w::body_s(theme, date, theme.text_dim)).truncate().selectable(false));
        }
        if let Some(price) = inline_price {
            let response = ui.add(Label::new(w::body_s(theme, price, theme.accent)).truncate().selectable(false));
            ui::fx::hover(&response, price, Some(&item.price.currency));
        }
    });
}
