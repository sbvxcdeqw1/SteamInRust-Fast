//! Profiles: yours and your friends' (Figma "profile" `435:7035`). The
//! header (avatar, name, summary, level) and the side column (status,
//! badges, links, friends) are the profile's frame ([`frame`]); the
//! profile itself, its games (`455:9708`), friends, reviews, groups,
//! badges and screenshots (`457:12553`, drawn by the community hub) fill
//! the main column.

use client::Command;
use egui::{Align, Align2, CornerRadius, Layout, Rect, Sense, Stroke, Ui, pos2, vec2};
use extensions::{Action, Ctx, Extension, Manifest, PageSpec};
use i18n::t;
use client::hub::FileKind;
use model::{Persona, ProfileInfo, Relationship, SteamId, Visibility, art};
use std::collections::HashSet;
use std::sync::Mutex;
use ui::{Theme, icons, widgets as w};

#[path = "profile_lists.rs"]
mod lists;
#[path = "profile_edit.rs"]
mod edit;
#[path = "profile_badges.rs"]
mod badges;
#[path = "profile_files.rs"]
pub(crate) mod files;
#[path = "profile_themes.rs"]
pub(crate) mod themes;
#[path = "profile_more.rs"]
mod more;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum GameSort {
    #[default]
    Recent,
    Playtime,
    Name,
}

/// Games per page on a profile's games list.
const GAMES_PER_PAGE: usize = 10;

#[derive(Default)]
pub struct Profile {
    /// `None` = your own profile.
    viewing: Option<SteamId>,
    games_requested: HashSet<SteamId>,
    /// A list shown instead of the profile (games, friends, reviews, groups).
    sub: Sub,
    games_search: String,
    games_sort: GameSort,
    games_page: usize,
    showcase_requested: HashSet<(SteamId, String)>,
    comments_requested: HashSet<SteamId>,
    comment_draft: String,
    /// The badge whose own page is open (its link), on the badges page.
    badge_open: Option<String>,
    badge_asked: HashSet<String>,
    /// Crafting a badge: asking first, waiting for Steam, and which page.
    craft_confirm: Option<model::AppId>,
    crafting: bool,
    craft_url: Option<String>,
    /// Friends, reviews and groups asked for, per profile.
    lists_requested: HashSet<(SteamId, &'static str)>,
    friend_levels_requested: HashSet<SteamId>,
    /// The search box on a profile's friends list.
    list_search: String,
    /// The inventory's game and section shown on the profile.
    inv_app: Option<(model::AppId, u64)>,
    inv_asked: HashSet<(SteamId, model::AppId, u64)>,
    /// Game names asked for (the wishlist's games you don't own).
    names_asked: HashSet<model::AppId>,
    /// Which page of groups shows.
    list_page: usize,
    /// Which page of screenshots (or other files) shows, from 1.
    files_page: u32,
    /// Pages of files asked for.
    files_asked: HashSet<String>,
    /// Which page of comments shows (first comment's index), per profile.
    comment_start: std::collections::HashMap<SteamId, u32>,
    /// Editing your profile (the "Edit profile" pages).
    edit: edit::EditState,
}

impl Extension for Profile {
    fn manifest(&self) -> Manifest {
        Manifest { id: "profile", name: "Profile", author: "SteamInRust", description: "Profiles", core: true, ..Manifest::DEFAULT }
    }

    fn pages(&self) -> Vec<PageSpec> {
        vec![PageSpec::new("profile", "Profile", icons::USER_CIRCLE).main().order(40)]
    }

    fn on_event(&mut self, event: &client::Event, ctx: &mut Ctx) {
        if matches!(event, client::Event::LoggedIn { .. }) {
            self.friend_levels_requested.clear();
            self.lists_requested.clear();
        }
        self.edit_event(event, ctx);
        self.badge_event(event, ctx);
        if let client::Event::CommentPosted { result, .. } = event {
            match result {
                Ok(()) => {
                    self.comment_draft.clear();
                    ctx.toast(t!("Comment posted"));
                }
                Err(e) => ctx.toast(t!("Couldn't post the comment: {error}", error = i18n::tr_dyn(e))),
            }
        }
    }

    fn on_navigate(&mut self, _page: &str, arg: Option<&str>) {
        // "edit" or "edit/<section>": your profile's settings.
        if let Some(rest) = arg.and_then(|a| a.strip_prefix("edit")) {
            self.viewing = None;
            self.sub = Sub::Edit;
            self.edit.section = edit::Section::from_arg(rest.trim_start_matches('/'));
            return;
        }
        // "<id>/<part>", or just "<part>" ("friends", "badges"…) for your own.
        let mut parts = arg.unwrap_or_default().split('/').peekable();
        self.viewing = parts.peek().and_then(|a| a.parse().ok());
        if self.viewing.is_some() || parts.peek() == Some(&"") {
            parts.next();
        }
        self.sub = match parts.next() {
            Some("games") => Sub::Games,
            Some("friends") => Sub::Friends,
            Some("reviews") => Sub::Reviews,
            Some("groups") => Sub::Groups,
            Some("badges") => Sub::Badges,
            Some("screenshots") => Sub::Files(FileKind::Screenshots),
            Some("artwork") => Sub::Files(FileKind::Art),
            Some("videos") => Sub::Files(FileKind::Videos),
            Some("workshop") | Some("collections") => Sub::Files(FileKind::Items),
            Some("guides") => Sub::Files(FileKind::Guides),
            Some("wishlist") => Sub::Wishlist,
            Some("inventory") => Sub::Inventory,
            _ => Sub::None,
        };
        self.badge_open = None;
        // "<id>/badges/<app>": that game's badge.
        if let (Some(id), Some(app)) = (self.viewing, parts.next().and_then(|a| a.parse::<u32>().ok())) {
            self.badge_open = Some(format!("https://steamcommunity.com/profiles/{id}/gamecards/{app}/"));
        }
        self.games_search.clear();
        self.games_page = 0;
        self.list_search.clear();
        self.list_page = 0;
        self.files_page = 1;
    }

    fn page(&mut self, _page: &str, ui: &mut Ui, ctx: &mut Ctx) {
        let t = ctx.theme.clone();
        if self.sub == Sub::Edit {
            return self.edit_page(ui, &t, ctx);
        }
        let id = self.viewing.filter(|id| *id != ctx.state.steam_id).unwrap_or(ctx.state.steam_id);
        let data = FrameData::gather(ctx.state, ctx.local, id);
        for c in &data.wants {
            ctx.send(c.clone());
        }
        if id != 0 && ctx.state.online() {
            if !data.mine && data.open && self.lists_requested.insert((id, "friends")) {
                ctx.send(Command::LoadProfileFriends { steam_id: id });
            }
            let ids: Vec<_> = data.friends.iter()
                .filter(|(p, level)| level.is_none() && self.friend_levels_requested.insert(p.steam_id))
                .map(|(p, _)| p.steam_id)
                .collect();
            if !ids.is_empty() {
                ctx.send(Command::LoadFriendLevels { ids });
            }
        }
        if id != 0 && data.open && self.games_requested.insert(id) {
            ctx.send(Command::LoadPlayerGames { steam_id: id, language: i18n::language().steam_name().into() });
        }
        let here = match self.sub {
            Sub::Games => Here::Games,
            Sub::Friends => Here::Friends,
            Sub::Reviews => Here::Reviews,
            Sub::Groups => Here::Groups,
            Sub::Badges => Here::Badges,
            Sub::Files(k) => here_of(k),
            Sub::Wishlist => Here::Wishlist,
            Sub::Inventory => Here::Inventory,
            Sub::None | Sub::Edit => Here::Profile,
        };
        // The links swap only this column; comments stay under it.
        let go = frame(ui, &t, &data, ctx.state, here, false, |ui| {
            match self.sub {
                Sub::None | Sub::Edit => return self.overview(ui, &t, ctx, &data),
                Sub::Games => self.games_page(ui, &t, ctx, &data),
                Sub::Friends => self.friends_page(ui, &t, ctx, &data),
                Sub::Reviews => self.reviews_page(ui, &t, ctx, id, data.mine),
                Sub::Groups => self.groups_page(ui, &t, ctx, id, data.mine),
                Sub::Badges => self.badges_page(ui, &t, ctx, id, &data.name),
                Sub::Files(k) => self.files_page(ui, &t, ctx, id, k),
                Sub::Wishlist => self.wishlist_page(ui, &t, ctx, id, data.mine),
                Sub::Inventory => self.inventory_page(ui, &t, ctx, id),
            }
            self.comments(ui, &t, ctx, id, data.mine);
        });
        for g in go {
            match g {
                Go::Nav(page, arg) => ctx.navigate(page, arg),
                Go::Act(a) => ctx.act(a),
                Go::Game(app) => ctx.act(crate::shell::game_page(ctx.state, app)),
                Go::Send(c) => ctx.send(c),
            }
        }
    }
}

/// The list a profile page shows instead of the profile itself.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sub {
    #[default]
    None,
    Games,
    Friends,
    Reviews,
    Groups,
    /// Your profile's settings.
    Edit,
    /// Every badge, and a badge's own page.
    Badges,
    /// Screenshots, artwork, videos, Workshop items or guides.
    Files(FileKind),
    /// Your wishlist, and someone's inventory, inside the profile.
    Wishlist,
    Inventory,
}

/// Which link a kind of files is.
pub(crate) fn here_of(kind: FileKind) -> Here {
    match kind {
        FileKind::Screenshots => Here::Screenshots,
        FileKind::Art => Here::Artwork,
        FileKind::Videos => Here::Videos,
        FileKind::Guides => Here::Guides,
        FileKind::Items | FileKind::Collections => Here::Workshop,
    }
}

// ---------- the profile's frame (also used by the screenshots pages) ----------

/// Which of a profile's pages is showing (its link in the side column is
/// marked).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub(crate) enum Here {
    Profile,
    Games,
    Wishlist,
    Inventory,
    Friends,
    Reviews,
    Groups,
    Badges,
    Screenshots,
    Artwork,
    Videos,
    Workshop,
    Guides,
}

