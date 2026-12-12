//! pages/steam: the luas installed into Steam and the unlocker's state.
//!
//! The desktop fork's STEAM page, reduced to what the port's service layer can
//! answer today: which games are registered (depots/DLCs/pins), where Steam is,
//! and whether an unlocker is installed and what it is missing.

use gpui::{
    Context, EventEmitter, IntoElement, ParentElement, Render, SharedString, Styled, Window, div, px, prelude::*,
};
use hydra_steam::{LuaFile, SteamPaths, UnlockerStatus, list, unlocker_status};

use crate::app::{tr, tr_or};
use crate::nav::NavEvent;
use crate::theme;

/// The page spacing unit (the UI uses literal px, not a token).
const UNIT: f32 = 8.0;

pub struct SteamPage {
    luas: Vec<LuaFile>,
    status: Option<UnlockerStatus>,
    root: Option<SharedString>,
    error: Option<SharedString>,
}

impl SteamPage {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        let mut page = Self {
            luas: Vec::new(),
            status: None,
            root: None,
            error: None,
        };
        page.reload();
        page
    }

    /// Reads the Steam folder. Cheap (one readdir plus one small file per lua),
    /// so it runs on the UI thread; a depot install must not.
    pub fn reload(&mut self) {
        let Some(paths) = SteamPaths::detect() else {
            self.error = Some(tr_or(
                "steam_page.no_steam",
                "Steam folder not found.",
            ));
            self.luas.clear();
            self.status = None;
            return;
        };
        self.error = None;
        self.root = Some(paths.root().display().to_string().into());
        self.luas = list(&paths);
        self.status = Some(unlocker_status(&paths));
    }

    fn render_status(&self) -> gpui::Div {
        let mut card = div()
            .flex()
            .flex_col()
            .gap(px(UNIT / 2.0))
            .p(px(UNIT * 2.0))
            .rounded(px(6.0))
            .bg(theme::white(0.04));
        if let Some(error) = &self.error {
            return card.child(
                div()
                    .text_color(gpui::rgb(theme::ERROR))
                    .child(SharedString::from(error.clone())),
            );
        }
        if let Some(root) = &self.root {
            card = card.child(
                div()
                    .text_color(theme::white(0.55))
                    .child(SharedString::from(root.clone())),
            );
        }
        if let Some(status) = &self.status {
            let name: SharedString = status
                .name
                .unwrap_or("no unlocker")
                .to_string()
                .into();
            card = card.child(
                div()
                    .text_color(if status.installed {
                        gpui::rgb(theme::SUCCESS)
                    } else {
                        gpui::rgb(theme::ERROR)
                    })
                    .child(name),
            );
            for check in status.checks.iter().filter(|check| !check.ok) {
                card = card.child(
                    div()
                        .text_color(theme::white(0.45))
                        .child(SharedString::from(format!("missing: {}", check.detail))),
                );
            }
        }
        card
    }

    fn render_row(&self, lua: &LuaFile) -> gpui::Div {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(UNIT * 2.0))
            .py(px(UNIT))
            .px(px(UNIT * 2.0))
            .rounded(px(6.0))
            .bg(theme::white(0.03))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_color(theme::white(0.9))
                            .child(SharedString::from(lua.app_id.to_string())),
                    )
                    .child(
                        div()
                            .text_size(px(theme::HINT_SIZE))
                            .text_color(theme::white(0.5))
                            .child(SharedString::from(format!(
                                "{} depots · {} DLC · {} pinned",
                                lua.depots, lua.dlcs, lua.pinned
                            ))),
                    ),
            )
            .child(
                div()
                    .text_size(px(theme::SMALL_SIZE))
                    .text_color(theme::white(0.35))
                    .child(SharedString::from(lua.path.display().to_string())),
            )
    }
}

impl EventEmitter<NavEvent> for SteamPage {}

impl Render for SteamPage {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let mut list = div().flex().flex_col().gap(px(UNIT));
        for lua in &self.luas {
            list = list.child(self.render_row(lua));
        }
        if self.luas.is_empty() && self.error.is_none() {
            list = list.child(
                div()
                    .p(px(UNIT * 2.0))
                    .text_color(theme::white(0.5))
                    .child(tr_or("steam_page.empty", "No luas installed yet.")),
            );
        }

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
                    .text_size(px(24.0))
                    .text_color(theme::white(0.9))
                    .child(tr("sidebar.steam")),
            )
            .child(self.render_status())
            .child(list)
    }
}
