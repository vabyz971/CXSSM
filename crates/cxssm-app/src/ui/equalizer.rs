//! **Égaliseur 5 bandes** de l'onglet Édition, et de sa fenêtre séparée
//! ([`super::eq_window`]) : graphique de la réponse avec des poignées à glisser
//! (fréquence à l'horizontale, gain à la verticale, largeur à la molette), puis
//! une carte de réglages précis par bande.

use std::sync::Arc;

use cxssm_core::eq::{self, Equalizer, Shape};
use cxssm_core::preview::{SPECTRUM_MAX_HZ, SPECTRUM_MIN_HZ};
use cxssm_core::{Language, SoundRef};
use gpui::{
    canvas, div, fill, point, prelude::*, px, relative, size, Bounds, Entity, FontWeight, MouseButton, MouseDownEvent, PathBuilder,
    Pixels, ScrollWheelEvent, SharedString, Window,
};

use super::track_editor::value_field;
use crate::state::editor::EQ_VIEW_DB;
use crate::state::{AppState, Drag, Slider};
use crate::theme;
use crate::widgets::{button, ghost, on, switch, tooltip};

/// Repères de fréquence du graphique.
const GRID_HZ: [f32; 9] = [50., 100., 200., 500., 1_000., 2_000., 5_000., 10_000., 20_000.];
/// Repères de gain (dB).
const GRID_DB: [f32; 6] = [-18., -12., -6., 6., 12., 18.];

/// Nom d'une bande (français, anglais).
fn band_name(band: usize) -> (&'static str, &'static str) {
    match band {
        0 => ("Graves", "Low"),
        1 => ("Bas-médium", "Low mid"),
        2 => ("Médium", "Mid"),
        3 => ("Haut-médium", "High mid"),
        _ => ("Aigus", "High"),
    }
}

/// Fréquence lisible : « 250 Hz », « 1,2 kHz ».
pub fn fmt_freq(f: f32, lang: Language) -> String {
    let t = if f >= 1_000. {
        let k = f / 1_000.;
        if k >= 10. { format!("{k:.0} kHz") } else { format!("{k:.1} kHz") }
    } else {
        format!("{f:.0} Hz")
    };
    match lang {
        Language::Fr => t.replace('.', ","),
        Language::En => t,
    }
}

/// Fréquence sans unité pour les champs de saisie (« 250 », « 1.2k »).
fn freq_value(f: f32) -> String {
    if f >= 1_000. {
        let t = format!("{:.2}", f / 1_000.);
        format!("{}k", t.trim_end_matches('0').trim_end_matches('.'))
    } else {
        format!("{f:.0}")
    }
}

/// Ordonnée (0..1) d'un gain dans le graphique.
fn y_of(db: f32) -> f32 {
    (0.5 - db / (2. * EQ_VIEW_DB)).clamp(0., 1.)
}

/// Données peintes par le graphique.
struct Plot {
    eq: Equalizer,
    rate: u32,
    selected: usize,
    spectrum: Option<Arc<Vec<f32>>>,
}