/// What the frame's buttons and links asked for; the page carries it out.
pub(crate) enum Go {
    Nav(&'static str, Option<String>),
    Act(Action),
    /// A game: your library if you own it, else the store.
    Game(model::AppId),
    /// Something for Steam (add friend, block…).
    Send(Command),
}

/// Everything the frame shows, read from the state up front (so the page
/// can use its context while the frame draws).
pub(crate) struct FrameData {
    pub id: SteamId,
    pub mine: bool,
    pub name: String,
    persona: Persona,
    info: Option<ProfileInfo>,
    badges: Option<model::Badges>,
    favorite_badge: Option<u32>,
    /// Whether Steam shows us this profile's games, inventory and friends.
    pub open: bool,
    visibility: Visibility,
    status: String,
    games: String,
    items: String,
    wishlist: String,
    friends: Vec<(Persona, Option<u32>)>,
    friends_total: Option<usize>,
    /// Whether they're your friend, asked to be, or blocked.
    relationship: Relationship,
    /// Requests for what isn't loaded yet (send them).
    pub wants: Vec<Command>,
}

/// Profiles and badges asked for, so each is asked once.
static ASKED: Mutex<Option<HashSet<(SteamId, u8)>>> = Mutex::new(None);

fn ask_once(id: SteamId, what: u8) -> bool {
    ASKED.lock().unwrap().get_or_insert_with(Default::default).insert((id, what))
}

impl FrameData {
    pub(crate) fn gather(state: &client::State, local: &local::LocalState, id: SteamId) -> Self {
        let mine = id == state.steam_id;
        let mut wants = Vec::new();
        if id != 0 && ask_once(id, 0) {
            wants.push(Command::LoadProfile { steam_id: id });
        }
        // Someone who isn't your friend: Steam only sends their name and
        // picture when asked.
        if id != 0 && !mine && !state.personas.get(&id).is_some_and(|p| !p.name.is_empty()) && ask_once(id, 2) {
            wants.push(Command::LoadPersonas { ids: vec![id] });
        }
        // Their wishlist's size for the Wishlist link (when it's public).
        if id != 0 && !mine && !state.user_wishlists.contains_key(&id) && ask_once(id, 9) {
            wants.push(Command::LoadUserWishlist { steam_id: id });
        }
        let persona = state.persona(id);
        let info = state.profiles.get(&id).cloned();
        let favorite_badge = if mine {
            state.profile_edit.as_ref().and_then(|d| d.as_ref().ok())
                .map_or_else(|| info.as_ref()?.favorite_badge, |d| Some(d.favorite_badge))
        } else {
            info.as_ref().and_then(|i| i.favorite_badge)
        };
        let friend = state.friends.get(&id) == Some(&Relationship::Friend);
        let visibility = info.as_ref().map(|i| i.visibility).unwrap_or_default();
        let open = mine
            || match visibility {
                Visibility::Public | Visibility::Unknown => true,
                Visibility::FriendsOnly => friend,
                Visibility::Private => false,
            };
        if id != 0 && open && ask_once(id, 1) {
            wants.push(Command::LoadBadges { steam_id: id });
        }
        let name = if mine && !state.persona_name.is_empty() { state.persona_name.clone() } else { persona.name.clone() };
        let owned = state.apps.as_ref().map(|a| a.values().filter(|a| !a.is_dlc()).count());
        let games = match state.player_games.get(&id) {
            Some(Ok(g)) if mine && g.is_empty() => owned.map(|n| n.to_string()).unwrap_or_default(),
            Some(Ok(g)) => g.len().to_string(),
            Some(Err(_)) => String::new(),
            None if mine => owned.map(|n| n.to_string()).unwrap_or_default(),
            None => String::new(),
        };
        let items: u64 = match state.inventory_apps.get(&id) {
            Some(Ok(apps)) => apps.iter().flat_map(|a| a.contexts.iter()).map(|c| c.2 as u64).sum(),
            _ => state.inventories.iter().filter(|(k, _)| k.0 == id).map(|(_, v)| v.total as u64).sum(),
        };
        let (friends, friends_total) = if mine {
            let all = state.friend_list();
            let n = all.len();
            (all, Some(n))
        } else {
            match state.profile_friends.get(&id) {
                Some(Ok(ids)) => (ids.iter().map(|f| state.persona(*f)).collect(), Some(ids.len())),
                _ => (Vec::new(), None),
            }
        };
        let mut friends: Vec<_> = friends.into_iter().map(|p| {
            let level = state.friend_level(p.steam_id);
            (p, level)
        }).collect();
        friends.sort_by_cached_key(|(p, level)| (std::cmp::Reverse(*level), p.display_name().to_lowercase(), p.steam_id));
        let _ = local;
        Self {
            id,
            mine,
            name,
            status: crate::shell::status_text(state, &persona),
            persona,
            info,
            badges: state.badges.get(&id).and_then(|b| b.as_ref().ok()).cloned(),
            favorite_badge,
            open,
            visibility,
            games,
            items: if items > 0 { items.to_string() } else { String::new() },
            wishlist: if mine {
                state.wishlist.as_ref().map(|w| w.len().to_string()).unwrap_or_default()
            } else {
                state.user_wishlists.get(&id).and_then(|w| w.as_ref().ok()).map(|w| w.len().to_string()).unwrap_or_default()
            },
            friends,
            friends_total,
            relationship: state.friends.get(&id).copied().unwrap_or(Relationship::None),
            wants,
        }
    }
}

/// The profile's frame: background, the panel, the header across the top,
/// `main` in the wide column and the side column beside it. `embedded`
/// draws it inside a page that already scrolls. Returns what the frame's
/// links and buttons asked for.
pub(crate) fn frame(ui: &mut Ui, t: &Theme, d: &FrameData, state: &client::State, here: Here, embedded: bool, main: impl FnOnce(&mut Ui)) -> Vec<Go> {
    let mut go = Vec::new();
    // The profile's Steam theme recolors the panel, boxes and buttons.
    let steam_theme = d.info.as_ref().filter(|i| !i.theme.is_empty()).and_then(|i| themes::get(&i.theme));
    let themed = d.info.as_ref().and_then(|i| themes::themed(t, &i.theme));
    let t = themed.as_ref().unwrap_or(t);
    let full = if embedded { ui.clip_rect() } else { ui.max_rect() };
    // The profile's own background from Steam (a picture they chose), or the theme's.
    let painted = d.info.as_ref().is_some_and(|i| paint_profile_background(ui, t, full, i.background.as_deref(), i.background_video.as_deref(), i.background_full));
    if painted {
        ui.painter().rect_filled(full, CornerRadius::ZERO, t.overlay_dark(2));
    } else {
        w::paint_background(ui, t, full, "profile");
    }
    let body = |ui: &mut Ui| {
        let pad = (ui.available_width() * 0.02).clamp(t.spacing.md, t.spacing.xl);
        ui.add_space(t.spacing.lg);
        w::centered(ui, 1840.0, pad, |ui| {
            // A Steam theme's panel goes under it (painted once its size is known).
            let under = ui.painter().add(egui::Shape::Noop);
            let profile_pad = t.padding_of(&t.components.profile_panel).max(vec2(t.spacing.lg, t.spacing.lg));
            let panel = w::component_frame(t, &t.components.profile_panel)
                .inner_margin(egui::Margin::symmetric(profile_pad.x as i8, profile_pad.y as i8))
                .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let gap = t.spacing.lg;
                let compact = ui.available_width() < 900.0;
                let side = (ui.available_width() * 0.23).clamp(t.dense(200.0), t.dense(320.0));
                header(ui, t, d, here, side, compact, &mut go);
                ui.add_space(gap);
                if compact {
                    let links = profile_sections(d);
                    let options: Vec<_> = links.iter().map(|(page, label, _, count)| {
                        (*page, if count.is_empty() { label.to_string() } else { format!("{label} ({count})") })
                    }).collect();
                    let mut page = here;
                    let width = ui.available_width();
                    if w::select(ui, t, &mut page, &options, width)
                        && let Some((_, _, slug, _)) = links.iter().find(|(target, ..)| *target == page)
                    {
                        go.push(profile_link(d.id, slug));
                    }
                    ui.add_space(t.spacing.sm);
                    main(ui);
                    return;
                }
                let main_w = ui.available_width() - side - gap;
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    ui.allocate_ui_with_layout(vec2(main_w, 0.0), Layout::top_down(Align::Min), |ui| {
                        ui.set_width(main_w);
                        ui.spacing_mut().item_spacing.y = t.spacing.lg + t.spacing.xs + 3.0;
                        main(ui);
                    });
                    ui.allocate_ui_with_layout(vec2(side, 0.0), Layout::top_down(Align::Min), |ui| {
                        ui.set_width(side);
                        ui.spacing_mut().item_spacing.y = t.spacing.lg + t.spacing.xs;
                        side_column(ui, t, d, state, here, &mut go);
                    });
                });
            });
            if let Some(s) = steam_theme {
                ui.painter().set(under, s.panel_shape(panel.response.rect, t.dense(1.0)));
            }
        });
        ui.add_space(t.spacing.xl * 2.0);
    };
    if embedded {
        body(ui);
    } else {
        egui::ScrollArea::vertical().id_salt(("profile-frame", d.id, here)).auto_shrink([false, false]).show(ui, body);
    }
    go
}

