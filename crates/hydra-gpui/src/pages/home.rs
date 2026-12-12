//! pages/home: the Hydra Recap 2026 banner, the Hot now / Top games of the
//! week / Games to beat buttons (the flame animates while Hot is hovered),
//! Surprise me (Steam250), and twelve catalogue cards.

use std::cell::RefCell;
use std::sync::Arc;
use std::time::Instant;

use gpui::{
    SharedString,
    linear_color_stop, linear_gradient,
    BoxShadow, Context, EventEmitter, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Render, RenderImage, StatefulInteractiveElement, Styled, Window, canvas, div, img, prelude::*,
    px, relative,
};
use hydra_core::api::{ApiError, HydraApi, Options};
use hydra_media::clip::Clip;
use serde_json::Value;

use crate::app::{self, tr};
use crate::components::game_card::{CatalogueCard, game_card};
use crate::components::skeleton::skeleton;
use crate::components::{ButtonTheme, ScrollArea, button};
use crate::geom::{POSITION_CENTER, cover_fit_at, image_aspect, scaled};
use crate::nav::{GameRoute, NavEvent, encode};
use crate::pages::home_data;
use crate::theme::{self, Tween, black, ease, hex, white};
use crate::{gifs, shell, ui_thread};

/// `GET /catalogue/featured?language=` (public): Big Picture's hero, with a
/// fixed "en". The main window shows the Recap banner in its place.
pub fn fetch_featured(api: &HydraApi, language: &str) -> Result<Value, ApiError> {
    api.get(
        "/catalogue/featured",
        &[("language", language.to_string())],
        Options::public(),
    )
}

/// `GET /catalogue/{category}?take=&skip=0` and one `downloadSourceIds[]`
/// per source (newest first; public). The main window takes 12, Big
/// Picture's home rows 24 (12 for the hard platinums).
pub fn fetch_catalogue(
    api: &HydraApi,
    category: &str,
    take: usize,
    sources: &[Value],
) -> Result<Value, ApiError> {
    let mut query: Vec<(&str, String)> = vec![("take", take.to_string()), ("skip", "0".into())];
    for source in sources {
        if let Some(id) = source.get("id").and_then(|v| {
            v.as_str()
                .map(str::to_string)
                .or_else(|| v.as_i64().map(|n| n.to_string()))
        }) {
            query.push(("downloadSourceIds[]", id));
        }
    }
    api.get(&format!("/catalogue/{category}"), &query, Options::public())
}

/// The Hydra Recap 2026 banner: a 1920x620 VP9 WebM, 24 s at
/// 30 fps without sound, and its first frame as a WebP poster. The title is
/// part of the video, so nothing is drawn on it.
static RECAP_VIDEO: &[u8] = include_bytes!("../../assets/recap/recap-2026-banner.webm");
static RECAP_POSTER: &[u8] = include_bytes!("../../assets/recap/recap-2026-banner-poster.webp");
const RECAP_URL: &str = "https://hydrarecap.com";
/// The banner's own 3840x1240 ratio (`aspect-ratio: 3840 / 1240`): the
/// height is known before the video loads, and narrow windows show the
/// whole frame.
const RECAP_ASPECT: f32 = 3840.0 / 1240.0;
/// `object-position: center 45%`: wide windows crop the top and bottom, and
/// the banner's title block sits a little above the middle.
const RECAP_FOCUS_Y: f32 = 0.45;
/// The hero's `max-height`, and in a window at least 800px tall.
const HERO_MAX_HEIGHT: f32 = 300.0;
const HERO_TALL_MAX_HEIGHT: f32 = 400.0;
/// `transform: scale(1.02)` on hover: the zoom added at the hover's end.
const HERO_HOVER_ZOOM: f32 = 0.02;

thread_local! {
    /// The poster, decoded once: returning to Home paints it at once.
    static RECAP_STILL: RefCell<Option<Arc<RenderImage>>> = const { RefCell::new(None) };
    /// The shuffled Steam250 list and position.
    static RANDOM: RefCell<(Vec<(String, String)>, usize)> = const { RefCell::new((Vec::new(), 0)) };
}