fn paint(p: &Plot, b: Bounds<Pixels>, window: &mut Window) {
    let (x0, y0, w, h) = (b.origin.x, b.origin.y, b.size.width, b.size.height);
    let quad = |window: &mut Window, x: Pixels, y: Pixels, bw: Pixels, bh: Pixels, c: gpui::Rgba| {
        window.paint_quad(fill(Bounds::new(point(x, y), size(bw, bh)), c));
    };
    let x_at = |f: f32| x0 + w * eq::x_of(f);
    let y_at = |db: f32| y0 + h * y_of(db);

    // Spectre du son d'origine, en fond.
    if let Some(spec) = p.spectrum.as_ref().filter(|v| v.len() > 1) {
        // Bandes logarithmiques de 30 Hz à 16 kHz (ou la moitié de la fréquence du son).
        let n = spec.len();
        let (lo, hi) = (SPECTRUM_MIN_HZ, SPECTRUM_MAX_HZ.min(p.rate as f32 / 2.));
        let f_of = |i: f32| lo * (hi / lo).powf(i / n as f32);
        let mut area = PathBuilder::fill();
        area.move_to(point(x_at(lo), y0 + h));
        for (i, v) in spec.iter().enumerate() {
            area.line_to(point(x_at(f_of(i as f32 + 0.5)), y0 + h - h * 0.7 * v.clamp(0., 1.)));
        }
        area.line_to(point(x_at(hi), y0 + h));
        area.close();
        if let Ok(path) = area.build() {
            window.paint_path(path, theme::spectrum_idle());
        }
    }

    // Grille.
    for f in GRID_HZ {
        let major = matches!(f as u32, 100 | 1_000 | 10_000);
        quad(window, x_at(f), y0, px(1.), h, if major { theme::border() } else { theme::divider() });
    }
    for db in GRID_DB {
        quad(window, x0, y_at(db), w, px(1.), theme::divider());
    }
    quad(window, x0, y_at(0.), w, px(1.), theme::border_hover());

    // Courbes : bande sélectionnée seule, puis réponse totale.
    const N: usize = 180;
    let curve = |resp: &dyn Fn(f32) -> f32| -> Vec<gpui::Point<Pixels>> {
        (0..=N)
            .map(|i| {
                let t = i as f32 / N as f32;
                point(x0 + w * t, y_at(resp(eq::freq_at(t)).clamp(-EQ_VIEW_DB, EQ_VIEW_DB)))
            })
            .collect()
    };
    let stroke = |window: &mut Window, pts: &[gpui::Point<Pixels>], width: f32, c: gpui::Rgba| {
        let mut line = PathBuilder::stroke(px(width));
        line.move_to(pts[0]);
        for q in &pts[1..] {
            line.line_to(*q);
        }
        if let Ok(path) = line.build() {
            window.paint_path(path, c);
        }
    };
    let active = !p.eq.bypass;
    let band = curve(&p.eq.band_curve(p.selected, p.rate));
    if active {
        stroke(window, &band, 1., theme::accent_dim());
    }
    let total = curve(&p.eq.curve(p.rate));
    if active {
        let mut area = PathBuilder::fill();
        area.move_to(point(x0, y_at(0.)));
        for q in &total {
            area.line_to(*q);
        }
        area.line_to(point(x0 + w, y_at(0.)));
        area.close();
        if let Ok(path) = area.build() {
            window.paint_path(path, theme::spectrum_lit());
        }
    }
    stroke(window, &total, 2., if active { theme::accent() } else { theme::text_faint() });
}