/// Avatar, name, status and summary; buttons and level on the right.
fn header(ui: &mut Ui, t: &Theme, d: &FrameData, here: Here, side: f32, compact: bool, go: &mut Vec<Go>) {
    let width = ui.available_width();
    let layout = if compact { Layout::top_down(Align::Min) } else { Layout::left_to_right(Align::Min) };
    ui.with_layout(layout, |ui| {
        let left_w = if compact { width } else { width - side - t.spacing.lg };
        ui.allocate_ui_with_layout(vec2(left_w, 0.0), Layout::left_to_right(Align::Min), |ui| {
            ui.set_width(left_w);
            let clip = ui.clip_rect();
            let x = ui.max_rect().left();
            ui.set_clip_rect(clip.intersect(Rect::from_min_max(pos2(x, clip.top()), pos2(x + left_w, clip.bottom()))));
            ui.spacing_mut().item_spacing.x = t.spacing.md;
            // The avatar in a frame: Steam's avatar frame if one is equipped.
            let size = (left_w * 0.23).clamp(t.dense(64.0), t.dense(162.0));
            let (r, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
            let frame_url = d.info.as_ref().and_then(|i| i.avatar_frame.as_deref());
            let img = if frame_url.is_some() { r.shrink(size * 0.08) } else { r };
            let still = art::avatar_full(d.persona.avatar_hash.as_deref());
            let avatar = d.info.as_ref().and_then(|i| i.animated_avatar.clone()).unwrap_or(still);
            if !paint_picture(ui, img, &avatar, t.corner_small()) {
                w::skeleton(ui, t, img, t.corner_small());
            }
            match frame_url {
                Some(f) => {
                    paint_picture(ui, r, f, CornerRadius::ZERO);
                }
                None => {
                    ui.painter().rect_stroke(r, t.corner_small(), Stroke::new(t.dense(4.0), t.text_dim), egui::StrokeKind::Inside);
                }
            }
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = t.spacing.xs + 2.0;
                ui.horizontal(|ui| {
                    ui.add(egui::Label::new(w::heading_l(t, &d.name, t.text)).truncate());
                    // The name's menu: copy the SteamID, open on Steam.
                    let r = ui.add(egui::Label::new(w::body_l(t, icons::CARET_DOWN, t.text)).sense(Sense::click()));
                    let r = r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(t!("Copy SteamID"));
                    let id = d.id;
                    if let Some(inner) = egui::Popup::menu(&r).show(|ui| {
                        let copied = super::steam_id_menu(ui, t, id);
                        if w::menu_item(ui, t, icons::EXTERNAL, t!("View on Steam")).clicked() {
                            crate::links::open_http(&format!("https://steamcommunity.com/profiles/{id}"));
                        }
                        copied
                    }) {
                        if let Some(what) = inner.inner {
                            go.push(Go::Act(Action::Toast(t!("Copied: {what}", what = what))));
                        }
                    }
                });
                let color = crate::shell::status_color(t, &d.persona);
                let r = ui.add(egui::Label::new(w::body_m(t, &d.status, color)).sense(Sense::click()));
                if let Some(game) = d.persona.game_app_id.filter(|_| d.persona.in_game()) {
                    if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        go.push(Go::Game(game));
                    }
                }
                if let Some(i) = &d.info {
                    let sub: Vec<&str> = [i.real_name.as_str(), i.location.as_str()].into_iter().filter(|s| !s.is_empty()).collect();
                    if !sub.is_empty() {
                        ui.label(w::body_m(t, sub.join("  ·  "), t.text_dim));
                    }
                }
                ui.add_space(t.spacing.md);
                match d.info.as_ref().map(|i| i.summary.trim().to_string()) {
                    Some(s) if !s.is_empty() => {
                        w::markup_label(ui, &s, t.typography.body_l.size, t.text);
                    }
                    Some(_) => {
                        ui.label(w::body_m(t, t!("No profile summary yet."), t.text_faint));
                    }
                    None => {
                        for wdt in [380.0f32, 300.0] {
                            let (r, _) = ui.allocate_exact_size(vec2(wdt.min(ui.available_width()), 12.0), Sense::hover());
                            w::skeleton(ui, t, r, t.corner_small());
                        }
                    }
                }
                if let Some(since) = d.info.as_ref().and_then(|i| i.member_since) {
                    ui.label(w::body_s(t, t!("Member since {date}", date = ui::date(since)), t.text_faint)).on_hover_text(ui::ago(since));
                }
            });
        });
        // Buttons, then level and years of service.
        let side = if compact { width } else { side };
        ui.allocate_ui_with_layout(vec2(side, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(side);
            ui.spacing_mut().item_spacing.y = t.spacing.lg + t.spacing.xs;
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = t.spacing.sm + 2.0;
                    if d.mine {
                        if w::button(ui, t, None, t!("Edit Profile"), w::Kind::Secondary, w::Size::Md).clicked() {
                            go.push(Go::Nav("profile", Some("edit".into())));
                        }
                        if here != Here::Profile && w::button(ui, t, None, t!("Back to Profile"), w::Kind::Secondary, w::Size::Md).clicked() {
                            go.push(Go::Nav("profile", Some(d.id.to_string())));
                        }
                    } else {
                        their_actions(ui, t, d, go);
                    }
                });
            });
            // Someone else's: their buttons fill the row, so "Back" goes under them.
            if !d.mine && here != Here::Profile {
                ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                    if w::button(ui, t, Some(icons::ARROW_LEFT), t!("Back to Profile"), w::Kind::Ghost, w::Size::Sm).clicked() {
                        go.push(Go::Nav("profile", Some(d.id.to_string())));
                    }
                });
            }
            confirm(ui, t, d, go);
            if let Some(b) = &d.badges {
                w::component_frame(t, &t.components.profile_inset).inner_margin(egui::Margin::same(12)).stroke(Stroke::NONE).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = t.spacing.sm;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = t.spacing.md;
                        level_badge(ui, t, b.level, t.dense(49.0));
                        ui.vertical(|ui| {
                            ui.label(w::heading_s(t, t!("Level {n}", n = b.level), t.text));
                            if !b.xp.is_empty() {
                                ui.label(w::body_m(t, &b.xp, t.text_dim));
                            }
                        });
                    });
                    if !b.next.is_empty() {
                        let width = ui.available_width();
                        w::progress(ui, t, b.progress, width);
                        ui.label(w::body_s(t, next_level_text(&b.next), t.text_faint));
                    }
                    if let Some(badge) = d.favorite_badge.and_then(|id| {
                        b.items.iter().find(|badge| edit::community_badge_id(&badge.url) == Some(id))
                    }) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = t.spacing.md;
                            badge_icon(ui, t, badge, t.dense(48.0));
                            ui.vertical(|ui| {
                                ui.add(egui::Label::new(w::body_m(t, &badge.title, t.text)).truncate())
                                    .on_hover_text(&badge.title);
                                if !badge.detail.is_empty() {
                                    ui.label(w::body_s(t, &badge.detail, t.text_dim));
                                }
                            });
                        });
                    }
                });
            }
        });
    });
}

/// Status, badges, links with counts; then friends.
fn profile_sections(d: &FrameData) -> [(Here, &'static str, &'static str, String); 13] {
    [
        (Here::Profile, t!("Profile"), "", String::new()),
        (Here::Games, t!("Games"), "games", d.games.clone()),
        (Here::Wishlist, t!("Wishlist"), "wishlist", d.wishlist.clone()),
        (Here::Inventory, t!("Inventory"), "inventory", d.items.clone()),
        (Here::Screenshots, t!("Screenshots"), "screenshots", String::new()),
        (Here::Videos, t!("Videos"), "videos", String::new()),
        (Here::Workshop, t!("Workshop Items"), "workshop", String::new()),
        (Here::Reviews, t!("Reviews"), "reviews", String::new()),
        (Here::Guides, t!("Guides"), "guides", String::new()),
        (Here::Artwork, t!("Artworks"), "artwork", String::new()),
        (Here::Groups, t!("Groups"), "groups", String::new()),
        (Here::Badges, t!("Badges"), "badges", String::new()),
        (Here::Friends, t!("Friends"), "friends", d.friends_total.map(|n| n.to_string()).unwrap_or_default()),
    ]
}

fn profile_link(id: SteamId, slug: &str) -> Go {
    let arg = if slug.is_empty() { id.to_string() } else { format!("{id}/{slug}") };
    Go::Nav("profile", Some(arg))
}

fn side_column(ui: &mut Ui, t: &Theme, d: &FrameData, state: &client::State, here: Here, go: &mut Vec<Go>) {
    let row = &t.components.profile_row;
    let card = &t.components.profile_inset;
    let side_pad = t.padding_of(card).max(vec2(t.spacing.sm, t.spacing.sm));
    let frame = w::component_frame(t, card)
        .inner_margin(egui::Margin::symmetric(side_pad.x as i8, side_pad.y as i8));
    let id = d.id;
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = t.spacing.xs + 2.0;
        let color = crate::shell::status_color(t, &d.persona);
        let status = i18n::tr_dyn(d.persona.state.label());
        w::list_row(ui, t, row, None, t!("Status"), &status, Some(color), false);
        if !d.open {
            ui.label(w::body_m(t, if d.visibility == Visibility::FriendsOnly { t!("This profile is visible to friends only") } else { t!("This profile is private") }, t.text_dim));
            return;
        }
        // Badges: the count, then the first few.
        if let Some(b) = d.badges.as_ref().filter(|b| !b.items.is_empty()) {
            let look = t.look(row, ui::theme::Interact { selected: here == Here::Badges, ..Default::default() });
            let frame = w::component_frame(t, row).fill(match look.fill {
                ui::theme::ResolvedFill::Color(c) => c,
                _ => w::solid_fill(t, row),
            });
            let resp = frame
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new(t!("Badges")).font(t.font_of(row)).color(look.text));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(egui::RichText::new(b.items.len().to_string()).font(t.font_of(row)).color(look.icon));
                        });
                    });
                    ui.add_space(t.spacing.xs);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = t.spacing.xs + 1.0;
                        let size = ((ui.available_width() - 4.0 * (t.spacing.xs + 1.0)) / 5.0).min(t.dense(45.0));
                        for badge in b.items.iter().take(5) {
                            badge_icon(ui, t, badge, size);
                        }
                    });
                })
                .response;
            let resp = ui.interact(resp.rect, ui.scope_id().with("badges-link"), Sense::click());
            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                go.push(Go::Nav("profile", Some(format!("{id}/badges"))));
            }
        }
        for (page, label, slug, count) in profile_sections(d) {
            if matches!(page, Here::Profile | Here::Badges) {
                continue;
            }
            let on = page == here;
            if w::list_row(ui, t, row, None, label, &count, None, on).clicked() && !on {
                go.push(profile_link(id, slug));
            }
        }
    });
    if !d.open || d.friends.is_empty() || here == Here::Friends {
        return;
    }
    frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = t.spacing.xs + 2.0;
        ui.horizontal(|ui| {
            let n = d.friends_total.unwrap_or(d.friends.len());
            let r = ui.add(egui::Label::new(w::body_l(t, t!("Friends ({n})", n = n), t.text_dim)).sense(Sense::click()));
            if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                go.push(Go::Nav("profile", Some(format!("{id}/friends"))));
            }
            if d.mine {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if w::icon_button(ui, t, icons::USER_PLUS, t!("Add a friend"), false, 0).clicked() {
                        go.push(Go::Nav("friends", Some("add".into())));
                    }
                });
            }
        });
        for (p, level) in d.friends.iter().take(6) {
            let response = friend_row(ui, t, p, *level);
            crate::friends_window::mini_profile(state, t, p, &response, |cmd| go.push(Go::Send(cmd)));
            if response.clicked() {
                go.push(Go::Nav("profile", Some(p.steam_id.to_string())));
            }
        }
    });
}

