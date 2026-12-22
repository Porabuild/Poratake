use gpui::{prelude::*, px, size, App, Bounds, Context, Render, Window};
use herogpui::gpui;

/// Poratake is a tray-first app with no main window, but the Windows backend
/// quits the process when its last window closes. This hidden 1x1 window keeps
/// the app alive between visible surfaces.
pub struct KeepAlive {
    _appearance_subscription: gpui::Subscription,
}

impl KeepAlive {
    pub fn open(cx: &mut App) {
        let bounds = Bounds {
            origin: gpui::point(px(-32000.0), px(-32000.0)),
            size: size(px(1.0), px(1.0)),
        };
        let opened = cx.open_window_sync(
            super::popup_window_options(
                bounds,
                super::PopupWindowConfig {
                    focus: false,
                    show: false,
                    background: gpui::WindowBackgroundAppearance::Opaque,
                    ..Default::default()
                },
            ),
            |window, cx| {
                cx.new(|cx| {
                    crate::theme::watcher::apply_system_mode(
                        crate::theme::watcher::window_theme_mode(window.appearance()),
                        cx,
                    );
                    let appearance_subscription =
                        cx.observe_window_appearance(window, |_, window, cx| {
                            crate::theme::watcher::apply_system_mode(
                                crate::theme::watcher::window_theme_mode(window.appearance()),
                                cx,
                            );
                            crate::video::instant_replay::sync_config(cx);
                        });
                    Self {
                        _appearance_subscription: appearance_subscription,
                    }
                })
            },
        );
        if let Err(error) = opened {
            eprintln!("[keepalive] failed to open anchor window: {error}");
        }
    }
}

impl Render for KeepAlive {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        crate::ui::font::root()
    }
}