/// Graphique de l'égaliseur, `height` de haut.
fn graph(s: &AppState, state: &Entity<AppState>, r: SoundRef, eq: &Equalizer, height: Pixels) -> impl IntoElement {
    let lang = s.lang();
    let rate = s.project.as_ref().and_then(|p| p.sample(r)).map_or(48_000, |(_, smp)| smp.frequency.max(8_000));
    let selected = s.editor.eq_band;
    let dragging = match s.drag {
        Some(Drag::Eq(b)) => Some(b),
        _ => None,
    };
    let plot = Plot { eq: eq.clone(), rate, selected, spectrum: s.playback.spectrum(r) };
    let track = s.editor.eq_graph.clone();

    let label = |text: String| div().text_size(theme::TEXT_XS).text_color(theme::text_faint()).font_family(theme::FONT_MONO).child(text);
    let freq_labels = GRID_HZ[..GRID_HZ.len() - 1].iter().map(|&f| {
        div().absolute().bottom(px(3.)).left(relative(eq::x_of(f))).ml(px(3.)).child(label(fmt_freq(f, lang).replace(" Hz", "").replace(" kHz", "k")))
    });
    let db_labels = [12f32, 6., -6., -12.].map(|db| div().absolute().left(px(4.)).top(relative(y_of(db))).mt(px(-14.)).child(label(format!("{db:+.0}"))));

    let nodes = (0..eq::BANDS).map(|i| {
        let band = eq.bands[i];
        let sel = i == selected;
        let (x, y) = (eq::x_of(band.freq), y_of(band.gain_db));
        let ring = if eq.bypass { theme::text_faint() } else { theme::accent() };
        let readout = (dragging == Some(i)).then(|| {
            div()
                .absolute()
                .bottom(px(14.))
                .left(px(-60.))
                .w(px(120.))
                .flex()
                .justify_center()
                .child(
                    div()
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(theme::RADIUS_SM)
                        .bg(theme::panel())
                        .border_1()
                        .border_color(theme::border_strong())
                        .font_family(theme::FONT_MONO)
                        .text_size(theme::TEXT_XS)
                        .child(format!("{} · {:+.1} dB", fmt_freq(band.freq, lang), band.gain_db)),
                )
        });
        div()
            .absolute()
            .left(relative(x))
            .top(relative(y))
            .w(px(0.))
            .h(px(0.))
            .child(
                div()
                    .ml(px(-9.))
                    .mt(px(-9.))
                    .size(px(18.))
                    .rounded(px(9.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_2()
                    .border_color(ring)
                    .bg(if sel && !eq.bypass { theme::accent() } else { theme::panel() })
                    .text_color(if sel && !eq.bypass { theme::on_accent() } else { theme::text() })
                    .text_size(px(10.))
                    .font_weight(FontWeight::BOLD)
                    .child(format!("{}", i + 1)),
            )
            .children(readout)
    });

    let st_down = state.clone();
    let st_wheel = state.clone();
    div()
        .id("eq-graph")
        .relative()
        .w_full()
        .h(height)
        .rounded(theme::RADIUS)
        .bg(theme::strip())
        .border_1()
        .border_color(theme::border())
        .overflow_hidden()
        .cursor_pointer()
        .child(
            canvas(move |b, _, _| track.set(b), move |b, _, window, _| paint(&plot, b, window)).absolute().size_full(),
        )
        .children(freq_labels)
        .children(db_labels)
        .children(nodes)
        .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, _, cx| {
            st_down.update(cx, |s, cx| {
                match s.eq_hit(r, e.position) {
                    Some(band) if e.click_count >= 2 => s.eq_reset_band(r, band, cx),
                    Some(band) => s.eq_grab(r, band),
                    None => {}
                }
                cx.notify();
            })
        })
        // Molette sur une poignée : largeur de la bande. Ailleurs, le panneau défile.
        .on_scroll_wheel(move |e: &ScrollWheelEvent, _, cx| {
            let Some((band, d)) = st_wheel.read(cx).eq_nearest(r, e.position) else { return };
            if d > 24. {
                return;
            }
            let dy = e.delta.pixel_delta(px(20.)).y / px(1.);
            st_wheel.update(cx, |s, cx| s.eq_wheel(r, band, dy, cx));
            cx.stop_propagation();
        })
}

/// Carte de réglages précis d'une bande.
fn band_card(s: &AppState, state: &Entity<AppState>, r: SoundRef, eq: &Equalizer, i: usize, wide: bool) -> impl IntoElement {
    let band = eq.bands[i];
    let sel = i == s.editor.eq_band;
    let (fr, en) = band_name(i);
    let shape = match Shape::of(i) {
        Shape::LowShelf => s.t("plateau", "shelf"),
        Shape::Peak => s.t("cloche", "bell"),
        Shape::HighShelf => s.t("plateau", "shelf"),
    };
    let row = |k: &'static str, v: gpui::AnyElement| {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(2.))
            .child(div().text_size(theme::TEXT_XS).text_color(theme::text_faint()).child(k))
            .child(v)
    };
    let sv = |sl: Slider, text: String| value_field(s, state, r, sl, text);
    div()
        .id(SharedString::from(format!("eq-band-{i}")))
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.))
        .gap(px(3.))
        .p(px(if wide { 10. } else { 6. }))
        .rounded(theme::RADIUS)
        .bg(if sel { theme::accent_tint() } else { theme::inset() })
        .border_1()
        .border_color(if sel { theme::accent_edge() } else { theme::border() })
        .cursor_pointer()
        .on_click(on(state, move |s, cx| s.select_eq_band(i, cx)))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(5.))
                .child(
                    div()
                        .flex_none()
                        .size(px(16.))
                        .rounded(px(8.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(if sel { theme::accent() } else { theme::button() })
                        .text_color(if sel { theme::on_accent() } else { theme::text_soft() })
                        .text_size(px(10.))
                        .font_weight(FontWeight::BOLD)
                        .child(format!("{}", i + 1)),
                )
                .when(wide, |d| {
                    d.child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w(px(0.))
                            .child(div().text_size(theme::TEXT_SM).font_weight(FontWeight::SEMIBOLD).truncate().child(s.t(fr, en)))
                            .child(div().text_size(theme::TEXT_XS).text_color(theme::text_faint()).child(shape)),
                    )
                }),
        )
        .child(if wide {
            row("Hz", sv(Slider::EqFreq(i), freq_value(band.freq))).into_any_element()
        } else {
            sv(Slider::EqFreq(i), freq_value(band.freq))
        })
        .child(if wide {
            row("dB", sv(Slider::EqGain(i), format!("{:+.1}", band.gain_db))).into_any_element()
        } else {
            sv(Slider::EqGain(i), format!("{:+.1}", band.gain_db))
        })
        .child(if wide {
            row("Q", sv(Slider::EqQ(i), format!("{:.2}", band.q))).into_any_element()
        } else {
            sv(Slider::EqQ(i), format!("Q{:.1}", band.q))
        })
}