/// A friend in the side column: picture with a status-colored edge, name
/// and what they're doing.
fn friend_row(ui: &mut Ui, t: &Theme, p: &Persona, level: Option<u32>) -> egui::Response {
    let c = &t.components.profile_row;
    let pad = t.padding_of(c);
    let h = t.dense(46.0) + pad.y * 2.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    if ui.is_rect_visible(rect) {
        let look = t.look(c, w::interact(ui, &resp, false));
        w::paint_box(ui, t, rect, c, &look, 0.0);
        let av = Rect::from_min_size(rect.min + pad, vec2(h - pad.y * 2.0, h - pad.y * 2.0));
        if !w::paint_cover(ui, av, &art::avatar_full(p.avatar_hash.as_deref()), CornerRadius::ZERO) {
            w::skeleton(ui, t, av, CornerRadius::ZERO);
        }
        let color = crate::shell::status_color(t, p);
        ui.painter().rect_stroke(av, CornerRadius::ZERO, Stroke::new(t.dense(2.0), color), egui::StrokeKind::Inside);
        let x = av.right() + pad.x;
        let fid = t.font_of(c);
        let level_width = level.map_or(0.0, |number| {
            let size = t.dense(33.0);
            let center = pos2(rect.right() - pad.x - size / 2.0, rect.center().y);
            paint_level_badge(ui, t, number, center, size);
            size + t.spacing.sm
        });
        let mut job = egui::text::LayoutJob::simple_singleline(p.display_name().to_string(), fid, look.text);
        job.wrap = egui::text::TextWrapping::truncate_at_width((rect.right() - x - pad.x - level_width).max(10.0));
        let g = ui.painter().layout_job(job);
        ui.painter().galley(pos2(x, av.top() + t.spacing.xs), g, color);
        let status = if let Some(game) = p.game_name.as_ref() {
            game.clone()
        } else if let Some(last) = p.last_logoff.filter(|last| *last > 0 && p.state == model::PersonaState::Offline) {
            t!("Last online {when}", when = ui::ago(last))
        } else {
            i18n::tr_dyn(p.state.label()).to_string()
        };
        let mut job = egui::text::LayoutJob::simple_singleline(status, t.typography.body_s.font(), color);
        job.wrap = egui::text::TextWrapping::truncate_at_width((rect.right() - x - pad.x - level_width).max(10.0));
        let g = ui.painter().layout_job(job);
        ui.painter().galley(pos2(x, av.bottom() - g.size().y - t.spacing.xs), g, color);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A titled box in the main column ("Recent Activity", "Comments").
pub(crate) fn section<R>(ui: &mut Ui, t: &Theme, title: &str, note: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    w::titled_box(ui, t, &t.components.profile_box, title, note, |ui| {
        ui.spacing_mut().item_spacing.y = t.spacing.sm + 3.0;
        add(ui)
    })
}

/// The darker block inside a section.
pub(crate) fn inset<R>(ui: &mut Ui, t: &Theme, add: impl FnOnce(&mut Ui) -> R) -> R {
    w::component_frame(t, &t.components.profile_inset)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Loading placeholders: `n` bars `h` tall.
pub(crate) fn loading_rows(ui: &mut Ui, t: &Theme, n: usize, h: f32) {
    for _ in 0..n {
        let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::hover());
        w::skeleton(ui, t, r, t.corner_small());
    }
}

/// Prev, page numbers, Next (like the design's games list). Returns the
/// page picked.
pub(crate) fn pager(ui: &mut Ui, t: &Theme, page: usize, pages: usize) -> Option<usize> {
    if pages <= 1 {
        return None;
    }
    let mut pick = None;
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = t.spacing.xs;
        ui.add_enabled_ui(page + 1 < pages, |ui| {
            if w::button(ui, t, None, t!("Next"), w::Kind::Ghost, w::Size::Sm).clicked() {
                pick = Some(page + 1);
            }
        });
        // The pages near this one, the first and the last.
        let mut shown: Vec<usize> = (0..pages).filter(|p| *p == 0 || *p + 1 == pages || p.abs_diff(page) <= 2).collect();
        shown.reverse();
        let mut last = None;
        for p in shown {
            if last.is_some_and(|l: usize| l > p + 1) {
                ui.label(w::body_m(t, "…", t.text_dim));
            }
            if w::button(ui, t, None, &(p + 1).to_string(), if p == page { w::Kind::Secondary } else { w::Kind::Ghost }, w::Size::Sm).clicked() && p != page {
                pick = Some(p);
            }
            last = Some(p);
        }
        ui.add_enabled_ui(page > 0, |ui| {
            if w::button(ui, t, None, t!("Prev"), w::Kind::Ghost, w::Size::Sm).clicked() {
                pick = Some(page.saturating_sub(1));
            }
        });
    });
    pick
}

fn showcase_tiles(ui: &mut Ui, t: &Theme, count: usize, width: f32, mut tile: impl FnMut(&mut Ui, usize, f32)) {
    let available = ui.available_width().max(1.0);
    let width = width.min(available);
    let gap = t.spacing.sm;
    let per_row = (((available + gap + 0.01) / (width + gap)).floor() as usize).max(1);
    for start in (0..count).step_by(per_row) {
        let len = (count - start).min(per_row);
        let used = width * len as f32 + gap * len.saturating_sub(1) as f32;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let spare = available - used;
            if spare > gap {
                ui.add_space((spare - gap) / 2.0);
            }
            for index in start..start + len {
                ui.allocate_ui_with_layout(vec2(width, 0.0), Layout::top_down(Align::Center), |ui| {
                    ui.set_width(width);
                    tile(ui, index, width);
                });
            }
        });
    }
}

fn showcase_stats(ui: &mut Ui, t: &Theme, stats: &[(String, String)]) {
    if stats.is_empty() {
        return;
    }
    let gap = t.spacing.sm;
    let width = ((ui.available_width() + gap) / stats.len() as f32 - gap).clamp(t.dense(118.0), t.dense(220.0));
    showcase_tiles(ui, t, stats.len(), width, |ui, i, _| {
        let (label, value) = &stats[i];
        ui.label(w::heading_l(t, value, t.text));
        ui.add(egui::Label::new(w::body_m(t, i18n::tr_dyn(label), t.text_dim)).wrap());
    });
}

fn showcase_images(ui: &mut Ui, t: &Theme, images: &[model::ProfileShowcaseImage], square_width: f32) {
    if images.is_empty() {
        return;
    }
    let portrait = images.iter().any(|item| item.portrait);
    let (min, max) = if portrait { (62.0, 142.0) } else { (square_width.min(52.0), square_width) };
    let gap = t.spacing.sm;
    let width = ((ui.available_width() + gap) / images.len() as f32 - gap).clamp(t.dense(min), t.dense(max));
    showcase_tiles(ui, t, images.len(), width, |ui, i, width| {
        let item = &images[i];
        let space = vec2(width, width * if portrait { 1.5 } else { 1.0 });
        let (rect, mut response) = ui.allocate_exact_size(space, if item.link.is_some() { Sense::click() } else { Sense::hover() });
        if ui.is_rect_visible(rect) {
            let painted = if item.portrait {
                w::paint_cover(ui, rect, &item.image, t.corner_small())
            } else {
                ui.painter().rect_filled(rect, t.corner_small(), w::mix(t.raised, t.accent, 0.06));
                w::paint_contain(ui, rect.shrink(width * 0.075), &item.image, Align2::CENTER_CENTER)
            };
            if !painted {
                let fallback = item.link.as_deref().and_then(|url| url.strip_prefix("https://store.steampowered.com/app/"))
                    .and_then(|id| id.trim_end_matches('/').parse().ok()).map(art::header);
                if fallback.as_ref().is_none_or(|url| !w::paint_cover(ui, rect, url, t.corner_small())) {
                    w::skeleton(ui, t, rect, t.corner_small());
                }
            }
        }
        if !item.label.is_empty() {
            response = response.on_hover_text(&item.label);
        }
        if let Some(url) = &item.link {
            if response.hovered() || response.has_focus() {
                ui.painter().rect_stroke(rect, t.corner_small(), Stroke::new(1.0, t.accent), egui::StrokeKind::Inside);
            }
            if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                ui.ctx().open_url(egui::OpenUrl::new_tab(url));
            }
        }
        if !item.caption.is_empty() {
            ui.label(w::body_s(t, &item.caption, t.text_dim));
        }
    });
}

