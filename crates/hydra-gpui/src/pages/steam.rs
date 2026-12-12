//! pages/steam: the desktop fork's STEAM page.
//!
//! Same sections as the Electron screen: the unlocker card with its checks and
//! an install button, the "add a game" row, the source chips and the library of
//! installed luas. Data comes from `hydra-steam` (Steam folder, luas, unlocker).

use gpui::{
    Context, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled, Window, div,
    prelude::*, px,
};
use hydra_steam::{LuaFile, SteamPaths, UnlockerStatus, list, remove, unlocker, unlocker_status};

use crate::app::tr_or;
use crate::nav::NavEvent;
use crate::theme;
use crate::ui_thread;

const UNIT: f32 = 8.0;
const CARD: u32 = 0x1c1c1c;
const MUTED: f32 = 0.55;

pub struct SteamPage {
    luas: Vec<LuaFile>,
    status: Option<UnlockerStatus>,
    root: Option<SharedString>,
    error: Option<SharedString>,
    notice: Option<SharedString>,
    installing: bool,
}

impl SteamPage {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        let mut page = Self {
            luas: Vec::new(),
            status: None,
            root: None,
            error: None,
            notice: None,
            installing: false,
        };
        page.reload();
        page
    }

    /// Reads the Steam folder. Cheap (one readdir plus one small file per lua),
    /// so it runs on the UI thread; an install must not.
    pub fn reload(&mut self) {
        let Some(paths) = SteamPaths::detect() else {
            self.error = Some(tr_or("steam_page.no_steam", "Steam folder not found."));
            self.luas.clear();
            self.status = None;
            return;
        };
        self.error = None;
        self.root = Some(paths.root().display().to_string().into());
        self.luas = list(&paths);
        self.status = Some(unlocker_status(&paths));
    }

    fn install_unlocker(&mut self, cx: &mut Context<Self>) {
        if self.installing {
            return;
        }
        let Some(paths) = SteamPaths::detect() else {
            return;
        };
        self.installing = true;
        self.notice = None;
        let weak = cx.entity().downgrade();
        ui_thread::spawn(
            "steam-unlocker-install",
            move || unlocker::install_from_release(paths.root()).map(|installed| {
                format!(
                    "Installed {} files{}",
                    installed.copied.len(),
                    if installed.missing.is_empty() {
                        String::new()
                    } else {
                        format!(", missing {}", installed.missing.join(", "))
                    }
                )
            }),
            move |result, cx| {
                let _ = weak.update(cx, |page, cx| {
                    page.installing = false;
                    page.notice = Some(match result {
                        Ok(message) => message.into(),
                        Err(error) => format!("Install failed: {error}").into(),
                    });
                    page.reload();
                    cx.notify();
                });
            },
        );
    }

    fn remove_lua(&mut self, app_id: u64, cx: &mut Context<Self>) {
        if let Some(paths) = SteamPaths::detect() {
            remove(&paths, app_id);
            self.reload();
            cx.notify();
        }
    }

    fn pill(&self) -> gpui::Div {
        let (text, color) = match &self.status {
            Some(status) if status.installed => (
                status.name.unwrap_or("Unlocker installed").to_string(),
                gpui::rgb(theme::SUCCESS),
            ),
            Some(_) => ("No unlocker found".to_string(), gpui::rgb(theme::ERROR)),
            None => ("No unlocker found".to_string(), gpui::rgb(theme::ERROR)),
        };
        div()
            .px(px(12.))
            .py(px(5.))
            .rounded_full()
            .border_1()
            .border_color(color)
            .text_size(px(12.))
            .text_color(color)
            .child(SharedString::from(text))
    }

    fn button(label: &str, primary: bool, id: &'static str) -> gpui::Stateful<gpui::Div> {
        let base = div()
            .id(id)
            .px(px(14.))
            .py(px(7.))
            .rounded(px(4.))
            .text_size(px(13.))
            .cursor_pointer()
            .child(SharedString::from(label.to_string()));
        if primary {
            base.bg(gpui::rgb(theme::BRAND_BLUE)).text_color(theme::white(1.0))
        } else {
            base.border_1()
                .border_color(theme::border())
                .text_color(theme::white(0.9))
        }
    }

    /// The unlocker card: what is installed, what is missing, and the button.
    fn unlocker_card(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut card = div()
            .flex()
            .flex_col()
            .gap(px(UNIT))
            .p(px(UNIT * 2.0))
            .rounded(px(6.))
            .bg(gpui::rgb(CARD));

        if let Some(error) = &self.error {
            return card.child(
                div()
                    .text_color(gpui::rgb(theme::ERROR))
                    .child(SharedString::from(error.to_string())),
            );
        }

        let installed = self.status.as_ref().is_some_and(|s| s.installed);
        card = card.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(16.))
                        .text_color(theme::white(0.95))
                        .child(tr_or(
                            "steam_page.unlocker",
                            "Steam unlocker",
                        )),
                )
                .child(self.pill()),
        );
        if let Some(root) = &self.root {
            card = card.child(
                div()
                    .text_size(px(12.))
                    .text_color(theme::white(MUTED))
                    .child(SharedString::from(root.to_string())),
            );
        }

        if let Some(status) = &self.status {
            for check in &status.checks {
                card = card.child(
                    div()
                        .flex()
                        .gap(px(UNIT))
                        .items_center()
                        .child(
                            div()
                                .text_color(if check.ok {
                                    gpui::rgb(theme::SUCCESS)
                                } else {
                                    gpui::rgb(theme::ERROR)
                                })
                                .child(if check.ok { "✓" } else { "✕" }),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(theme::white(0.75))
                                .child(SharedString::from(check.detail.clone())),
                        ),
                );
            }
        }

        let mut actions = div().flex().gap(px(UNIT)).mt(px(UNIT));
        if !installed && cfg!(windows) {
            actions = actions.child(
                Self::button(
                    if self.installing {
                        "Installing…"
                    } else {
                        "Install prerequisites"
                    },
                    true,
                    "steam-install",
                )
                .on_click(cx.listener(|page: &mut SteamPage, _, _, cx| {
                    page.install_unlocker(cx);
                })),
            );
        }
        actions = actions.child(
            Self::button("Refresh", false, "steam-refresh").on_click(cx.listener(
                |page: &mut SteamPage, _, _, cx| {
                    page.reload();
                    cx.notify();
                },
            )),
        );
        card = card.child(actions);

        if let Some(notice) = &self.notice {
            card = card.child(
                div()
                    .text_size(px(12.))
                    .text_color(theme::white(MUTED))
                    .child(SharedString::from(notice.to_string())),
            );
        }
        card
    }

    fn add_game(&self) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap(px(UNIT))
            .p(px(UNIT * 2.0))
            .rounded(px(6.))
            .bg(gpui::rgb(CARD))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(theme::white(MUTED))
                    .child(tr_or("steam_page.add_a_game", "ADD A GAME")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(UNIT))
                    .child(
                        div()
                            .flex_1()
                            .px(px(12.))
                            .py(px(8.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(theme::border())
                            .text_size(px(13.))
                            .text_color(theme::white(0.45))
                            .child(tr_or(
                                "steam_page.add_placeholder",
                                "Game name, app id or store link",
                            )),
                    )
                    .child(Self::button("Browse files", false, "steam-browse")),
            )
    }

    fn sources(&self) -> gpui::Div {
        div()
            .flex()
            .flex_col()
            .gap(px(UNIT / 2.0))
            .p(px(UNIT * 2.0))
            .rounded(px(6.))
            .bg(gpui::rgb(CARD))
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(theme::white(MUTED))
                    .child(tr_or("steam_page.sources", "SOURCES")),
            )
            .child(
                div()
                    .flex()
                    .gap(px(UNIT))
                    .flex_wrap()
                    .child(Self::chip("ManifestHub3 free"))
                    .child(Self::chip("Ryuu sign in (Settings)"))
                    .child(Self::chip("Hubcap no key"))
                    .child(Self::chip("Luie sign in (Settings)")),
            )
    }

    fn chip(label: &str) -> gpui::Div {
        div()
            .px(px(8.))
            .py(px(3.))
            .rounded_full()
            .border_1()
            .border_color(theme::border())
            .text_size(px(11.))
            .text_color(theme::white(0.7))
            .child(SharedString::from(label.to_string()))
    }

    fn library(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut section = div()
            .flex()
            .flex_col()
            .gap(px(UNIT))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(UNIT))
                    .child(
                        div()
                            .text_size(px(18.))
                            .text_color(theme::white(0.95))
                            .child(tr_or("steam_page.your_library", "Your library")),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::white(MUTED))
                            .child(SharedString::from(format!(
                                "{} of {}",
                                self.luas.len(),
                                self.luas.len()
                            ))),
                    ),
            );

        if self.luas.is_empty() {
            return section.child(
                div()
                    .p(px(UNIT * 2.0))
                    .text_color(theme::white(MUTED))
                    .child(tr_or(
                        "steam_page.empty",
                        "No luas installed yet. Add a game above and it will show up in Steam.",
                    )),
            );
        }

        for lua in &self.luas {
            let app_id = lua.app_id;
            section = section.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(UNIT))
                    .px(px(UNIT * 2.0))
                    .py(px(UNIT))
                    .rounded(px(6.))
                    .bg(gpui::rgb(CARD))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .text_color(theme::white(0.9))
                                    .child(SharedString::from(lua.app_id.to_string())),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(theme::white(MUTED))
                                    .child(SharedString::from(format!(
                                        "{} depots · {} DLC · {} pinned",
                                        lua.depots, lua.dlcs, lua.pinned
                                    ))),
                            ),
                    )
                    .child(
                        Self::button("Remove", false, "steam-remove").on_click(cx.listener(
                            move |page: &mut SteamPage, _, _, cx| page.remove_lua(app_id, cx),
                        )),
                    ),
            );
        }
        section
    }
}

impl EventEmitter<NavEvent> for SteamPage {}

impl Render for SteamPage {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("steam-page")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(UNIT * 2.0))
            .p(px(UNIT * 3.0))
            .text_size(px(theme::BODY_SIZE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(24.))
                            .text_color(theme::white(0.95))
                            .child(tr_or("steam_page.title", "Steam library")),
                    )
                    .child(self.pill()),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(theme::white(MUTED))
                    .child(tr_or(
                        "steam_page.subtitle",
                        "Games Steam offers because of your unlocker",
                    )),
            )
            .child(self.unlocker_card(_cx))
            .child(self.add_game())
            .child(self.sources())
            .child(self.library(_cx))
    }
}