/// Égaliseur complet. `wide` : fenêtre séparée (graphique haut, cartes détaillées) ;
/// sinon la version compacte de l'onglet Édition, avec le bouton pour le détacher.
pub fn panel(s: &AppState, state: &Entity<AppState>, r: SoundRef, wide: bool) -> gpui::Div {
    let eq = s.editor.edits.get(&r).map(|e| e.eq.clone()).unwrap_or_default();
    let on_eq = !eq.bypass;
    let detached = s.eq_window.is_some();

    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(theme::GAP_SM)
        .child(
            div()
                .flex()
                .items_center()
                .gap(theme::GAP_SM)
                .child(div().font_weight(FontWeight::SEMIBOLD).child(s.t("Égaliseur", "Equalizer")))
                .child(
                    div()
                        .px(px(6.))
                        .rounded(theme::RADIUS_SM)
                        .bg(theme::inset())
                        .border_1()
                        .border_color(theme::border())
                        .text_size(theme::TEXT_XS)
                        .text_color(theme::text_dim())
                        .child(s.t("5 BANDES", "5 BANDS")),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(theme::GAP_XS)
                .child(
                    switch("eq-on", on_eq)
                        .tooltip(tooltip(s.t("Activer / contourner l'égaliseur (comparer avant / après)", "Enable / bypass the equalizer (A/B compare)")))
                        .on_click(on(state, move |s, cx| s.toggle_eq_bypass(r, cx))),
                )
                .child(
                    ghost("eq-reset")
                        .size(px(26.))
                        .text_color(theme::text_dim())
                        .tooltip(tooltip(s.t("Remettre l'égaliseur à plat", "Reset the equalizer")))
                        .child("↺")
                        .on_click(on(state, move |s, cx| s.reset_slider(r, Slider::EqGain(0), cx))),
                )
                .when(!wide, |d| {
                    let st = state.clone();
                    d.child(
                        button("eq-detach")
                            .h(px(26.))
                            .px(px(8.))
                            .text_size(theme::TEXT_SM)
                            .tooltip(tooltip(s.t("Ouvrir l'égaliseur dans une fenêtre", "Open the equalizer in a window")))
                            .child(s.t("Fenêtre", "Window"))
                            .on_click(move |_, _, cx| super::eq_window::open(&st, cx)),
                    )
                }),
        );

    // Version compacte, alors que la fenêtre est ouverte : un résumé et un lien vers elle.
    if detached && !wide {
        let st = state.clone();
        let summary = if eq.is_flat() {
            s.t("Égaliseur neutre", "Flat equalizer").to_string()
        } else {
            eq.bands
                .iter()
                .filter(|b| b.gain_db.abs() >= 0.05)
                .map(|b| format!("{} {:+.1}", fmt_freq(b.freq, s.lang()), b.gain_db))
                .collect::<Vec<_>>()
                .join(" · ")
        };
        return div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(header)
            .child(div().text_size(theme::TEXT_SM).text_color(theme::text_dim()).child(summary))
            .child(
                button("eq-focus-window")
                    .h(px(30.))
                    .text_size(theme::TEXT_SM)
                    .child(s.t("Afficher la fenêtre de l'égaliseur", "Show the equalizer window"))
                    .on_click(move |_, _, cx| super::eq_window::open(&st, cx)),
            );
    }

    let hint = s.t(
        "Glissez un point : fréquence ↔, gain ↕. Molette : largeur (Q). Double-clic : remise à zéro de la bande. Cliquez une valeur pour la saisir.",
        "Drag a point: frequency ↔, gain ↕. Wheel: width (Q). Double-click: reset the band. Click a value to type it.",
    );
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(header)
        .child(graph(s, state, r, &eq, px(if wide { 300. } else { 150. })))
        .child(div().flex().gap(px(if wide { 8. } else { 4. })).children((0..eq::BANDS).map(|i| band_card(s, state, r, &eq, i, wide))))
        .child(div().text_size(theme::TEXT_SM).text_color(theme::text_dim()).child(hint))
}