fn showcase_media_tile(ui: &mut Ui, t: &Theme, image: &model::ProfileShowcaseImage, size: egui::Vec2) {
    let (rect, hit) = ui.allocate_exact_size(size, if image.link.is_some() { Sense::click() } else { Sense::hover() });
    if !ui.is_rect_visible(rect) {
        return;
    }
    ui.painter().rect_filled(rect, t.corner_small(), t.chrome);
    let poster = crate::image_cache::poster_url(&image.image);
    if !w::paint_contain(ui, rect, &poster, Align2::CENTER_CENTER) {
        let fallback = if w::image_state(ui, &poster) == w::ImageState::Missing {
            client::hub::ugc_preview(&image.image, 480).filter(|url| url != &image.image)
                .map(|url| crate::image_cache::poster_url(&url))
        } else {
            None
        };
        if fallback.as_ref().is_none_or(|url| !w::paint_contain(ui, rect, url, Align2::CENTER_CENTER)) {
            if w::image_state(ui, fallback.as_deref().unwrap_or(&poster)) == w::ImageState::Missing {
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, t!("Image unavailable"), t.typography.body_m.font(), t.text_dim);
            } else {
                w::skeleton(ui, t, rect, t.corner_small());
            }
        }
    }
    if let Some(url) = &image.link {
        hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, t!("Open on Steam")));
        if hit.hovered() || hit.has_focus() {
            ui.painter().rect_stroke(rect, t.corner_small(), Stroke::new(1.0, t.accent), egui::StrokeKind::Inside);
        }
        if hit.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
        }
    }
}

fn showcase_media(ui: &mut Ui, t: &Theme, card: &model::ProfileShowcase) {
    if let Some((main, side)) = card.images.split_first() {
        let available = ui.available_width();
        let gap = t.spacing.sm;
        if !side.is_empty() && available >= t.dense(420.0) {
            let side_width = (available * 0.23).min(t.dense(200.0));
            let main_width = available - gap - side_width;
            let height = (main_width * 9.0 / 16.0).min(t.dense(420.0));
            let side_height = (height - gap * side.len().saturating_sub(1) as f32) / side.len() as f32;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing = vec2(gap, gap);
                showcase_media_tile(ui, t, main, vec2(main_width, height));
                ui.vertical(|ui| {
                    for image in side {
                        showcase_media_tile(ui, t, image, vec2(side_width, side_height));
                    }
                });
            });
        } else {
            showcase_media_tile(ui, t, main, vec2(available, (available * 9.0 / 16.0).min(t.dense(420.0))));
            showcase_tiles(ui, t, side.len(), (available / 3.0 - gap).max(1.0), |ui, i, width| {
                showcase_media_tile(ui, t, &side[i], vec2(width, width * 9.0 / 16.0));
            });
        }
    }
    if !card.summary.is_empty() {
        ui.label(w::body_m(t, &card.summary, t.text_dim));
    }
}

fn draw_showcase(ui: &mut Ui, t: &Theme, card: &model::ProfileShowcase) -> Option<model::AppId> {
    let replay = card.images.iter().any(|image| image.portrait);
    let mut open = None;
    let tint = if replay { t.accent_2 } else { t.accent };
    let panel = w::component_frame(t, &t.components.profile_box)
        .stroke(Stroke::NONE)
        .inner_margin(egui::Margin::same(t.spacing.sm.round() as i8));
    panel.show(ui, |ui| {
        ui.set_width(ui.available_width());
        egui::Frame::new().fill(w::mix(t.raised, tint, 0.19)).corner_radius(t.corner_small())
            .inner_margin(egui::Margin::symmetric(t.spacing.md.round() as i8, t.spacing.xs.round() as i8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let action_width = card.link.as_ref().map_or(0.0, |_| {
                        t.height_of(&t.components.icon_button, 36.0) + ui.spacing().item_spacing.x
                    });
                    let title_size = vec2((ui.available_width() - action_width).max(1.0), t.dense(32.0));
                    ui.allocate_ui_with_layout(title_size, Layout::left_to_right(Align::Center), |ui| {
                        ui.set_width(title_size.x);
                        ui.add(egui::Label::new(w::heading_m(t, i18n::tr_dyn(&card.title), t.text)).truncate());
                    });
                    if let Some(url) = &card.link {
                        if w::icon_button(ui, t, icons::EXTERNAL, t!("Open on Steam"), false, 0).clicked() {
                            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                        }
                    }
                });
            });
        ui.add_space(t.spacing.xs);
        if card.media {
            inset(ui, t, |ui| showcase_media(ui, t, card));
        } else if let Some((id, name)) = &card.game {
            inset(ui, t, |ui| {
                ui.horizontal(|ui| {
                    let width = t.dense(215.0).min(ui.available_width() * 0.40);
                    let (rect, response) = ui.allocate_exact_size(vec2(width, width * 215.0 / 460.0), Sense::click());
                    if ui.is_rect_visible(rect) {
                        w::image_or_skeleton(ui, t, rect, &art::header(*id), t.corner_small());
                    }
                    if response.hovered() || response.has_focus() {
                        ui.painter().rect_stroke(rect, t.corner_small(), Stroke::new(1.0, t.accent), egui::StrokeKind::Inside);
                    }
                    let name = ui.add(egui::Label::new(w::heading_m(t, name, t.text)).truncate().sense(Sense::click()));
                    if response.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
                        || name.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
                    {
                        open = Some(*id);
                    }
                });
                showcase_stats(ui, t, &card.stats);
            });
            if !card.summary.is_empty() || !card.images.is_empty() {
                ui.add_space(t.spacing.xs);
                inset(ui, t, |ui| {
                    if !card.summary.is_empty() {
                        ui.label(w::body_m(t, &card.summary, t.text));
                        let mut counts = card.summary.split(|ch: char| !ch.is_ascii_digit()).filter_map(|s| s.parse::<u32>().ok());
                        if let (Some(unlocked), Some(total)) = (counts.next(), counts.next())
                            && total > 0 && unlocked <= total
                        {
                            w::progress(ui, t, unlocked as f32 / total as f32, ui.available_width());
                        }
                    }
                    showcase_images(ui, t, &card.images, 56.0);
                });
            }
        } else if replay {
            inset(ui, t, |ui| {
                ui.spacing_mut().item_spacing.y = t.spacing.sm;
                if let Some(((label, value), other)) = card.stats.split_first()
                    && ui.available_width() >= t.dense(610.0)
                {
                    let lead_width = (ui.available_width() * 0.24).clamp(t.dense(138.0), t.dense(225.0));
                    ui.horizontal_top(|ui| {
                        ui.allocate_ui_with_layout(vec2(lead_width, 0.0), Layout::top_down(Align::Min), |ui| {
                            ui.set_width(lead_width);
                            ui.label(w::heading_m(t, i18n::tr_dyn(label), t.text_dim));
                            ui.label(egui::RichText::new(value).font(w::font_semibold(t.dense(56.0))).color(t.text));
                        });
                        ui.vertical(|ui| {
                            ui.set_width(ui.available_width());
                            showcase_stats(ui, t, other);
                            ui.add_space(t.spacing.xs);
                            showcase_images(ui, t, &card.images, 96.0);
                        });
                    });
                } else {
                    showcase_stats(ui, t, &card.stats);
                    showcase_images(ui, t, &card.images, 96.0);
                }
            });
        } else {
            if !card.images.is_empty() || !card.summary.is_empty() {
                inset(ui, t, |ui| {
                    let width = if card.stats.len() == 1 && card.images.iter().all(|image| image.caption.is_empty()) {
                        156.0
                    } else {
                        96.0
                    };
                    showcase_images(ui, t, &card.images, width);
                    if !card.summary.is_empty() {
                        ui.label(w::body_m(t, &card.summary, t.text_dim));
                    }
                });
            }
            if !card.stats.is_empty() {
                inset(ui, t, |ui| showcase_stats(ui, t, &card.stats));
            }
        }
    });
    open
}
// ---------- the profile itself ----------

