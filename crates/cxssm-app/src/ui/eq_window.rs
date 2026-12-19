//! **Fenêtre séparée de l'égaliseur** : le même égaliseur que l'onglet Édition, en grand,
//! pour le son affiché (et la sélection). Elle suit le son choisi dans la fenêtre principale.

use gpui::{
    div, prelude::*, px, size, App, Bounds, Context, Entity, FocusHandle, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    Subscription,
    TitlebarOptions, Window, WindowBounds, WindowOptions,
};

use crate::state::AppState;
use crate::theme;
use crate::widgets::on;

pub struct EqWindow {
    state: Entity<AppState>,
    /// Focus de la fenêtre : reçoit les raccourcis clavier.
    focus: FocusHandle,
    _observe: Subscription,
}

/// Ouvre la fenêtre de l'égaliseur, ou la ramène au premier plan si elle l'est déjà.
pub fn open(state: &Entity<AppState>, cx: &mut App) {
    if let Some(handle) = state.read(cx).eq_window {
        if handle.update(cx, |_, window, _| window.activate_window()).is_ok() {
            return;
        }
    }
    let bounds = Bounds::centered(None, size(px(860.), px(600.)), cx);
    let st = state.clone();
    let opened = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            app_id: Some("cxssm".into()),
            titlebar: Some(TitlebarOptions { title: Some("CXSSM — Égaliseur / Equalizer".into()), ..Default::default() }),
            window_min_size: Some(size(px(560.), px(460.))),
            ..Default::default()
        },
        |window, cx| {
            let closing = st.clone();
            window.on_window_should_close(cx, move |_, cx| {
                closing.update(cx, |s, cx| {
                    s.eq_window = None;
                    cx.notify();
                });
                true
            });
            let focus = cx.focus_handle();
            window.focus(&focus);
            cx.new(|cx| EqWindow { _observe: cx.observe(&st, |_, _, cx| cx.notify()), state: st, focus })
        },
    );
    match opened {
        Ok(handle) => {
            log::info!("fenêtre de l'égaliseur ouverte");
            state.update(cx, |s, cx| {
                s.eq_window = Some(handle.into());
                cx.notify();
            });
        }
        Err(e) => log::error!("ouverture de la fenêtre de l'égaliseur : {e:#}"),
    }
}

impl Render for EqWindow {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.state.clone();
        let s = state.read(cx);
        let dragging = s.drag.is_some();

        let body = match s.sound {
            Some(r) => {
                let sel = s.selected();
                let others = if sel.len() > 1 && sel.contains(&r) { sel.len() - 1 } else { 0 };
                let sub = match others {
                    0 => s.project.as_ref().and_then(|p| p.sample(r)).map(|(b, _)| b.name.clone()).unwrap_or_default(),
                    n => s.tf(format!("et {n} autre(s) son(s) sélectionné(s)"), format!("and {n} other selected sound(s)")),
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(theme::GAP_LG)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(theme::GAP_XS)
                            .child(div().text_size(theme::TEXT_SM).text_color(theme::text_dim()).child(sub))
                            .child(div().text_size(theme::TEXT_H1).font_weight(FontWeight::SEMIBOLD).font_family(theme::FONT_MONO).child(s.sound_name(r))),
                    )
                    .child(super::equalizer::panel(s, &state, r, true))
            }
            None => div().flex_1().flex().items_center().justify_center().text_color(theme::text_dim()).child(s.t(
                "Choisissez un son dans la fenêtre principale pour régler son égaliseur.",
                "Pick a sound in the main window to adjust its equalizer.",
            )),
        };

        div()
            .id("eq-root")
            .flex()
            .flex_col()
            .size_full()
            .p(px(22.))
            .bg(theme::bg())
            .text_color(theme::text())
            .font_family(theme::FONT_UI)
            .text_size(theme::TEXT_MD)
            .when(dragging, |d| {
                let st = state.clone();
                d.on_mouse_move(move |e: &MouseMoveEvent, _, cx| {
                    st.update(cx, |s, cx| {
                        if e.pressed_button == Some(MouseButton::Left) {
                            s.drag_to(e.position, cx);
                        } else {
                            s.mouse_released(cx);
                        }
                    })
                })
            })
            .on_mouse_up(MouseButton::Left, on(&state, |s, cx| s.mouse_released(cx)))
            // Raccourcis (annuler, écouter…) comme dans la fenêtre principale.
            .track_focus(&self.focus)
            .capture_any_mouse_down({
                let focus = self.focus.clone();
                move |_: &MouseDownEvent, window, _| window.focus(&focus)
            })
            .capture_key_down({
                let st = state.clone();
                move |e: &KeyDownEvent, window, cx| {
                    let typing = st.read(cx).value_focus.is_focused(window);
                    if st.update(cx, |s, cx| s.key_down(&e.keystroke, e.is_held, typing, cx)) {
                        cx.stop_propagation();
                    }
                }
            })
            .child(body)
    }
}