/// One step through the shuffled list (reshuffled at its end); `None` while
/// it is empty.
fn advance_random() -> Option<(String, String)> {
    RANDOM.with(|r| {
        let mut r = r.borrow_mut();
        if r.0.is_empty() {
            return None;
        }
        r.1 += 1;
        if r.1 == r.0.len() {
            r.1 = 0;
            r.0 = home_data::shuffled(std::mem::take(&mut r.0));
        }
        r.0.get(r.1).cloned()
    })
}

/// The game page's randomizer: loads the Steam250 list first when it is
/// empty; `done` runs on a later turn of the UI thread.
pub fn next_random_game(
    done: impl FnOnce(Option<(String, String)>, &mut gpui::App) + Send + 'static,
) {
    if RANDOM.with(|r| !r.borrow().0.is_empty()) {
        let game = advance_random();
        ui_thread::invoke(move |cx| done(game, cx));
        return;
    }
    ui_thread::spawn("steam250", home_data::steam250_list, move |list, cx| {
        RANDOM.with(|r| {
            let mut r = r.borrow_mut();
            if r.0.is_empty() {
                *r = (home_data::shuffled(list), 0);
            }
        });
        done(advance_random(), cx);
    });
}

// The port's home shelf: our three filters over the feed catalogue.
const CATEGORIES: [&str; 3] = ["all", "new", "updated"];

/// A `grid-auto-flow: column` card row's card width when the theme's
/// .game-card has no px min-width or width.
const DEFAULT_THEME_CARD_WIDTH: f32 = 300.0;

/// The hero card: the newest feed game, its Steam hero art and where it comes
/// from. The desktop fork's `Hero` component.
#[derive(Clone)]
struct Featured {
    shop: String,
    object_id: String,
    title: String,
    description: String,
    image: Option<Arc<RenderImage>>,
}

pub struct HomePage {
    scroll: ScrollArea,
    category: &'static str,
    loading: bool,
    request: u64,
    cards: Vec<CatalogueCard>,
    featured: Option<Featured>,
    /// The banner's poster, then its newest video frame over it.
    poster: Option<Arc<RenderImage>>,
    clip: Option<Arc<Clip>>,
    frame: Option<Arc<RenderImage>>,
    hero_hover: Tween,
    hot_hovered: bool,
    random_ready: bool,
    started: Instant,
    /// Images to drop from the GPU atlas (replaced, or the page closed).
    retired: Vec<Arc<RenderImage>>,
}

impl EventEmitter<NavEvent> for HomePage {}