impl Profile {
    /// The main column of the profile: in game, games, recent activity,
    /// item showcase, comments.
    fn overview(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx, d: &FrameData) {
        let id = d.id;
        if d.persona.in_game() {
            let game = d.persona.game_name.clone().or_else(|| d.persona.game_app_id.and_then(|g| ctx.state.app_name(g).map(String::from))).unwrap_or_default();
            section(ui, t, t!("Currently in game"), "", |ui| {
                inset(ui, t, |ui| {
                    ui.horizontal(|ui| {
                        if let Some(g) = d.persona.game_app_id {
                            let (r, resp) = ui.allocate_exact_size(vec2(t.dense(184.0), t.dense(69.0)), Sense::click());
                            w::image_or_skeleton(ui, t, r, &art::header(g), t.corner_small());
                            if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                ctx.act(crate::shell::game_page(ctx.state, g));
                            }
                        }
                        ui.label(w::heading_s(t, game, t.in_game));
                    });
                });
            });
        }
        if !d.open {
            section(ui, t, "", "", |ui| {
                ui.horizontal(|ui| {
                    ui.label(w::heading_m(t, icons::LOCK_SIMPLE, t.text_dim));
                    ui.vertical(|ui| {
                        let title = if d.visibility == Visibility::FriendsOnly { t!("This profile is visible to friends only") } else { t!("This profile is private") };
                        ui.label(w::heading_s(t, title, t.text));
                        ui.label(w::body_m(t, t!("Games, inventory and friends are hidden by its owner."), t.text_dim));
                    });
                });
            });
            self.comments(ui, t, ctx, id, d.mine);
            return;
        }
        self.showcases(ui, t, ctx, d);
        self.collection(ui, t, ctx, d);
        self.recent_games(ui, t, ctx, id);
        self.comments(ui, t, ctx, id, d.mine);
    }

    /// The games someone has (or this PC's history for you).
    fn player_games(ctx: &Ctx, id: SteamId) -> Option<Result<Vec<model::PlayerGame>, String>> {
        let mut r = ctx.state.player_games.get(&id).cloned()?;
        if let Ok(games) = &mut r {
            if games.is_empty() && id == ctx.state.steam_id {
                *games = ctx
                    .local
                    .games
                    .iter()
                    .map(|g| model::PlayerGame { app_id: g.app_id, name: g.name.clone(), playtime_minutes: g.playtime_minutes.unwrap_or(0), playtime_2weeks: 0, last_played: g.last_played, icon: None })
                    .collect();
            }
        }
        Some(r)
    }

    /// Counts and the most played games (Figma "Game Collector").
    fn collection(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx, d: &FrameData) {
        let Some(Ok(mut games)) = Self::player_games(ctx, d.id) else { return };
        if games.is_empty() {
            return;
        }
        games.sort_by_key(|g| std::cmp::Reverse(g.playtime_minutes));
        let hours: u64 = games.iter().map(|g| g.playtime_minutes).sum::<u64>() / 60;
        let mut stats = vec![(games.len().to_string(), t!("Games owned").to_string())];
        if d.mine {
            if let Some(dlc) = ctx.state.apps.as_ref().map(|a| a.values().filter(|a| a.is_dlc()).count()).filter(|n| *n > 0) {
                stats.push((dlc.to_string(), t!("DLCs owned").to_string()));
            }
        }
        stats.push((hours.to_string(), t!("Hours played").to_string()));
        if !d.wishlist.is_empty() {
            stats.push((d.wishlist.clone(), t!("Wishlisted").to_string()));
        }
        let mut open = None;
        section(ui, t, t!("Game collection"), "", |ui| {
            inset(ui, t, |ui| {
                ui.spacing_mut().item_spacing.y = t.spacing.md + 1.0;
                showcase_tiles(ui, t, stats.len(), t.dense(144.0), |ui, i, _| {
                    let (value, label) = &stats[i];
                    ui.label(w::heading_m(t, value, t.text));
                    ui.add(egui::Label::new(w::body_m(t, label, t.text_dim)).wrap());
                });
                let gap = t.spacing.md;
                let tile_w = (ui.available_width() - gap * 4.0) / 5.0;
                for row in games.chunks(5).take(2) {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for g in row {
                            let (r, resp) = ui.allocate_exact_size(vec2(tile_w, tile_w * 215.0 / 460.0), Sense::click());
                            w::image_or_title(ui, t, r, &art::header(g.app_id), &g.name, CornerRadius::ZERO);
                            if resp.hovered() {
                                ui.painter().rect_stroke(r, CornerRadius::ZERO, Stroke::new(t.dense(2.0), t.accent), egui::StrokeKind::Inside);
                            }
                            let tip = format!("{}\n{}", g.name, t!("{time} on record", time = ui::playtime(g.playtime_minutes)));
                            if resp.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                open = Some(g.app_id);
                            }
                        }
                    });
                }
                if games.len() > 10 && ui.link(w::body_m(t, t!("See all {n} games", n = games.len()), t.accent)).clicked() {
                    ctx.navigate("profile", Some(format!("{}/games", d.id)));
                }
            });
        });
        if let Some(app) = open {
            ctx.act(crate::shell::game_page(ctx.state, app));
        }
    }

    /// Recently played games (Figma "Recent Activity").
    fn recent_games(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx, id: SteamId) {
        let Some(result) = Self::player_games(ctx, id) else {
            section(ui, t, t!("Recent Activity"), "", |ui| loading_rows(ui, t, 3, t.dense(94.0)));
            return;
        };
        let Ok(mut games) = result else { return };
        let recent_minutes: u64 = games.iter().map(|g| g.playtime_2weeks).sum();
        games.sort_by_key(|g| std::cmp::Reverse((g.playtime_2weeks, g.last_played)));
        let note = t!("{time} past 2 weeks", time = ui::playtime(recent_minutes));
        let shown: Vec<_> = games.iter().filter(|g| g.last_played.is_some() || g.playtime_2weeks > 0).take(3).cloned().collect();
        let mut open = None;
        section(ui, t, t!("Recent Activity"), &note, |ui| {
            if shown.is_empty() {
                ui.label(w::body_m(t, t!("No recent games."), t.text_faint));
            }
            for g in &shown {
                if game_row(ui, t, ctx, g) {
                    open = Some(g.app_id);
                }
            }
            if ui.link(w::body_m(t, t!("See all {n} games", n = games.len()), t.accent)).clicked() {
                ctx.navigate("profile", Some(format!("{id}/games")));
            }
        });
        if let Some(app) = open {
            ctx.act(crate::shell::game_page(ctx.state, app));
        }
    }

    fn showcases(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx, d: &FrameData) {
        let replay = d.info.as_ref().and_then(|i| i.replay);
        let language = i18n::language().steam_name();
        let key = (d.id, language.to_string());
        match ctx.state.profile_showcases.get(&d.id).filter(|(lang, _)| lang == language) {
            Some((_, Ok(cards))) => {
                let mut open = None;
                for card in cards {
                    open = draw_showcase(ui, t, card).or(open);
                }
                if let Some(id) = open {
                    ctx.act(crate::shell::game_page(ctx.state, id));
                }
            }
            Some((_, Err(error))) => {
                let retry = section(ui, t, t!("Showcases"), "", |ui| {
                    ui.label(w::body_m(t, t!("Couldn't load showcases"), t.text_dim)).on_hover_text(error);
                    w::button(ui, t, Some(icons::REFRESH), t!("Try again"), w::Kind::Secondary, w::Size::Sm).clicked()
                });
                if retry {
                    ctx.send(Command::LoadProfileShowcases { steam_id: d.id, language: key.1, replay });
                }
            }
            None if self.showcase_requested.insert(key.clone()) => {
                ctx.send(Command::LoadProfileShowcases { steam_id: d.id, language: key.1, replay });
            }
            None => {}
        }
    }

    /// Profile comments, with posting. Respects profiles that hide or turn
    /// off comments (Steam answers with the reason, which is shown).
    fn comments(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx, id: SteamId, mine: bool) {
        if self.comments_requested.insert(id) {
            ctx.send(Command::LoadComments { steam_id: id, start: 0 });
        }
        let data = ctx.state.comments.get(&id).cloned();
        let note = match &data {
            Some(Ok(c)) if c.total == 0 => t!("No comments yet").to_string(),
            Some(Ok(c)) => t!("{n} comments", n = c.total).to_string(),
            _ => String::new(),
        };
        section(ui, t, t!("Comments"), &note, |ui| {
            let data = match data {
                None => return loading_rows(ui, t, 2, t.dense(44.0)),
                Some(Err(e)) => {
                    let why = if e.to_lowercase().contains("private") {
                        t!("This profile's comments are private.").to_string()
                    } else {
                        t!("Comments aren't available on this profile: {reason}", reason = i18n::tr_dyn(&e))
                    };
                    ui.horizontal(|ui| {
                        ui.label(w::body_m(t, icons::LOCK_SIMPLE, t.text_faint));
                        ui.label(w::body_m(t, why, t.text_dim));
                    });
                    return;
                }
                Some(Ok(c)) => c,
            };
            // Composer: your picture and the field, like the design.
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = t.spacing.md - 1.0;
                let me = ctx.state.persona(ctx.state.steam_id);
                let size = t.height_of(&t.components.input, 34.0).max(t.dense(41.0));
                let (av, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
                if !w::paint_cover(ui, av, &art::avatar(me.avatar_hash.as_deref()), t.corner_small()) {
                    w::skeleton(ui, t, av, t.corner_small());
                }
                ui.painter().rect_stroke(av, t.corner_small(), Stroke::new(t.dense(2.0), t.text_dim), egui::StrokeKind::Inside);
                let hint = if mine { t!("Write a comment on your profile…") } else { t!("Add a comment…") };
                let rows = if self.comment_draft.is_empty() { 1 } else { 3 };
                let width = ui.available_width();
                w::text_input(ui, t, &mut self.comment_draft, hint, width, rows);
            });
            if !self.comment_draft.is_empty() {
                ui.horizontal(|ui| {
                    let text = self.comment_draft.trim().to_string();
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add_enabled_ui(!text.is_empty() && text.chars().count() <= 1000, |ui| {
                            if w::button(ui, t, Some(icons::SEND), t!("Post comment"), w::Kind::Primary, w::Size::Sm).clicked() {
                                ctx.send(Command::PostComment { steam_id: id, text });
                            }
                        });
                        ui.label(w::body_s(t, format!("{}/1000", self.comment_draft.chars().count()), t.text_faint));
                    });
                });
            }
            for c in &data.items {
                inset(ui, t, |ui| {
                    ui.horizontal_top(|ui| {
                        let (av, resp) = ui.allocate_exact_size(vec2(t.dense(36.0), t.dense(36.0)), Sense::click());
                        match &c.avatar {
                            Some(u) => {
                                if !w::paint_cover(ui, av, u, t.corner_small()) {
                                    w::skeleton(ui, t, av, t.corner_small());
                                }
                            }
                            None => w::placeholder(ui, t, av, "", t.corner_small()),
                        }
                        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            ctx.navigate("profile", Some(c.author.to_string()));
                        }
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.horizontal(|ui| {
                                if ui.add(egui::Label::new(w::body_m(t, &c.name, t.accent)).sense(Sense::click())).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                                    ctx.navigate("profile", Some(c.author.to_string()));
                                }
                                if c.time > 0 {
                                    ui.label(w::body_s(t, ui::ago(c.time), t.text_faint));
                                }
                                // Steam lets you delete any comment on your profile, and your own anywhere.
                                if mine || c.author == ctx.state.steam_id {
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if w::icon_button(ui, t, icons::TRASH, t!("Delete comment"), false, 0).clicked() {
                                            ctx.send(Command::DeleteComment { steam_id: id, comment_id: c.id });
                                        }
                                    });
                                }
                            });
                            w::markup_label(ui, c.html.trim(), t.typography.body_m.size, t.text);
                        });
                    });
                });
            }
            // Older and newer pages, 20 at a time (like Steam's comment pages).
            let start = self.comment_start.get(&id).copied().unwrap_or(0);
            if data.total as usize > data.items.len() {
                ui.horizontal(|ui| {
                    let mut go = None;
                    ui.add_enabled_ui(start > 0, |ui| {
                        if w::button(ui, t, Some(icons::CARET_LEFT), t!("Newer"), w::Kind::Ghost, w::Size::Sm).clicked() {
                            go = Some(start.saturating_sub(20));
                        }
                    });
                    let page = start / 20 + 1;
                    let pages = data.total.div_ceil(20).max(1);
                    ui.label(w::body_s(t, t!("Page {page} of {pages}", page = page, pages = pages), t.text_dim));
                    ui.add_enabled_ui(start + 20 < data.total, |ui| {
                        if w::button(ui, t, Some(icons::CARET_RIGHT), t!("Older"), w::Kind::Ghost, w::Size::Sm).clicked() {
                            go = Some(start + 20);
                        }
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if w::icon_button(ui, t, icons::REFRESH, t!("Refresh"), false, 0).clicked() {
                            go = Some(0);
                        }
                    });
                    if let Some(s) = go {
                        self.comment_start.insert(id, s);
                        ctx.send(Command::LoadComments { steam_id: id, start: s });
                    }
                });
            }
        });
    }

    /// Someone's games (Figma "games" `455:9708`): sorting and search
    /// above, ten to a page.
    fn games_page(&mut self, ui: &mut Ui, t: &Theme, ctx: &mut Ctx, d: &FrameData) {
        let games = match Self::player_games(ctx, d.id) {
            None => return section(ui, t, "", "", |ui| loading_rows(ui, t, 6, t.dense(94.0))),
            Some(Err(e)) => {
                let body = if e == "private" { t!("Its owner has chosen not to show their games.").to_string() } else { e };
                return section(ui, t, "", "", |ui| w::empty(ui, t, icons::LOCK_SIMPLE, t!("These games are hidden"), &body));
            }
            Some(Ok(g)) => g,
        };
        let hours: u64 = games.iter().map(|g| g.playtime_minutes).sum::<u64>() / 60;
        let shared = if d.mine { 0 } else { games.iter().filter(|g| ctx.state.apps.as_ref().is_some_and(|a| a.contains_key(&g.app_id))).count() };
        let mut note = t!("{n} games · {hours} hours on record", n = games.len(), hours = hours);
        if !d.mine && shared > 0 {
            note = format!("{note} · {}", t!("{n} in common with you", n = shared));
        }
        let q = self.games_search.trim().to_lowercase();
        let mut list: Vec<_> = games.iter().filter(|g| q.is_empty() || g.name.to_lowercase().contains(&q)).cloned().collect();
        match self.games_sort {
            GameSort::Recent => list.sort_by_key(|g| std::cmp::Reverse(g.last_played.unwrap_or(0))),
            GameSort::Playtime => list.sort_by_key(|g| std::cmp::Reverse(g.playtime_minutes)),
            GameSort::Name => list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
        }
        let pages = list.len().div_ceil(GAMES_PER_PAGE).max(1);
        self.games_page = self.games_page.min(pages - 1);
        let mut open = None;
        section(ui, t, "", &note, |ui| {
            // The tabs strip: sorting on the left, search on the right.
            w::component_frame(t, &t.components.segmented).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let before = self.games_sort;
                    for (s, label) in [(GameSort::Recent, t!("Recently Played")), (GameSort::Playtime, t!("Playtime")), (GameSort::Name, t!("Name"))] {
                        if w::sort_chip(ui, t, label, self.games_sort == s).clicked() {
                            self.games_sort = s;
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let width = ui.available_width().clamp(120.0, 240.0);
                        if w::search(ui, t, &mut self.games_search, t!("Search games"), width).changed() {
                            self.games_page = 0;
                        }
                    });
                    if before != self.games_sort {
                        self.games_page = 0;
                    }
                });
            });
            if list.is_empty() {
                ui.label(w::body_m(t, t!("No games match your search."), t.text_faint));
            }
            for g in list.iter().skip(self.games_page * GAMES_PER_PAGE).take(GAMES_PER_PAGE) {
                if game_row(ui, t, ctx, g) {
                    open = Some(g.app_id);
                }
            }
            if let Some(p) = pager(ui, t, self.games_page, pages) {
                self.games_page = p;
            }
        });
        if let Some(app) = open {
            ctx.act(crate::shell::game_page(ctx.state, app));
        }
    }
}

