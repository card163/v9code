use super::*;
use egui::{Color32 as C, Rect, Stroke};

const PRESETS: [&str; 9] = [
    "", "cat", "panda", "rabbit", "bear", "frog", "chick", "pig", "koala",
];

pub(super) fn paint(ui: &egui::Ui, icon: &str, platform: &str, rect: Rect, ink: C) {
    let black = C::from_rgb(49, 39, 55);
    let blush = C::from_rgb(255, 141, 145);
    let cream = C::from_rgb(255, 244, 219);
    let fur = match icon {
        "cat" => C::from_rgb(255, 175, 76),
        "panda" => C::from_gray(248),
        "rabbit" => C::from_rgb(255, 222, 235),
        "bear" => C::from_rgb(196, 132, 92),
        "frog" => C::from_rgb(136, 214, 116),
        "chick" => C::from_rgb(255, 216, 77),
        "pig" => C::from_rgb(255, 174, 183),
        "koala" => C::from_rgb(166, 186, 211),
        _ => {
            return icons::paint_scaled(
                ui.painter(),
                super::remote::platform_icon(platform),
                rect.center(),
                ink,
                rect.width() / 22.0,
            )
        }
    };
    let p = ui.painter();
    let k = rect.width() / 32.;
    let at = |x, y| rect.center() + egui::vec2(x, y) * k;
    let oval = |x, y, w, h, c| {
        p.add(egui::Shape::ellipse_filled(
            at(x, y),
            egui::vec2(w, h) * k,
            c,
        ));
    };
    for s in [-1., 1.] {
        match icon {
            "cat" => {
                p.add(egui::Shape::convex_polygon(
                    vec![at(3. * s, -7.), at(12. * s, -14.), at(13. * s, 0.)],
                    fur,
                    Stroke::NONE,
                ));
                oval(9.8 * s, -8., 1.6, 2.3, blush);
            }
            "rabbit" => {
                oval(5.7 * s, -7., 4., 9., fur);
                oval(5.7 * s, -8., 1.9, 5., blush);
            }
            "chick" => oval(2. * s, -10., 2., 4., fur),
            "frog" => oval(7. * s, -6., 6., 6., fur),
            _ => {
                oval(
                    9.5 * s,
                    -6.,
                    6.,
                    6.,
                    if icon == "panda" { black } else { fur },
                );
                if icon != "panda" {
                    oval(
                        9.5 * s,
                        -6.,
                        3.6,
                        3.6,
                        if icon == "koala" { cream } else { blush },
                    );
                }
            }
        }
    }
    oval(0., 3., 13.5, 11.5, fur);
    if matches!(icon, "bear" | "cat") {
        oval(0., 7., 6., 4., cream);
    }
    for s in [-1., 1.] {
        let (x, y) = if icon == "frog" {
            (7. * s, -5.)
        } else {
            (5.7 * s, 2.)
        };
        if icon == "panda" {
            oval(x, y, 4., 4.7, black);
        }
        if icon == "frog" {
            oval(x, y, 4., 4., C::WHITE);
        }
        oval(x, y, 1.8, 2.3, black);
        oval(x - 0.5, y - 0.8, 0.65, 0.65, C::WHITE);
        oval(9. * s, 6., 2.2, 1.3, blush);
    }
    match icon {
        "pig" => {
            oval(0., 7., 5., 3.5, blush);
            for x in [-2., 2.] {
                oval(x, 7., 0.8, 1.3, black);
            }
        }
        "chick" => oval(0., 6., 4., 2.2, C::from_rgb(248, 131, 39)),
        "koala" => oval(0., 5., 2.8, 4., black),
        _ => {
            if icon != "frog" {
                oval(0., 5., 1.8, 1.2, black);
            }
            p.add(egui::Shape::line(
                vec![at(-2.4, 7.), at(0., 8.5), at(2.4, 7.)],
                Stroke::new(1.35 * k, black),
            ));
        }
    }
}

pub(super) fn picker(ui: &mut egui::Ui, p: &theme::Palette, current: &str) -> Option<&'static str> {
    let button = |ui: &mut egui::Ui, icon: &str, selected: bool| {
        let (rect, r) = ui.allocate_exact_size(egui::vec2(38., 38.), egui::Sense::click());
        ui.painter().rect(
            rect,
            9.,
            if r.hovered() || selected {
                p.bubble
            } else {
                p.card
            },
            Stroke::new(
                1.,
                if selected || r.hovered() {
                    p.accent
                } else {
                    p.line
                },
            ),
            egui::StrokeKind::Inside,
        );
        paint(ui, icon, std::env::consts::OS, rect.shrink(4.), p.text);
        r.on_hover_cursor(egui::CursorIcon::PointingHand)
    };
    let r = button(ui, current, false);
    let mut choice = None;
    egui::Popup::menu(&r)
        .align(egui::RectAlign::BOTTOM_END)
        .show(|ui| {
            ui.vertical(|ui| {
                for row in PRESETS.chunks(3) {
                    ui.horizontal(|ui| {
                        for &icon in row {
                            if button(ui, icon, current == icon).clicked() {
                                choice = Some(icon);
                                ui.close();
                            }
                        }
                    });
                }
            });
        });
    choice
}