impl HomePage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut page = HomePage {
            scroll: ScrollArea::new(),
            category: "hot",
            loading: true,
            request: 0,
            cards: Vec::new(),
            featured: None,
            poster: RECAP_STILL.with(|s| s.borrow().clone()),
            clip: None,
            frame: None,
            hero_hover: Tween::new(0.0, 200.0, ease),
            hot_hovered: false,
            random_ready: RANDOM.with(|r| !r.borrow().0.is_empty()),
            started: Instant::now(),
            retired: Vec::new(),
        };
        page.load_featured(cx);
        page.load_catalogue("all", window, cx);
        if !page.random_ready {
            Self::load_random(cx);
        }
        page
    }

    /// Leaving the page: its images leave the GPU atlas.
    pub fn release(&mut self, window: &mut Window) {
        let images = self
            .retired
            .drain(..)
            .chain(self.poster.take())
            .chain(self.frame.take())
            .chain(self.cards.iter_mut().filter_map(|c| c.cover.take()));
        for image in images {
            let _ = window.drop_image(image);
        }
    }

    /// The banner: the poster (decoded once per session), then the video,
    /// looping, while it is on screen. With reduced motion (Windows' "Show
    /// animations" off, and always on software rendering, where every frame
    /// is drawn on the CPU) the poster stays.
    fn load_banner(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.poster.is_none() {
            let weak = cx.entity().downgrade();
            ui_thread::spawn(
                "recap-poster",
                || {
                    image::load_from_memory(RECAP_POSTER)
                        .map_err(|error| log::warn!(target: "renderer", "recap poster: {error}"))
                        .ok()
                        .map(|image| crate::images::render_image(image.to_rgba8()))
                },
                move |poster, cx| {
                    let Some(poster) = poster else { return };
                    RECAP_STILL.with(|s| *s.borrow_mut() = Some(poster.clone()));
                    let _ = weak.update(cx, |page, cx| {
                        page.poster = Some(poster);
                        cx.notify();
                    });
                },
            );
        }
        if !theme::reduced_motion() {
            self.start_clip(window, cx);
        }
    }

    fn start_clip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // frames at the drawn width at most (the window's: the hero spans it)
        let width = (f32::from(window.viewport_size().width) * app::scale()).ceil() as u32;
        let weak = cx.entity().downgrade();
        let clip = Clip::start(RECAP_VIDEO.to_vec(), width, move || {
            let weak = weak.clone();
            ui_thread::invoke(move |cx| {
                let _ = weak.update(cx, |_, cx| cx.notify());
            });
        });
        self.clip = Some(Arc::new(clip));
    }

    /// `GET /catalogue/featured`: the newest feed game, then its hero art.
    fn load_featured(&mut self, cx: &mut Context<Self>) {
        let (api, _db) = (app::api(), app::db());
        let weak = cx.entity().downgrade();
        ui_thread::spawn(
            "home-featured",
            move || {
                api.get(
                    "/catalogue/featured",
                    &[("take", "1".to_string())],
                    Options::public(),
                )
                .ok()
                .and_then(|value| value.as_array()?.first().cloned())
            },
            move |item, cx| {
                let Some(item) = item else { return };
                let text = |key: &str| item.get(key).and_then(Value::as_str).unwrap_or_default().to_string();
                let featured = Featured {
                    shop: text("shop"),
                    object_id: text("objectId"),
                    title: text("title"),
                    description: text("description"),
                    image: None,
                };
                let hero_url = text("libraryHeroImageUrl");
                let weak = weak.clone();
                let _ = weak.update(cx, |page, cx| {
                    page.featured = Some(featured);
                    cx.notify();
                });
                if hero_url.is_empty() {
                    return;
                }
                let image_weak = weak.clone();
                crate::images::load_max_width(hero_url, 1400, move |image, cx| {
                    let _ = image_weak.update(cx, |page, cx| {
                        if let Some(featured) = &mut page.featured {
                            featured.image = Some(image);
                            cx.notify();
                        }
                    });
                });
            },
        );
    }

    fn load_catalogue(
        &mut self,
        category: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.category = category;
        self.loading = true;
        self.request += 1;
        self.started = Instant::now();
        let request = self.request;
        let (api, db) = (app::api(), app::db());
        let weak = cx.entity().downgrade();
        let card_px = (f32::from(window.viewport_size().width) / 2.0 * app::scale()).ceil() as u32;
        ui_thread::spawn(
            "home-catalogue",
            move || {
                // the download sources by createdAt, newest first.
                let sources = crate::pages::catalogue::data::download_sources(&db);
                match fetch_catalogue(&api, category, 12, &sources) {
                    Ok(Value::Array(items)) => items,
                    Ok(other) => {
                        log::warn!(target: "renderer", "Expected an array from /catalogue/{category}, received {other}");
                        Vec::new()
                    }
                    Err(error) => {
                        log::error!(target: "renderer", "catalogue {category}: {error}");
                        Vec::new()
                    }
                }
            },
            move |items, cx| {
                let _ = weak.update(cx, |page, cx| {
                    if page.request != request {
                        return;
                    }
                    let old: Vec<_> = page
                        .cards
                        .iter_mut()
                        .filter_map(|c| c.cover.take())
                        .collect();
                    page.retired.extend(old);
                    page.cards = items.iter().map(CatalogueCard::from_json).collect();
                    page.loading = false;
                    // loading="lazy": all twelve cards are near the viewport.
                    for (index, card) in page.cards.iter().enumerate() {
                        let Some(url) = card.cover_url.clone() else {
                            continue;
                        };
                        let weak = cx.entity().downgrade();
                        crate::images::load_max_width(url, card_px, move |image, cx| {
                            let _ = weak.update(cx, |page, cx| {
                                if page.request == request
                                    && let Some(card) = page.cards.get_mut(index)
                                {
                                    card.cover = Some(image);
                                    cx.notify();
                                } else {
                                    page.retired.push(image);
                                }
                            });
                        });
                    }
                    cx.notify();
                });
            },
        );
    }

    /// A card's hover loads its game's stats, once per card.
    fn load_stats(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(card) = self.cards.get_mut(index) else {
            return;
        };
        if card.stats_requested || card.shop == "custom" {
            return;
        }
        card.stats_requested = true;
        let (shop, object_id) = (card.shop.clone(), card.object_id.clone());
        let (api, db) = (app::api(), app::db());
        let request = self.request;
        let weak = cx.entity().downgrade();
        ui_thread::spawn(
            "game-stats",
            move || home_data::game_stats(&db, &api, &shop, &object_id),
            move |stats, cx| {
                let Some(stats) = stats else { return };
                let _ = weak.update(cx, |page, cx| {
                    if page.request == request
                        && let Some(card) = page.cards.get_mut(index)
                    {
                        card.set_stats(&stats);
                        cx.notify();
                    }
                });
            },
        );
    }

    fn load_random(cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        ui_thread::spawn("steam250", home_data::steam250_list, move |list, cx| {
            let ready = !list.is_empty();
            RANDOM.with(|r| *r.borrow_mut() = (home_data::shuffled(list), 0));
            let _ = weak.update(cx, |page, cx| {
                page.random_ready = ready;
                cx.notify();
            });
        });
    }

    /// The next game of the shuffled list.
    fn surprise(&mut self, cx: &mut Context<Self>) {
        if let Some((object_id, title)) = advance_random() {
            cx.emit(NavEvent::Navigate(format!(
                "/game/steam/{object_id}?title={}&fromRandomizer=1",
                encode(&title)
            )));
        }
    }

    /// button.hero: the Recap banner, which opens hydrarecap.com. `fill`: a
    /// theme's grid gives it its flexible row (what the header and the
    /// cards leave) in place of its own height.
    fn hero(
        &mut self,
        now: Instant,
        tall: bool,
        fill: bool,
        reduced: bool,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        // reduced motion: no zoom on hover
        let t = if reduced { 0.0 } else { self.hero_hover.value(now) };
        let featured = self.featured.clone();
        let route = featured.as_ref().map(|f| GameRoute {
            shop: f.shop.clone(),
            object_id: f.object_id.clone(),
            title: f.title.clone(),
        });
        let title = featured.as_ref().map(|f| f.title.clone()).unwrap_or_default();
        let description = featured
            .as_ref()
            .map(|f| f.description.clone())
            .unwrap_or_default();
        let media = featured.as_ref().and_then(|f| f.image.clone());

        let mut card = div()
            .id("home-hero")
            .relative()
            .w_full()
            .when(!fill, |d| {
                d.max_h(px(if tall { 400. } else { 300. }))
            })
            .flex_none()
            .overflow_hidden()
            // the desktop fork gives the art-less hero a surface, not a hole
            .bg(hex(0x212121))
            .shadow(vec![
                BoxShadow::new(px(0.), px(0.), black(1.0)).blur_radius(px(15.)),
            ])
            .when(!fill, |d| d.h(px(if tall { 400. } else { 300. })))
            .when(!reduced, |d| {
                d.on_hover(cx.listener(|page: &mut HomePage, hovered: &bool, _, cx| {
                    page.hero_hover
                        .set(if *hovered { 1.0 } else { 0.0 }, Instant::now());
                    cx.notify();
                }))
            });

        if let Some(route) = route {
            card = card.cursor_pointer().on_click(cx.listener(
                move |_, _, _, cx| cx.emit(NavEvent::game(route.clone())),
            ));
        }

        card.child(
            div()
                .absolute()
                .inset_0()
                .child(match media {
                    Some(media) => canvas(
                        |_, _, _| (),
                        move |bounds, _, window, _| {
                            // `object-fit: cover`, scaled 1.02 on hover
                            let fit = cover_fit_at(
                                scaled(bounds, 1.0 + HERO_HOVER_ZOOM * t),
                                image_aspect(&media),
                                POSITION_CENTER,
                                RECAP_FOCUS_Y,
                            );
                            let _ = window.paint_image(
                                bounds,
                                fit,
                                Default::default(),
                                0.0,
                                media.clone(),
                                0,
                                false,
                            );
                        },
                    )
                    .absolute()
                    .inset_0()
                    .into_any_element(),
                    None => div().into_any_element(),
                }),
        )
        // the scrim the desktop fork's `.hero__backdrop` paints
        .child(div().absolute().inset_0().bg(black(0.35)).into_any_element())
        .child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .flex_col()
                .justify_end()
                .gap(px(8.))
                .p(px(24.))
                .child(
                    div()
                        .text_size(px(30.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(white(0.95))
                        .child(title),
                )
                .child(
                    div()
                        .max_w(px(700.))
                        .text_size(px(14.))
                        .text_color(white(0.7))
                        .child(description),
                ),
        )
        .child(
            div()
                .absolute()
                .inset_0()
                .border_1()
                .border_color(theme::border()),
        )
        .into_any_element()
    }

    /// A card as the desktop fork draws it (`game-card.scss`): 180px tall,
    /// 4px corners, cover, a bottom-half gradient, the title and the source
    /// badges. Not the storefront card the new UI ships with.
    fn feed_card(
        &self,
        index: usize,
        card: &CatalogueCard,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let route = GameRoute {
            shop: card.shop.clone(),
            object_id: card.object_id.clone(),
            title: card.title.to_string(),
        };
        let cover = card.cover.clone();
        let title = card.title.to_string();
        let sources = card.sources.clone();
        let mut badges = div().flex().flex_wrap().gap(px(8.));
        for source in &sources {
            badges = badges.child(
                div()
                    .px(px(8.))
                    .py(px(4.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(gpui::rgba(0xffffff20))
                    .bg(gpui::rgba(0xffffff1a))
                    .text_size(px(11.))
                    .text_color(hex(0xf0f1f7))
                    .child(SharedString::from(source.to_string())),
            );
        }
        div()
            .id(("home-feed-card", index))
            .relative()
            .w_full()
            .h(px(180.))
            .rounded(px(4.))
            .border_1()
            .border_color(theme::border())
            .overflow_hidden()
            .cursor_pointer()
            .shadow(vec![
                BoxShadow::new(px(0.), px(0.), black(1.0)).blur_radius(px(15.)),
            ])
            .on_hover(cx.listener(move |page: &mut HomePage, hovered: &bool, _, cx| {
                if let Some(card) = page.cards.get_mut(index) {
                    card.hover.set(if *hovered { 1.0 } else { 0.0 }, Instant::now());
                }
                cx.notify();
            }))
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(NavEvent::game(route.clone()))
            }))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .child(match cover {
                        Some(image) => canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                let fit = crate::geom::cover_fit(bounds, image_aspect(&image));
                                let _ = window.paint_image(
                                    bounds,
                                    fit,
                                    Default::default(),
                                    0.0,
                                    image.clone(),
                                    0,
                                    false,
                                );
                            },
                        )
                        .absolute()
                        .inset_0()
                        .into_any_element(),
                        None => div().into_any_element(),
                    }),
            )
            // `linear-gradient(0deg, rgba(0,0,0,0.7) 50%, transparent 100%)`
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(linear_gradient(
                        0.,
                        linear_color_stop(black(0.7), 50.),
                        linear_color_stop(black(0.0), 100.),
                    )),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .justify_end()
                    .gap(px(8.))
                    .p(px(8.))
                    .px(px(16.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::BOLD)
                            .text_color(hex(0xdadbe1))
                            .child(SharedString::from(title)),
                    )
                    .child(badges),
            )
            .into_any_element()
    }

    fn header(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        // ul.home__buttons-list: our three pills, 6px apart, page padding 24
        let current = self.category;
        let mut row = div().flex().gap(px(6.));
        for (index, category) in CATEGORIES.iter().enumerate() {
            let active = *category == current;
            let mut pill = div()
                .id(("home-pill", index))
                .px(px(12.))
                .py(px(5.))
                .rounded_full()
                .border_1()
                .border_color(if active { hex(0xf0f1f7) } else { theme::border() })
                .text_size(px(12.))
                .cursor_pointer()
                .child(tr(&format!("home.{category}")));
            pill = if active {
                pill.bg(hex(0xf0f1f7)).text_color(hex(0x0d0d0d))
            } else {
                pill.text_color(hex(0xd0d1d7))
            };
            row = row.child(pill.on_click(cx.listener(
                move |page: &mut HomePage, _, window, cx| {
                    if page.category != *category {
                        page.load_catalogue(category, window, cx);
                        cx.notify();
                    }
                },
            )));
        }
        // section.home__header: filters on the left, padding 24 all round
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .p(px(24.))
            .child(row)
            .into_any_element()
    }

    fn title(&self) -> gpui::AnyElement {
        let flame = gifs::get("flame-animated", 32.);
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(24.))
            .h(px(28.))
            // h2.home__title (a theme may hide it)
            .map(|d| crate::custom_theme::apply::base(d, crate::custom_theme::slot::HOME_TITLE))
            .children(flame.map(|f| {
                // div.home__title-icon
                div()
                    .relative()
                    .size(px(24.))
                    .flex_none()
                    .map(|d| {
                        let slot = crate::custom_theme::slot::HOME_TITLE_ICON;
                        crate::custom_theme::apply::boxed(
                            crate::custom_theme::apply::base(d, slot),
                            slot,
                            crate::custom_theme::apply::BoxProps::SIZE,
                        )
                    })
                    .child(img(f).absolute().left(px(-4.)).top(px(-4.)).size(px(32.)))
            }))
            .child(
                // h2.home__title
                div()
                    .text_size(px(21.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(hex(theme::BODY))
                    .map(|d| {
                        crate::custom_theme::apply::text(d, crate::custom_theme::slot::CONTENT_H2)
                    })
                    .map(|d| {
                        crate::custom_theme::apply::text(d, crate::custom_theme::slot::HOME_TITLE)
                    })
                    .child(tr("home.title")),
            )
            .into_any_element()
    }

    fn grid(&mut self, now: Instant, width: f32, cx: &mut Context<Self>) -> gpui::AnyElement {
        // 2 columns, 3 from 1000px, 4 from 1350px (page-min-width)
        // a theme's section.home__cards grid: its columns and gaps
        let cards_slot = crate::custom_theme::slot::HOME_CARDS;
        let (themed_columns, row_gap, column_gap) = crate::custom_theme::apply::grid(cards_slot);
        let row_gap = row_gap.unwrap_or(16.);
        let column_gap = column_gap.unwrap_or(16.);
        let columns = match themed_columns {
            Some(c) => c.count(width - 48., column_gap),
            None if width >= 1350.0 => 4,
            None if width >= 1000.0 => 3,
            None => 2,
        };
        let no_downloads = tr("game_card.no_downloads");
        let items: Vec<gpui::AnyElement> = if self.loading {
            (0..12)
                .map(|_| {
                    div()
                        .shadow(vec![
                            BoxShadow::new(px(0.), px(0.), black(1.0)).blur_radius(px(15.)),
                        ])
                        .child(skeleton(None, 180., 4., self.started, hex(0x444444)))
                        .into_any_element()
                })
                .collect()
        } else {
            self.cards
                .iter()
                .enumerate()
                .map(|(i, card)| {
                    self.feed_card(i, card, cx)
                })
                .collect()
        };
        // `grid-auto-flow: column`: every card on one row that scrolls
        // sideways, each as wide as the theme's .game-card min-width
        let flow_column =
            crate::custom_theme::with_style(cards_slot, hydra_theme::State::Normal, |s| {
                s.grid_flow_column
            })
            .unwrap_or(false);
        if flow_column {
            let card_w = crate::custom_theme::with_style(
                crate::custom_theme::slot::GAME_CARD,
                hydra_theme::State::Normal,
                |s| match s.min_width.or(s.width) {
                    Some(hydra_theme::values::Length::Px(v)) => Some(v),
                    _ => None,
                },
            )
            .flatten()
            .unwrap_or(DEFAULT_THEME_CARD_WIDTH);
            return div()
                .id("home-cards-row")
                .flex()
                .flex_none()
                .gap(px(column_gap))
                .overflow_x_scroll()
                .px(px(24.))
                .pb(px(24.))
                .map(|d| {
                    crate::custom_theme::apply::boxed(
                        d,
                        cards_slot,
                        crate::custom_theme::apply::BoxProps {
                            padding: true,
                            gap: false,
                            margin: true,
                            width: false,
                            height: false,
                        },
                    )
                })
                .children(
                    items
                        .into_iter()
                        .map(|c| div().flex_none().w(px(card_w)).child(c)),
                )
                .into_any_element();
        }
        let mut rows = Vec::new();
        let mut items = items.into_iter().peekable();
        while items.peek().is_some() {
            let row: Vec<_> = items.by_ref().take(columns).collect();
            let missing = columns - row.len();
            rows.push(
                div()
                    .flex()
                    .gap(px(column_gap))
                    .children(row.into_iter().map(|c| div().flex_1().min_w_0().child(c)))
                    .children((0..missing).map(|_| div().flex_1()))
                    .into_any_element(),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(row_gap))
            .px(px(24.))
            .pb(px(24.))
            .map(|d| {
                crate::custom_theme::apply::boxed(
                    d,
                    cards_slot,
                    // its margins (Hydra's side padding is .home__content's)
                    crate::custom_theme::apply::BoxProps {
                        padding: false,
                        gap: false,
                        margin: true,
                        width: false,
                        height: false,
                    },
                )
            })
            .children(rows)
            .into_any_element()
    }

    fn animating(&self, now: Instant) -> bool {
        self.hero_hover.running(now)
            || self.cards.iter().any(|c| c.hover.running(now))
            || self.loading
    }
}

impl Render for HomePage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        for image in self.retired.drain(..) {
            let _ = window.drop_image(image);
        }
        let viewport = window.viewport_size();
        let tall = f32::from(viewport.height) >= 800.0;
        // page-min-width queries the app container (scroll area + 9px gutter,
        // plus the padding a theme gives .container__content)
        let width =
            self.scroll.viewport_width() + 9.0 + crate::custom_theme::apply::content_padding_x();
        if self.animating(now) {
            window.request_animation_frame();
            shell::animating();
        }
        // a theme's section.home__content grid with a flexible row
        // (`grid-template-rows: 1fr min-content min-content`, overflow
        // hidden): the page fills the window, the hero takes what the
        // header and the cards leave, and nothing scrolls
        let fill = crate::custom_theme::with_style(
            crate::custom_theme::slot::HOME,
            hydra_theme::State::Normal,
            |s| s.grid_fill_rows,
        )
        .unwrap_or(false);
        // Windows' "Show animations" (prefers-reduced-motion) turned on: the
        // video stops and the poster stays; turned off: it plays again
        let reduced = theme::reduced_motion();
        if reduced {
            if self.clip.take().is_some()
                && let Some(frame) = self.frame.take()
            {
                let _ = window.drop_image(frame);
            }
        } else if self.clip.is_none() {
            self.start_clip(window, cx);
        }
        let hero = self.hero(now, tall, fill, reduced, cx);
        let header = self.header(cx);
        let title = self.title();
        let grid = self.grid(now, width, cx);
        // a theme's animation on section.home__content's children
        // (`.home__content > * { animation: fadeInUp }`)
        let child_anim = |el: gpui::AnyElement, slot: &str, id: &'static str| {
            if crate::custom_theme::apply::animated(slot) {
                crate::custom_theme::apply::animate(div().w_full().child(el), slot, id)
            } else {
                el
            }
        };
        // (its box takes the hero's flexible row in a fill layout)
        let hero = if fill && crate::custom_theme::apply::animated(crate::custom_theme::slot::HERO)
        {
            crate::custom_theme::apply::animate(
                div().w_full().map(fill_rest).flex().flex_col().child(hero),
                crate::custom_theme::slot::HERO,
                "theme-anim-hero",
            )
        } else {
            child_anim(hero, crate::custom_theme::slot::HERO, "theme-anim-hero")
        };
        let header = child_anim(
            header,
            crate::custom_theme::slot::HOME_HEADER,
            "theme-anim-home-header",
        );
        let title = child_anim(
            title,
            crate::custom_theme::slot::HOME_TITLE,
            "theme-anim-home-title",
        );
        let grid = child_anim(
            grid,
            crate::custom_theme::slot::HOME_CARDS,
            "theme-anim-home-cards",
        );
        let content = div()
            .w_full()
            .when(fill, |d| d.h_full().overflow_hidden())
            .flex()
            .flex_col()
            .gap(px(16.))
            // section.home__content: padding 0, gap 16px, or a theme's
            .map(|d| {
                crate::custom_theme::apply::boxed(
                    d,
                    crate::custom_theme::slot::HOME,
                    crate::custom_theme::apply::BoxProps::INNER,
                )
            })
            .child(hero)
            .child(header)
            .child(title)
            .child(grid);
        let body = if fill {
            // nothing scrolls, but the page is still measured (the cards'
            // columns follow its width)
            self.scroll.fixed(content)
        } else {
            self.scroll.render(now, window, content).into_any_element()
        };
        div()
            .id("home")
            .size_full()
            .bg(hex(theme::BACKGROUND))
            .map(crate::custom_theme::apply::page_root)
            // section.home__content
            .relative()
            .map(|d| crate::custom_theme::apply::surface(d, crate::custom_theme::slot::HOME, 0.))
            .text_size(px(theme::BODY_SIZE))
            .line_height(relative(1.362))
            .on_scroll_wheel(cx.listener(|page: &mut HomePage, ev, _, cx| {
                if page.scroll.wheel(ev) {
                    cx.notify();
                }
            }))
            .child(body)
            // a theme's section.home__content animation (a fade-in)
            .map(|d| {
                crate::custom_theme::apply::animate(
                    d,
                    crate::custom_theme::slot::HOME,
                    "theme-anim-home",
                )
            })
    }
}

/// The rest of a column's height (a fill layout's `1fr` row): the box
/// grows and shrinks to it, its own height set aside.
fn fill_rest<E: Styled>(mut el: E) -> E {
    el.style().size.height = None;
    el.flex_1().min_h_0()
}

/// div.home__icon-wrapper: the 16px box a category button's flame or the
/// Surprise button's stars sit in.
fn icon_wrapper() -> gpui::Div {
    let slot = crate::custom_theme::slot::HOME_ICON_WRAPPER;
    crate::custom_theme::apply::boxed(
        crate::custom_theme::apply::base(div().relative().size(px(16.)).flex_none(), slot),
        slot,
        crate::custom_theme::apply::BoxProps::SIZE,
    )
}