/// One game with its picture, last played date and hours (Figma's recent
/// activity rows); true when clicked. Opens it in your library if you own
/// it, else the store.
fn game_row(ui: &mut Ui, t: &Theme, ctx: &Ctx, g: &model::PlayerGame) -> bool {
    let owned = ctx.state.apps.as_ref().is_some_and(|a| a.contains_key(&g.app_id));
    let c = &t.components.profile_inset;
    let pad = t.padding_of(c).max(vec2(t.spacing.xs, t.spacing.xs));
    let art_width = (ui.available_width() * 0.26).min(t.dense(182.0));
    let img_h = (art_width * 215.0 / 460.0).max(t.dense(58.0));
    let h = img_h + pad.y * 2.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    if ui.is_rect_visible(rect) {
        let look = t.look(c, w::interact(ui, &resp, false));
        w::paint_box(ui, t, rect, c, &look, 0.0);
        let img = Rect::from_min_size(rect.min + pad, vec2(art_width, img_h));
        w::image_or_title(ui, t, img, &art::header(g.app_id), &g.name, t.corner_small());
        let meta = Rect::from_min_max(pos2(img.right() + t.spacing.md, img.top()), rect.max - pad);
        let mut info = ui.new_child(egui::UiBuilder::new().max_rect(meta).layout(Layout::top_down(Align::Min)));
        info.set_clip_rect(meta.intersect(ui.clip_rect()));
        info.spacing_mut().item_spacing.y = t.spacing.xs;
        info.add(egui::Label::new(w::heading_s(t, &g.name, t.text)).truncate().selectable(false));
        let hours = t!("{time} on record", time = ui::playtime(g.playtime_minutes));
        let detail = if g.playtime_2weeks > 0 {
            let recent = t!("{time} past 2 weeks", time = ui::playtime(g.playtime_2weeks));
            format!("{hours}  ·  {recent}")
        } else {
            hours
        };
        info.add(egui::Label::new(w::body_m(t, detail, t.text_dim)).truncate().selectable(false));
        info.horizontal_wrapped(|ui| {
            if let Some(when) = g.last_played {
                ui.label(w::body_s(t, format!("{}  {}", icons::CALENDAR, ui::date(when)), t.text_dim));
            }
            if owned {
                ui.label(w::body_s(t, format!("{}  {}", icons::CHECK, t!("In your library")), t.online));
            }
        });
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked()
}

/// The color of the level badge changes every ten levels.
pub(crate) fn level_badge(ui: &mut Ui, t: &Theme, level: u32, size: f32) {
    let (r, response) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, t!("Level {n}", n = level)));
    paint_level_badge(ui, t, level, r.center(), size);
}

fn paint_level_badge(ui: &Ui, t: &Theme, level: u32, center: egui::Pos2, size: f32) {
    let colors = [0x9B9B9B, 0xC02942, 0xD95B43, 0xFECC23, 0x467A3C, 0x4E8DDB, 0x7652C9, 0xC252C9, 0x542437, 0x997C52];
    let c = colors[(level as usize / 10) % colors.len()];
    let color = egui::Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8);
    ui.painter().circle_stroke(center, size / 2.0 - 1.0, Stroke::new(t.dense(2.0), color));
    ui.painter().text(center, Align2::CENTER_CENTER, level.to_string(), w::font_semibold(size * 0.39), t.text);
}

/// "85 XP to reach Level 19" in your language (other XP lines stay as Steam
/// writes them).
fn next_level_text(s: &str) -> String {
    let num = |x: &str| -> Option<String> { let x = x.trim(); (!x.is_empty() && x.chars().all(|c| c.is_ascii_digit() || c == ',')).then(|| x.to_string()) };
    match s.trim().split_once(" XP to reach Level ") {
        Some((xp, level)) if num(xp).is_some() && num(level).is_some() => t!("{xp} XP to reach level {level}", xp = xp.trim(), level = level.trim()),
        _ => s.to_string(),
    }
}

/// "Unlocked …" in your language and time zone.
fn unlocked_text(b: &model::Badge) -> String {
    if b.unlocked_at > 0 { t!("Unlocked {date}", date = ui::date_time(b.unlocked_at)) } else { b.unlocked.clone() }
}

/// A badge picture with its name and details on hover.
pub(super) fn badge_icon(ui: &mut Ui, t: &Theme, badge: &model::Badge, size: f32) {
    let (r, resp) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    match &badge.icon {
        Some(u) => {
            if !w::paint_contain(ui, r, u, Align2::CENTER_CENTER) {
                w::skeleton(ui, t, r, t.corner_small());
            }
        }
        None => w::placeholder(ui, t, r, "", t.corner_small()),
    }
    let tip = [badge.title.clone(), badge.detail.clone(), unlocked_text(badge)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
    if resp.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && !badge.url.is_empty() {
        crate::links::open_http(&badge.url);
    }
}

/// What [`their_actions`] asks to confirm first.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Confirm {
    Remove,
    Block,
}

fn confirm_id(id: SteamId) -> egui::Id {
    egui::Id::unique(("profile-confirm", id))
}

