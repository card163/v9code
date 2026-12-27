use crate::theme::Tip;
use eframe::egui::*;

pub(super) fn tool(ui: &mut Ui, i: usize, tip: &str) -> bool {
    if matches!(i, 6 | 9 | 12) {
        ui.separator();
    }
    let (r, response) = ui.allocate_exact_size(vec2(28., 28.), Sense::click());
    let v = ui.style().interact(&response);
    let p = ui.painter();
    if response.hovered() {
        p.rect_filled(r, 5, v.weak_bg_fill);
    }
    let c = v.fg_stroke.color;
    let s = Stroke::new(if i == 1 { 2.2 } else { 1.45 }, c);
    let pt = |x: f32, y: f32| r.center() + vec2(x - 8., y - 8.);
    let path = |points: &[(u8, u8)]| {
        p.add(Shape::line(
            points
                .iter()
                .map(|&(x, y)| pt(x as f32, y as f32))
                .collect(),
            s,
        ));
    };
    match i {
        0 => {
            path(&[(3, 2), (3, 14)]);
            path(&[(13, 2), (13, 14)]);
            path(&[(3, 8), (13, 8)]);
        }
        1 => {
            path(&[
                (3, 8),
                (10, 8),
                (12, 6),
                (12, 4),
                (10, 2),
                (3, 2),
                (3, 14),
                (11, 14),
                (13, 12),
                (13, 10),
                (10, 8),
            ]);
        }
        2 => {
            path(&[(6, 2), (14, 2)]);
            path(&[(10, 2), (6, 14)]);
            path(&[(2, 14), (10, 14)]);
        }
        3 => {
            path(&[(1, 3), (13, 3)]);
            path(&[(1, 8), (1, 14)]);
            path(&[(6, 8), (15, 8)]);
            path(&[(6, 13), (15, 13)]);
        }
        4 => {
            path(&[(5, 3), (0, 8), (5, 13)]);
            path(&[(11, 3), (16, 8), (11, 13)]);
        }
        5 => {
            path(&[
                (6, 7),
                (10, 2),
                (13, 1),
                (15, 3),
                (15, 6),
                (11, 10),
                (8, 10),
            ]);
            path(&[(10, 9), (6, 14), (3, 15), (1, 13), (1, 10), (5, 6), (8, 6)]);
        }
        6..=8 => {
            for y in [3, 8, 13] {
                path(&[(7, y), (15, y)]);
            }
            if i == 6 {
                for y in [3., 8., 13.] {
                    p.circle_filled(pt(2., y), 1., c);
                }
            } else if i == 7 {
                for (y, t) in [(4., "1"), (12., "2")] {
                    p.text(
                        pt(2., y),
                        Align2::CENTER_CENTER,
                        t,
                        FontId::proportional(9.),
                        c,
                    );
                }
            } else {
                path(&[(1, 2), (5, 2), (5, 6), (1, 6), (1, 2)]);
                path(&[(1, 12), (3, 14), (6, 10)]);
            }
        }
        9 => {
            p.circle_stroke(pt(8., 8.), 3., s);
            p.add(Shape::line(
                (0..=32)
                    .map(|n| {
                        let a = n as f32 * 0.153;
                        r.center() + Vec2::angled(-a) * 7.
                    })
                    .collect(),
                s,
            ));
            path(&[(11, 5), (11, 10), (13, 11), (15, 9), (15, 8)]);
        }
        10 => {
            path(&[
                (8, 2),
                (1, 2),
                (1, 12),
                (4, 12),
                (4, 15),
                (8, 12),
                (14, 12),
                (14, 8),
            ]);
            path(&[(8, 8), (15, 1), (10, 1)]);
            path(&[(15, 1), (15, 6)]);
        }
        11 => {
            p.rect_stroke(r.shrink2(vec2(7.5, 6.5)), 1, s, StrokeKind::Middle);
            path(&[(5, 11), (11, 5)]);
        }
        _ => {
            path(&[(6, 2), (1, 7), (6, 12)]);
            path(&[(1, 7), (10, 7), (13, 8), (15, 11), (15, 14)]);
        }
    }
    response.tip(tip).clicked()
}

pub(super) fn kind_button(ui: &mut Ui, kind: &str, selected: bool, width: f32) -> bool {
    let pal = crate::theme::pal(ui);
    let radius = CornerRadius {
        nw: if kind == "需求" { 6 } else { 0 },
        sw: if kind == "需求" { 6 } else { 0 },
        ne: if kind == "其他" { 6 } else { 0 },
        se: if kind == "其他" { 6 } else { 0 },
    };
    let response = ui.add_sized(
        [width, 30.],
        Button::selectable(selected, format!("      {kind}"))
            .corner_radius(radius)
            .stroke(Stroke::new(1., pal.line)),
    );
    let center = response.rect.center() - vec2(18., 0.);
    let p = ui.painter();
    let color = if selected {
        ui.visuals().selection.stroke.color
    } else if kind == "Bug" {
        pal.bad
    } else {
        pal.text
    };
    let stroke = Stroke::new(1.4, color);
    let pt = |x, y| center + vec2(x, y);
    match kind {
        "需求" => {
            p.add(Shape::closed_line(
                vec![
                    pt(-5., -6.),
                    pt(5., -6.),
                    pt(5., 6.),
                    pt(0., 3.),
                    pt(-5., 6.),
                ],
                stroke,
            ));
        }
        "Bug" => {
            p.circle_stroke(pt(0., -3.), 2.5, stroke);
            p.rect(
                Rect::from_center_size(pt(0., 1.5), vec2(8., 10.)),
                4,
                pal.bg,
                stroke,
                StrokeKind::Middle,
            );
            p.line_segment([pt(0., 1.), pt(0., 6.)], stroke);
            for side in [-1., 1.] {
                for y in [-3., 0., 3.] {
                    p.line_segment([pt(side * 4., y + 1.), pt(side * 7., y * 1.5 + 1.)], stroke);
                }
            }
        }
        _ => {
            for x in [-5., 0., 5.] {
                p.circle_filled(pt(x, 0.), 1.3, color);
            }
        }
    }
    response.clicked()
}