/// The buttons on someone else's profile, like Steam's: what fits your
/// relationship (add, accept, cancel, unblock), Message for friends, and
/// "More" with the rest. Drawn right to left.
fn their_actions(ui: &mut Ui, t: &Theme, d: &FrameData, go: &mut Vec<Go>) {
    let id = d.id;
    let rel = d.relationship;
    let link = format!("https://steamcommunity.com/profiles/{id}");
    // "More": the rest of what you can do.
    let more = w::icon_box(ui, t, icons::DOTS, t!("More"), false);
    egui::Popup::menu(&more).width(t.dense(240.0)).show(|ui| {
        if rel == Relationship::RequestRecipient && w::menu_item(ui, t, icons::X, t!("Ignore")).clicked() {
            go.push(Go::Send(Command::RemoveFriend { steam_id: id }));
        }
        if w::menu_item(ui, t, icons::LINK, t!("Copy profile link")).clicked() {
            ui.ctx().copy_text(link.clone());
            go.push(Go::Act(Action::Toast(t!("Copied: {what}", what = link.as_str()))));
        }
        if w::menu_item(ui, t, icons::EXTERNAL, t!("View on Steam")).clicked() {
            crate::links::open_http(&link);
        }
        if w::menu_item(ui, t, icons::BACKPACK, t!("Inventory")).clicked() {
            go.push(Go::Nav("profile", Some(format!("{id}/inventory"))));
        }
        ui.separator();
        if rel == Relationship::Friend && w::menu_item_tinted(ui, t, icons::USER, t!("Remove friend"), Some(t.danger)).clicked() {
            ui.ctx().data_mut(|m| m.insert_temp(confirm_id(id), Confirm::Remove));
        }
        if rel == Relationship::Blocked {
            if w::menu_item(ui, t, icons::LOCK_SIMPLE, t!("Unblock")).clicked() {
                go.push(Go::Send(Command::BlockFriend { steam_id: id, block: false }));
            }
        } else if w::menu_item_tinted(ui, t, icons::LOCK_SIMPLE, t!("Block"), Some(t.danger)).clicked() {
            ui.ctx().data_mut(|m| m.insert_temp(confirm_id(id), Confirm::Block));
        }
        // Steam takes reports on its own page (under its "More" button there).
        if w::menu_item(ui, t, icons::WARNING, t!("Report on Steam…")).clicked() {
            crate::links::open_http(&link);
        }
    });
    let button = |ui: &mut Ui, icon: &str, label: &str, kind: w::Kind| w::button(ui, t, Some(icon), label, kind, w::Size::Md).clicked();
    match rel {
        Relationship::Friend => {
            if button(ui, icons::CHAT, t!("Message"), w::Kind::Primary) {
                go.push(Go::Act(Action::OpenChat(id)));
            }
        }
        Relationship::RequestRecipient => {
            if button(ui, icons::CHECK, t!("Accept"), w::Kind::Primary) {
                go.push(Go::Send(Command::AddFriend { steam_id: id }));
            }
        }
        Relationship::RequestInitiator => {
            if button(ui, icons::X, t!("Cancel invite"), w::Kind::Secondary) {
                go.push(Go::Send(Command::RemoveFriend { steam_id: id }));
            }
        }
        Relationship::Blocked => {
            ui.label(w::body_m(t, t!("Blocked"), t.text_dim));
        }
        _ => {
            if button(ui, icons::USER_PLUS, t!("Add Friend"), w::Kind::Primary) {
                go.push(Go::Send(Command::AddFriend { steam_id: id }));
                go.push(Go::Act(Action::Toast(t!("Friend invite sent").to_string())));
            }
        }
    }
}

/// "Are you sure?" for removing or blocking, asked from [`their_actions`].
fn confirm(ui: &mut Ui, t: &Theme, d: &FrameData, go: &mut Vec<Go>) {
    let key = confirm_id(d.id);
    let Some(what) = ui.ctx().data(|m| m.get_temp::<Confirm>(key)) else { return };
    let mut close = false;
    egui::Modal::new(key.with("modal")).show(ui.ctx(), |ui| {
        ui.set_width(t.dense(400.0));
        let (title, body, label, cmd) = match what {
            Confirm::Remove => (t!("Remove {name} from your friends?", name = d.name.as_str()), String::new(), t!("Remove friend"), Command::RemoveFriend { steam_id: d.id }),
            Confirm::Block => (
                t!("Block all communication with {name}?", name = d.name.as_str()),
                t!("They'll be removed from your friends and can't message you or invite you.").to_string(),
                t!("Block"),
                Command::BlockFriend { steam_id: d.id, block: true },
            ),
        };
        ui.add(egui::Label::new(w::heading_s(t, title, t.text)).wrap());
        if !body.is_empty() {
            ui.add_space(t.spacing.xs);
            ui.add(egui::Label::new(w::body_m(t, body, t.text_dim)).wrap());
        }
        ui.add_space(t.spacing.lg);
        ui.horizontal(|ui| {
            if w::button(ui, t, None, label, w::Kind::Danger, w::Size::Md).clicked() {
                go.push(Go::Send(cmd));
                close = true;
            }
            if w::button(ui, t, None, t!("Cancel"), w::Kind::Ghost, w::Size::Md).clicked() {
                close = true;
            }
        });
    });
    if close || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        ui.ctx().data_mut(|m| m.remove::<Confirm>(key));
    }
}

// ---------- moving pictures: animated avatars, frames and backgrounds ----------

/// The app's async runtime, for the background videos.
static RUNTIME: std::sync::OnceLock<tokio::runtime::Handle> = std::sync::OnceLock::new();

/// Called once when the extensions are made.
pub fn set_runtime(rt: tokio::runtime::Handle) {
    let _ = RUNTIME.set(rt);
}

thread_local! {
    /// Background videos playing, by address, with the frame each was last
    /// drawn in ([`FRAME`]).
    static VIDEOS: std::cell::RefCell<std::collections::HashMap<String, (video::Player, u64)>> = Default::default();
    /// The main window's frames so far (counted by [`drop_hidden_videos`]).
    static FRAME: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Called once a frame: a background video that wasn't drawn last frame
/// (its page was left) is stopped and freed: its decoder, its frames and
/// the downloaded file. A paused player kept all of that before.
pub fn drop_hidden_videos() {
    let frame = FRAME.with(|f| {
        f.set(f.get() + 1);
        f.get()
    });
    VIDEOS.with(|v| v.borrow_mut().retain(|_, (_, last)| frame.saturating_sub(*last) <= 2));
}

/// How many background videos are kept (memory log).
pub fn video_count() -> usize {
    VIDEOS.with(|v| v.borrow().len())
}

/// Play an MP4 looped and muted, covering `rect`. False until its first
/// frame is ready, and when it can't play (draw the still picture then).
pub(crate) fn paint_video(ui: &Ui, rect: Rect, url: &str, radius: CornerRadius) -> bool {
    let Some(rt) = RUNTIME.get() else { return false };
    if crate::links::validate_http_url(url).is_none() {
        return false;
    }
    let pass = FRAME.with(|f| f.get());
    VIDEOS.with(|v| {
        let mut v = v.borrow_mut();
        let entry = v.entry(url.to_string()).or_insert_with(|| {
            let opts = video::Options { autoplay: true, muted: true, volume: 0.0, looping: true, width: 1920 };
            (video::Player::new(rt, ui.ctx(), video::Source::Mp4(url.to_string()), opts), pass)
        });
        entry.1 = pass;
        let p = &mut entry.0;
        if p.status() == video::Status::Failed {
            return false;
        }
        p.poll(ui.ctx());
        let Some((tex, size)) = p.texture() else { return false };
        let (want, have) = (rect.width() / rect.height().max(1.0), size.x / size.y.max(1.0));
        let uv = if have > want {
            let w = want / have;
            Rect::from_min_max(egui::pos2((1.0 - w) / 2.0, 0.0), egui::pos2((1.0 + w) / 2.0, 1.0))
        } else {
            let h = have / want;
            Rect::from_min_max(egui::pos2(0.0, (1.0 - h) / 2.0), egui::pos2(1.0, (1.0 + h) / 2.0))
        };
        ui.painter_at(rect).add(egui::epaint::RectShape::filled(rect, radius, egui::Color32::WHITE).with_texture(tex, uv));
        true
    })
}

/// A picture covering `rect`; an animated GIF (animated avatars) plays.
pub(crate) fn paint_picture(ui: &Ui, rect: Rect, url: &str, radius: CornerRadius) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or(url).to_lowercase();
    if path.ends_with(".gif") {
        if w::image_state(ui, url) == w::ImageState::Missing {
            return false;
        }
        egui::Image::new(url.to_string()).corner_radius(radius).paint_at(ui, rect);
        return true;
    }
    w::paint_cover(ui, rect, url, radius)
}

/// A profile background in `rect`: its video when it has one (the still
/// until the video shows, or if it can't play), full screen or at its own
/// size (across the top, not stretched to the bottom). False when there's
/// nothing to show.
pub(crate) fn paint_profile_background(ui: &Ui, t: &Theme, rect: Rect, still: Option<&str>, video: Option<&str>, full: bool) -> bool {
    let area = if full { rect } else { Rect::from_min_size(rect.min, vec2(rect.width(), (rect.width() * 9.0 / 16.0).min(rect.height()))) };
    if !full {
        ui.painter().rect_filled(rect, CornerRadius::ZERO, t.chrome);
    }
    if video.is_some_and(|v| paint_video(ui, area, v, CornerRadius::ZERO)) {
        return true;
    }
    still.is_some_and(|s| w::paint_cover(ui, area, s, CornerRadius::ZERO))
}

#[cfg(test)]
mod tests {
    use extensions::Extension;

    /// The top bar's name menu opens your own parts with no id.
    #[test]
    fn own_parts_without_an_id() {
        let mut p = super::Profile::default();
        for (arg, sub) in [("friends", super::Sub::Friends), ("badges", super::Sub::Badges), ("games", super::Sub::Games), ("inventory", super::Sub::Inventory)] {
            p.on_navigate("profile", Some(arg));
            assert!(p.viewing.is_none() && p.sub == sub, "{arg}");
        }
        p.on_navigate("profile", Some("76561197960265729/friends"));
        assert!(p.viewing == Some(76561197960265729) && p.sub == super::Sub::Friends);
        p.on_navigate("profile", None);
        assert!(p.viewing.is_none() && p.sub == super::Sub::None);
    }
}
