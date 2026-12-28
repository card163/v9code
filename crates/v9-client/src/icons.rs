//! Small vector icons, drawn with the painter so they look the same on every machine and
//! never depend on a font having the glyph.

use eframe::egui::{self, pos2, vec2, Color32, CursorIcon, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui};

use crate::theme::Palette;
use crate::theme::Tip;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Icon {
    ChevronRight,
    ChevronLeft,
    /// A box with an arrow leaving it: share or export.
    Share,
    ChevronDown,
    Plus,
    Search,
    Key,
    Gear,
    Copy,
    Check,
    Close,
    Terminal,
    Cli,
    /// A clock: the scheduled tasks.
    Clock,
    /// A globe: the browser.
    Globe,
    /// A phone: the iOS Simulator.
    Phone,
    Diff,
    Sidebar,
    PaneRight,
    More,
    /// Two arrows apart: make the side pane fill the window.
    Expand,
    /// Two arrows together: give the window back to the session.
    Shrink,
    Folder,
    /// An opened folder: a project whose threads are showing.
    FolderOpen,
    ArrowDown,
    Trash,
    Refresh,
    /// A token is hidden (shows an open eye: click to reveal).
    Eye,
    /// A token is visible (shows a struck-through eye: click to hide).
    EyeOff,
    /// A paperclip: add files.
    Attach,
    /// Overlapping speech bubbles for the mode switch and conversation tab.
    Chat,
    ModeCode,
    /// `</>`: code mode.
    Code,
    /// A page with a folded corner.
    File,
    ArrowUp,
    FilePlus,
    Spreadsheet,
    /// A flag on a pole: a checkpoint.
    Checkpoint,
    /// Two chevrons squeezing a line: compact the context.
    Compact,
    /// Coloured app badges for the plugin list.
    PluginDocuments,
    PluginPdf,
    PluginBrowser,
    PluginComputer,
    FolderPlus,
    /// A plug: plugins and tool servers.
    Plug,
    /// A square with a slash: slash commands.
    Slash,
    /// A push pin: keep on top.
    Pin,
    /// A git branch.
    Branch,
    Minus,
    /// A curved arrow back: discard changes.
    Undo,
    /// A pencil: edit.
    Edit,
    /// A microphone: dictate.
    Mic,
    /// Vertical bars of different heights: voice input.
    Wave,
    /// Two chain links: connections to servers.
    Link,
    /// A painter's palette: appearance.
    Palette,
    /// A four-point sparkle: agents.
    Sparkle,
    /// A speech bubble holding a character: language.
    Translate,
    /// A head and shoulders: the account.
    Team,
    User,
    /// A desktop screen on a stand: another computer.
    Bot,
    Monitor,
    /// An open laptop: a Mac.
    Laptop,
    /// The four panes of the Windows mark.
    Windows,
    /// Download arrow above a baseline.
    Download,
    /// A bell: notifications.
    Bell,
}

/// Fills the convex `pts` with a linear gradient running from `a` (colour `c0`) to `b` (colour `c1`).
fn gradient(p: &Painter, pts: &[Pos2], c0: Color32, c1: Color32, a: Pos2, b: Pos2) {
    let d = b - a;
    let tint = |q: Pos2| {
        let t = ((q - a).dot(d) / d.length_sq()).clamp(0.0, 1.0);
        let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
        Color32::from_rgb(m(c0.r(), c1.r()), m(c0.g(), c1.g()), m(c0.b(), c1.b()))
    };
    let mut mesh = egui::Mesh::default();
    let mid = pts.iter().fold(Pos2::ZERO, |s, q| s + q.to_vec2()) / pts.len() as f32;
    mesh.colored_vertex(mid, tint(mid));
    for q in pts { mesh.colored_vertex(*q, tint(*q)); }
    for i in 0..pts.len() as u32 { mesh.add_triangle(0, 1 + i, 1 + (i + 1) % pts.len() as u32); }
    p.add(Shape::mesh(mesh));
}

/// Rounded-rectangle outline as a polygon, corner radius `r`.
fn round_rect_pts(min: Pos2, max: Pos2, r: f32) -> Vec<Pos2> {
    let mut v = Vec::new();
    for (cx, cy, a0) in [(max.x - r, min.y + r, -90.0_f32), (max.x - r, max.y - r, 0.0), (min.x + r, max.y - r, 90.0), (min.x + r, min.y + r, 180.0)] {
        for i in 0..=6 {
            let a = (a0 + 90.0 * i as f32 / 6.0).to_radians();
            v.push(pos2(cx + r * a.cos(), cy + r * a.sin()));
        }
    }
    v
}

fn line(p: &Painter, pts: &[Pos2], s: Stroke) {
    p.add(Shape::line(pts.to_vec(), s));
}

const ICON_STROKE: f32 = 1.25;
const ACTIVITY_ICON_SCALE: f32 = 1.4;

/// Draws `icon` centred in `r`, about 16 units across.
pub fn paint(p: &Painter, icon: Icon, r: Rect, color: Color32) {
    paint_icon(p, icon, r.center(), color, 1.0);
}

/// Like [`paint`], at `scale` times the size, centred on `c` (badges).
pub fn paint_scaled(p: &Painter, icon: Icon, c: Pos2, color: Color32, scale: f32) {
    paint_icon(p, icon, c, color, scale);
}

fn paint_icon(p: &Painter, icon: Icon, c: Pos2, color: Color32, scale: f32) {
    let s = Stroke::new(ICON_STROKE * scale, color);
    let at = |x: f32, y: f32| c + vec2(x, y) * scale;
    match icon {
        Icon::ChevronRight => line(p, &[at(-2.5, -5.0), at(2.5, 0.0), at(-2.5, 5.0)], s),
        Icon::ChevronLeft => line(p, &[at(2.5, -5.0), at(-2.5, 0.0), at(2.5, 5.0)], s),
        Icon::Share => {
            line(p, &[at(-3.5, -1.5), at(-6.0, -1.5), at(-6.0, 6.0), at(6.0, 6.0), at(6.0, -1.5), at(3.5, -1.5)], s);
            line(p, &[at(0.0, 3.0), at(0.0, -7.0)], s);
            line(p, &[at(-3.0, -4.0), at(0.0, -7.0), at(3.0, -4.0)], s);
        }
        Icon::Download => {
            line(p, &[at(0.0, -7.0), at(0.0, 2.5)], s);
            line(p, &[at(-4.0, -1.5), at(0.0, 2.5), at(4.0, -1.5)], s);
            line(p, &[at(-6.5, 6.5), at(6.5, 6.5)], s);
        }
        Icon::ChevronDown => line(p, &[at(-5.0, -2.5), at(0.0, 2.5), at(5.0, -2.5)], s),
        Icon::Mic => {
            p.rect_stroke(Rect::from_center_size(at(0.0, -2.5), vec2(6.0, 10.0)), 3.0, s, egui::StrokeKind::Middle);
            line(p, &[at(-6.0, 0.5), at(-6.0, 1.5), at(-3.5, 5.5), at(0.0, 6.5), at(3.5, 5.5), at(6.0, 1.5), at(6.0, 0.5)], s);
            line(p, &[at(0.0, 6.5), at(0.0, 9.0)], s);
        }
        Icon::Link => {
            // two rounded capsules, tilted 45 degrees, overlapping in the middle
            let diag = std::f32::consts::FRAC_1_SQRT_2;
            let rot = |x: f32, y: f32| at((x - y) * diag, (x + y) * diag);
            for off in [-3.2f32, 3.2] {
                let mut pts = Vec::new();
                for k in 0..=8 {
                    let a = std::f32::consts::PI * (-0.5 + k as f32 / 8.0);
                    pts.push(rot(off + 4.0 + 2.6 * a.cos(), 2.6 * a.sin()));
                }
                for k in 0..=8 {
                    let a = std::f32::consts::PI * (0.5 + k as f32 / 8.0);
                    pts.push(rot(off - 4.0 + 2.6 * a.cos(), 2.6 * a.sin()));
                }
                pts.push(pts[0]);
                line(p, &pts, s);
            }
        }
        Icon::Palette => {
            // a round palette outline with a thumb hole and three paint dots
            p.circle_stroke(at(0.0, 0.0), 7.2, s);
            p.circle_stroke(at(3.4, 3.6), 1.8, s);
            for (x, y) in [(-3.6, -1.0), (-1.2, -4.0), (2.6, -3.4)] {
                p.circle_filled(at(x, y), 1.1, color);
            }
        }
        Icon::Sparkle => {
            let mut pts = Vec::new();
            for k in 0..4 {
                let a = k as f32 * std::f32::consts::FRAC_PI_2;
                let (ca, sa) = (a.cos(), a.sin());
                pts.push(at(ca * 7.5, sa * 7.5));
                let b = a + std::f32::consts::FRAC_PI_4;
                pts.push(at(b.cos() * 2.2, b.sin() * 2.2));
            }
            pts.push(pts[0]);
            line(p, &pts, s);
            p.circle_filled(at(5.5, -5.5), 1.0, color);
        }
        Icon::Bot => {
            line(p, &[at(0.0, -7.0), at(0.0, -4.0)], s);
            p.circle_filled(at(0.0, -7.0), 1.3 * scale, color);
            p.rect_stroke(Rect::from_center_size(at(0.0, 1.5), vec2(14.0, 11.0) * scale), 3.0 * scale, s, StrokeKind::Middle);
            for x in [-1.0, 1.0] {
                p.circle_filled(at(x * 3.0, 1.0), 1.25 * scale, color);
                line(p, &[at(x * 9.0, 0.0), at(x * 9.0, 3.0)], s);
            }
        }
        Icon::Monitor => {
            p.rect_stroke(Rect::from_center_size(at(0.0, -1.5), vec2(16.0, 10.5) * scale), 2.0 * scale, s, StrokeKind::Middle);
            line(p, &[at(0.0, 3.8), at(0.0, 7.0)], s);
            line(p, &[at(-4.0, 7.2), at(4.0, 7.2)], s);
        }
        Icon::Laptop => {
            p.rect_stroke(Rect::from_center_size(at(0.0, -1.8), vec2(13.0, 9.0) * scale), 1.8 * scale, s, StrokeKind::Middle);
            line(p, &[at(-8.0, 5.0), at(8.0, 5.0)], s);
            line(p, &[at(-8.0, 5.0), at(-6.5, 2.9)], s);
            line(p, &[at(8.0, 5.0), at(6.5, 2.9)], s);
        }
        Icon::Windows => {
            // four panes, the left ones a little taller, as the mark is drawn
            for (x, y, h) in [(-7.0, -6.5, 6.0), (0.5, -7.2, 6.7), (-7.0, 0.5, 6.0), (0.5, 0.5, 6.7)] {
                p.rect_filled(Rect::from_min_size(at(x, y), vec2(6.5, h) * scale), 0.5, color);
            }
        }
        Icon::Bell => {
            // the dome (an arc over the middle), the flared skirt, and the clapper under it
            let mut pts = Vec::new();
            for k in 0..=12 {
                let a = std::f32::consts::PI * (1.0 + k as f32 / 12.0);
                pts.push(at(a.cos() * 4.6, -1.2 + a.sin() * 4.6));
            }
            pts.extend([at(4.6, 3.2), at(6.4, 5.0), at(-6.4, 5.0), at(-4.6, 3.2)]);
            pts.push(pts[0]);
            line(p, &pts, s);
            line(p, &[at(0.0, -5.8), at(0.0, -7.0)], s);
            line(p, &[at(-1.8, 7.4), at(-0.9, 8.4), at(0.9, 8.4), at(1.8, 7.4)], s);
        }
        Icon::Team => {
            p.circle_stroke(at(-3.0, -4.0), 3.2, s);
            let pts: Vec<_> = (0..=12).map(|k| {
                let a = std::f32::consts::PI * (1.0 + k as f32 / 12.0);
                at(-3.0 + a.cos() * 6.7, 7.5 + a.sin() * 5.7)
            }).collect();
            line(p, &pts, s);
            for (y, x) in [(-5.0, 9.0), (-1.0, 9.0), (3.0, 7.5)] {
                line(p, &[at(4.5, y), at(x, y)], s);
            }
        }
        Icon::User => {
            p.circle_stroke(at(0.0, -3.2), 3.4, s);
            // shoulders: an arc under the head
            let mut pts = Vec::new();
            for k in 0..=10 {
                let a = std::f32::consts::PI * (1.0 + k as f32 / 10.0);
                pts.push(at(a.cos() * 6.6, 8.2 + a.sin() * 5.6));
            }
            line(p, &pts, s);
        }
        Icon::Translate => {
            p.rect_stroke(Rect::from_center_size(c, vec2(16.0, 13.0)), 3.0, s, StrokeKind::Inside);
            // an "A" on the right, a cross-stroke character on the left
            line(p, &[at(1.0, 3.5), at(4.0, -3.5), at(7.0 - 0.5, 3.5)], s);
            line(p, &[at(2.2, 1.0), at(5.8, 1.0)], s);
            line(p, &[at(-6.0, -2.5), at(-1.0, -2.5)], s);
            line(p, &[at(-3.5, -4.5), at(-3.5, -2.5)], s);
            line(p, &[at(-5.5, 3.0), at(-1.5, -1.0)], s);
            line(p, &[at(-5.5, -1.0), at(-1.5, 3.0)], s);
        }
        Icon::Wave => {
            for (x, h) in [(-7.0, 1.5), (-3.5, 4.5), (0.0, 7.5), (3.5, 3.5), (7.0, 1.5)] {
                line(p, &[at(x, -h), at(x, h)], s);
            }
        }
        Icon::Plus => {
            line(p, &[at(-6.0, 0.0), at(6.0, 0.0)], s);
            line(p, &[at(0.0, -6.0), at(0.0, 6.0)], s);
        }
        Icon::Key => {
            p.circle_stroke(at(3., -3.), 4. * scale, s);
            p.circle_filled(at(4., -4.), scale, color);
            line(p, &[at(0., -1.), at(-7., 6.), at(-7., 7.), at(-4., 7.), at(-4., 5.), at(-2., 5.), at(-2., 3.), at(2., 0.)], s);
        }
        Icon::Search => {
            p.circle_stroke(at(-1.5, -1.5), 5.0, s);
            line(p, &[at(2.2, 2.2), at(6.5, 6.5)], s);
        }
        Icon::Gear => {
            // a six-toothed cog outline with a ring in the middle
            let mut pts = Vec::new();
            for k in 0..6 {
                let mid = k as f32 * std::f32::consts::FRAC_PI_3;
                for (da, rad) in [(-24.0f32, 5.6f32), (-12.0, 7.6), (12.0, 7.6), (24.0, 5.6)] {
                    let a = mid + da.to_radians();
                    pts.push(at(a.cos() * rad, a.sin() * rad));
                }
            }
            pts.push(pts[0]);
            let stroke = Stroke::new(1.2 * scale, color);
            line(p, &pts, stroke);
            p.circle_stroke(c, 2.6 * scale, stroke);
        }
        Icon::Copy => {
            p.rect_stroke(Rect::from_min_size(at(-6.0, -3.0), vec2(8.5, 9.0)), 2.0, s, StrokeKind::Inside);
            line(p, &[at(-3.0, -6.0), at(5.0, -6.0), at(5.0, 3.0)], s);
        }
        Icon::Check => line(p, &[at(-6.0, 0.5), at(-2.0, 4.5), at(6.0, -4.5)], Stroke::new(1.5, color)),
        Icon::Close => {
            line(p, &[at(-4.5, -4.5), at(4.5, 4.5)], s);
            line(p, &[at(4.5, -4.5), at(-4.5, 4.5)], s);
        }
        Icon::Cli => {
            p.rect_stroke(Rect::from_center_size(c, vec2(16.0, 12.5) * scale), 3.0 * scale, s, StrokeKind::Middle);
            line(p, &[at(-4.5, -2.2), at(-1.8, 0.2), at(-4.5, 2.6)], s);
            line(p, &[at(0.5, 3.0), at(4.5, 3.0)], s);
        }
        Icon::Clock => {
            p.circle_stroke(c, 7.5 * scale, s);
            line(p, &[at(0.0, -4.2), at(0.0, 0.0), at(3.4, 2.0)], s);
        }
        Icon::Terminal => {
            p.rect_stroke(Rect::from_center_size(c, vec2(15.0, 13.0)), 3.5, s, StrokeKind::Inside);
            line(p, &[at(-4.0, -2.5), at(-1.5, 0.0), at(-4.0, 2.5)], s);
            line(p, &[at(0.5, 3.0), at(4.0, 3.0)], s);
        }
        Icon::Globe => {
            p.circle_stroke(c, 7.0, s);
            p.add(Shape::ellipse_stroke(c, vec2(3.2, 7.0), s));
            line(p, &[at(-7.0, 0.0), at(7.0, 0.0)], s);
        }
        Icon::Phone => {
            let stroke = Stroke::new(1.2 * scale, color);
            let frame = Rect::from_center_size(c, vec2(9.6, 14.5) * scale);
            p.rect_stroke(frame, 2.3 * scale, stroke, StrokeKind::Middle);
            line(p, &[at(-1.5, 4.8), at(1.5, 4.8)], stroke);
        }
        Icon::Diff => {
            p.rect_stroke(Rect::from_center_size(c, vec2(15.0, 13.0)), 3.5, s, StrokeKind::Inside);
            line(p, &[at(-4.0, -2.0), at(0.0, -2.0)], s);
            line(p, &[at(-2.0, -4.0), at(-2.0, 0.0)], s);
            line(p, &[at(0.5, 3.0), at(4.0, 3.0)], s);
        }
        Icon::Sidebar => {
            p.rect_stroke(Rect::from_center_size(c, vec2(16.0, 13.0)), 3.0, s, StrokeKind::Inside);
            line(p, &[at(-3.0, -6.0), at(-3.0, 6.0)], s);
        }
        Icon::PaneRight => {
            p.rect_stroke(Rect::from_center_size(c, vec2(16.0, 13.0)), 3.0, s, StrokeKind::Inside);
            line(p, &[at(3.0, -6.0), at(3.0, 6.0)], s);
        }
        Icon::Expand => {
            line(p, &[at(1.5, -1.5), at(5.5, -5.5)], s);
            line(p, &[at(1.5, -5.5), at(5.5, -5.5), at(5.5, -1.5)], s);
            line(p, &[at(-1.5, 1.5), at(-5.5, 5.5)], s);
            line(p, &[at(-1.5, 5.5), at(-5.5, 5.5), at(-5.5, 1.5)], s);
        }
        Icon::Shrink => {
            line(p, &[at(5.5, -5.5), at(1.5, -1.5)], s);
            line(p, &[at(5.5, -1.5), at(1.5, -1.5), at(1.5, -5.5)], s);
            line(p, &[at(-5.5, 5.5), at(-1.5, 1.5)], s);
            line(p, &[at(-5.5, 1.5), at(-1.5, 1.5), at(-1.5, 5.5)], s);
        }
        Icon::More => {
            for dx in [-5.0, 0.0, 5.0] {
                p.circle_filled(at(dx, 0.0), 1.5, color);
            }
        }
        Icon::Folder => {
            // a rounded outline with a small tab at the top left
            let mut pts: Vec<Pos2> = Vec::new();
            let corner = |pts: &mut Vec<Pos2>, cx: f32, cy: f32, a0: f32, a1: f32| {
                for k in 0..=6 {
                    let a = (a0 + (a1 - a0) * k as f32 / 6.0).to_radians();
                    pts.push(at(cx + 2.2 * a.cos(), cy + 2.2 * a.sin()));
                }
            };
            pts.push(at(-1.6, -5.0));
            corner(&mut pts, -4.8, -2.8, 270.0, 180.0); // tab's top-left
            corner(&mut pts, -4.8, 2.8, 180.0, 90.0); // bottom-left
            corner(&mut pts, 4.8, 2.8, 90.0, 0.0); // bottom-right
            corner(&mut pts, 4.8, -0.4, 0.0, -90.0); // top-right
            pts.push(at(0.2, -2.6));
            pts.push(at(-1.6, -5.0));
            p.add(Shape::line(pts, s));
        }
        Icon::FolderOpen => {
            // rounded corners: cut each vertex back by `r` along both edges and bend through it
            let round = |v: &[(f32, f32)], closed: bool, r: f32| -> Vec<Pos2> {
                let n = v.len();
                let mut out = Vec::new();
                for i in 0..n {
                    let cur = v[i];
                    if !closed && (i == 0 || i == n - 1) {
                        out.push(at(cur.0, cur.1));
                        continue;
                    }
                    let prev = v[(i + n - 1) % n];
                    let next = v[(i + 1) % n];
                    let toward = |o: (f32, f32)| {
                        let (dx, dy) = (o.0 - cur.0, o.1 - cur.1);
                        let l = (dx * dx + dy * dy).sqrt().max(0.001);
                        let k = r.min(l / 2.0) / l;
                        (cur.0 + dx * k, cur.1 + dy * k)
                    };
                    let (a, b) = (toward(prev), toward(next));
                    for k in 0..=5 {
                        let t = k as f32 / 5.0;
                        let (u, w) = ((1.0 - t) * (1.0 - t), t * t);
                        let m = 2.0 * t * (1.0 - t);
                        out.push(at(u * a.0 + m * cur.0 + w * b.0, u * a.1 + m * cur.1 + w * b.1));
                    }
                }
                if closed {
                    out.push(out[0]);
                }
                out
            };
            // the back of the folder, with its tab, open at the bottom right
            p.add(Shape::line(round(&[(-5.5, 3.5), (-7.0, 3.5), (-7.0, -4.6), (-1.8, -4.6), (-0.2, -2.8), (5.0, -2.8), (5.0, -0.8)], false, 1.8), s));
            // the lifted front flap
            p.add(Shape::line(round(&[(-7.0, 5.0), (-4.2, -0.6), (7.6, -0.6), (4.8, 5.0)], true, 1.6), s));
        }
        Icon::Attach => {
            // a paperclip: outer loop, then the inner hook, tilted 40 degrees
            let rot = 40f32.to_radians();
            let (sn, cs) = rot.sin_cos();
            let arc = |cx: f32, cy: f32, r: f32, a0: f32, a1: f32, out: &mut Vec<(f32, f32)>| {
                for k in 0..=10 {
                    let a = a0 + (a1 - a0) * k as f32 / 10.0;
                    out.push((cx + r * a.cos(), cy + r * a.sin()));
                }
            };
            let pi = std::f32::consts::PI;
            let mut path: Vec<(f32, f32)> = vec![(-1.2, 2.5), (-1.2, -3.5)];
            arc(0.4, -3.5, 1.6, pi, 2.0 * pi, &mut path);
            path.push((2.0, 4.5));
            arc(-0.8, 4.5, 2.8, 0.0, pi, &mut path);
            path.push((-3.6, -5.0));
            arc(-0.4, -5.0, 3.2, pi, 2.0 * pi, &mut path);
            path.push((2.8, 1.5));
            let pts: Vec<Pos2> = path.iter().map(|&(x, y)| at(x * cs - y * sn, x * sn + y * cs)).collect();
            line(p, &pts, s);
        }
        Icon::Plug => {
            // two prongs, a rounded body and a cord, tilted
            let (sn, cs) = 45f32.to_radians().sin_cos();
            let r = |x: f32, y: f32| at(x * cs - y * sn, x * sn + y * cs);
            line(p, &[r(-2.5, -7.0), r(-2.5, -3.5)], s);
            line(p, &[r(2.5, -7.0), r(2.5, -3.5)], s);
            line(p, &[r(-4.0, -3.5), r(4.0, -3.5), r(5.0, -2.5), r(5.0, 1.0), r(3.0, 4.0), r(-3.0, 4.0), r(-5.0, 1.0), r(-5.0, -2.5), r(-4.0, -3.5)], s);
            line(p, &[r(0.0, 4.0), r(0.0, 8.0)], s);
        }
        Icon::Chat => {
            // Leave the back bubble open where the smaller bubble overlaps it.
            let mut back: Vec<_> = (0..=24).map(|i| {
                let angle = (-26.0 - 194.0 * i as f32 / 24.0).to_radians();
                at(-1.6 + 5.65 * angle.cos(), -1.5 + 5.65 * angle.sin())
            }).collect();
            back.extend([at(-7.0, 4.2), at(-2.2, 4.2)]);
            p.add(Shape::line(back, s));

            let mut front: Vec<_> = (0..=30).map(|i| {
                let angle = (90.0 + 306.0 * i as f32 / 30.0).to_radians();
                at(3.8 + 3.8 * angle.cos(), 2.65 + 3.8 * angle.sin())
            }).collect();
            front.push(at(7.6, 6.45));
            p.add(Shape::closed_line(front, s));
        }
        Icon::ModeCode => {
            line(p, &[at(-3.5, -3.7), at(-7.0, 0.0), at(-3.5, 3.7)], s);
            line(p, &[at(3.5, -3.7), at(7.0, 0.0), at(3.5, 3.7)], s);
            line(p, &[at(1.1, -6.5), at(-1.1, 6.5)], s);
        }
        Icon::Code => {
            line(p, &[at(-3.5, -4.5), at(-8.0, 0.0), at(-3.5, 4.5)], s);
            line(p, &[at(3.5, -4.5), at(8.0, 0.0), at(3.5, 4.5)], s);
            line(p, &[at(1.5, -6.0), at(-1.5, 6.0)], s);
        }
        Icon::File => {
            line(p, &[at(-5.0, -7.0), at(2.0, -7.0), at(5.5, -3.5), at(5.5, 7.0), at(-5.0, 7.0), at(-5.0, -7.0)], s);
            line(p, &[at(2.0, -7.0), at(2.0, -3.5), at(5.5, -3.5)], s);
        }
        Icon::Minus => line(p, &[at(-6.0, 0.0), at(6.0, 0.0)], s),
        Icon::Branch => {
            // two nodes on top, one below on the left; the right one curves down into the stem
            p.circle_stroke(at(-4.5, -5.0), 2.1, s);
            p.circle_stroke(at(4.5, -5.0), 2.1, s);
            p.circle_stroke(at(-4.5, 5.0), 2.1, s);
            line(p, &[at(-4.5, -2.9), at(-4.5, 2.9)], s);
            let curve: Vec<Pos2> = (0..=10)
                .map(|k| {
                    let a = (k as f32 / 10.0) * std::f32::consts::FRAC_PI_2;
                    at(-4.5 + 9.0 * a.cos(), 0.8 - 3.7 * (1.0 - a.sin()))
                })
                .collect();
            line(p, &curve, s);
        }
        Icon::Edit => {
            line(p, &[at(-6.0, 6.0), at(-5.0, 2.0), at(3.5, -6.5), at(6.5, -3.5), at(-2.0, 5.0), at(-6.0, 6.0)], s);
            line(p, &[at(1.0, -4.0), at(4.5, -0.5)], s);
        }
        Icon::Undo => {
            let pts: Vec<Pos2> = (0..=10).map(|k| {
                let a = (-90.0 + 180.0 * k as f32 / 10.0).to_radians();
                at(1.0 + 4.5 * a.cos(), 1.0 + 4.5 * a.sin())
            }).collect();
            line(p, &pts, s);
            line(p, &[at(1.0, -3.5), at(-4.0, -3.5)], s);
            line(p, &[at(-1.0, -6.0), at(-4.0, -3.5), at(-1.0, -1.0)], s);
            line(p, &[at(1.0, 5.5), at(-3.0, 5.5)], s);
        }
        Icon::Pin => {
            line(p, &[at(-2.5, -6.5), at(2.5, -6.5)], s);
            line(p, &[at(-2.0, -6.5), at(-2.0, -1.5), at(-4.5, 1.0), at(4.5, 1.0), at(2.0, -1.5), at(2.0, -6.5)], s);
            line(p, &[at(0.0, 1.0), at(0.0, 6.5)], s);
        }
        Icon::Slash => {
            p.rect_stroke(Rect::from_center_size(c, vec2(14.0, 14.0)), 3.5, s, StrokeKind::Inside);
            line(p, &[at(2.5, -4.0), at(-2.5, 4.0)], s);
        }
        Icon::Checkpoint => {
            line(p, &[at(-4.5, 7.0), at(-4.5, -7.0)], s);
            line(p, &[at(-4.5, -6.0), at(5.5, -6.0), at(3.0, -2.5), at(5.5, 1.0), at(-4.5, 1.0)], s);
        }
        Icon::Compact => {
            line(p, &[at(-4.0, -6.5), at(0.0, -2.5), at(4.0, -6.5)], s);
            line(p, &[at(-4.0, 6.5), at(0.0, 2.5), at(4.0, 6.5)], s);
            line(p, &[at(-6.0, 0.0), at(6.0, 0.0)], s);
        }
        Icon::ArrowDown => {
            line(p, &[at(0.0, -6.0), at(0.0, 6.0)], s);
            line(p, &[at(-5.0, 1.0), at(0.0, 6.0), at(5.0, 1.0)], s);
        }
        Icon::ArrowUp => {
            line(p, &[at(0.0, 6.0), at(0.0, -6.0)], s);
            line(p, &[at(-5.0, -1.0), at(0.0, -6.0), at(5.0, -1.0)], s);
        }
        Icon::Spreadsheet => {
            let green = Color32::from_rgb(68, 145, 80);
            p.add(Shape::convex_polygon(vec![at(-7., -6.), at(-5., -8.), at(1., -8.),
                at(7., -2.), at(7., 6.), at(5., 8.), at(-5., 8.), at(-7., 6.)], green, Stroke::NONE));
            p.add(Shape::convex_polygon(vec![at(1., -8.), at(7., -2.), at(1., -2.)],
                Color32::from_rgb(169, 219, 143), Stroke::NONE));
            let grid = Stroke::new(1.0, Color32::WHITE);
            p.rect_stroke(Rect::from_min_max(at(-4., -1.), at(4., 5.)), 1., grid, StrokeKind::Middle);
            line(p, &[at(0., -1.), at(0., 5.)], grid);
            line(p, &[at(-4., 2.), at(4., 2.)], grid);
        }
        Icon::PluginDocuments => {
            gradient(p, &[at(-7., -6.), at(-5., -8.), at(1., -8.), at(7., -2.), at(7., 6.), at(5., 8.), at(-5., 8.), at(-7., 6.)], Color32::from_rgb(96, 150, 250), Color32::from_rgb(64, 100, 220), at(-7., -8.), at(7., 8.));
            p.add(Shape::convex_polygon(vec![at(1., -8.), at(7., -2.), at(1., -2.)],
                Color32::from_rgb(160, 190, 250), Stroke::NONE));
            let w = Stroke::new(1.0, Color32::WHITE);
            for (y, x2) in [(1., 3.), (3.5, 3.), (6., 0.)] { line(p, &[at(-3., y), at(x2, y)], w); }
        }
        Icon::PluginPdf => {
            gradient(p, &[at(-7., -6.), at(-5., -8.), at(1., -8.), at(7., -2.), at(7., 6.), at(5., 8.), at(-5., 8.), at(-7., 6.)], Color32::from_rgb(250, 120, 130), Color32::from_rgb(225, 70, 110), at(-7., -8.), at(7., 8.));
            p.add(Shape::convex_polygon(vec![at(1., -8.), at(7., -2.), at(1., -2.)],
                Color32::from_rgb(250, 170, 120), Stroke::NONE));
            for dx in [-0.25, 0.25] {
                p.text(at(dx, 3.2), egui::Align2::CENTER_CENTER, "PDF", egui::FontId::proportional(6.2), Color32::WHITE);
            }
        }
        Icon::PluginBrowser => {
            let win = Rect::from_min_max(at(-8., -6.), at(8., 6.));
            p.rect_filled(win, 2.0, Color32::from_rgb(226, 232, 240));
            p.rect_filled(Rect::from_min_max(at(-8., -6.), at(8., -3.)), 2.0, Color32::from_rgb(110, 170, 240));
            for x in [-6., -4.] { p.circle_filled(at(x, -4.5), 0.6, Color32::WHITE); }
            let blue = Color32::from_rgb(64, 150, 240);
            p.add(Shape::convex_polygon(vec![at(0., -1.), at(7., 3.), at(4., 4.), at(3., 8.)], blue, Stroke::NONE));
        }
        Icon::PluginComputer => {
            gradient(p, &round_rect_pts(at(-8., -8.), at(8., 8.), 4.0),
                Color32::from_rgb(70, 190, 250), Color32::from_rgb(245, 120, 215), at(-8., -8.), at(8., 8.));
            p.add(Shape::convex_polygon(vec![at(-4., -4.), at(5., 0.), at(1., 1.), at(0., 5.)], Color32::WHITE, Stroke::NONE));
        }
        Icon::FilePlus => {
            line(p, &[at(-5.0, -7.0), at(1.0, -7.0), at(4.5, -3.5), at(4.5, 0.0)], s);
            line(p, &[at(-5.0, -7.0), at(-5.0, 7.0), at(-1.0, 7.0)], s);
            line(p, &[at(1.0, -7.0), at(1.0, -3.5), at(4.5, -3.5)], s);
            line(p, &[at(4.5, 2.5), at(4.5, 8.5)], s);
            line(p, &[at(1.5, 5.5), at(7.5, 5.5)], s);
        }
        Icon::FolderPlus => {
            line(p, &[at(-7.0, 4.5), at(-7.0, -5.0), at(-2.5, -5.0), at(-1.0, -3.0), at(6.0, -3.0), at(7.0, -2.0), at(7.0, 0.0)], s);
            line(p, &[at(-7.0, 4.5), at(-6.0, 5.5), at(-1.0, 5.5)], s);
            line(p, &[at(4.0, 2.0), at(4.0, 8.0)], s);
            line(p, &[at(1.0, 5.0), at(7.0, 5.0)], s);
        }
        Icon::Trash => {
            line(p, &[at(-6.0, -4.0), at(6.0, -4.0)], s);
            line(p, &[at(-2.0, -4.0), at(-2.0, -6.0), at(2.0, -6.0), at(2.0, -4.0)], s);
            line(p, &[at(-4.5, -4.0), at(-3.8, 6.0), at(3.8, 6.0), at(4.5, -4.0)], s);
        }
        Icon::Eye | Icon::EyeOff => {
            // an almond made of two arcs, with a pupil
            let (w, h) = (7.5, 4.6);
            let top: Vec<Pos2> = (0..=12).map(|k| {
                let t = k as f32 / 12.0;
                at(-w + 2.0 * w * t, -h * 4.0 * t * (1.0 - t))
            }).collect();
            let bottom: Vec<Pos2> = (0..=12).map(|k| {
                let t = k as f32 / 12.0;
                at(-w + 2.0 * w * t, h * 4.0 * t * (1.0 - t))
            }).collect();
            line(p, &top, s);
            line(p, &bottom, s);
            p.circle_stroke(at(0.0, 0.0), 2.2, s);
            if icon == Icon::EyeOff {
                line(p, &[at(-6.5, 6.0), at(6.5, -6.0)], s);
            }
        }
        Icon::Refresh => refresh_arrow(p, c, color, 0.0),
    }
}

fn refresh_arrow(p: &Painter, c: Pos2, color: Color32, angle: f32) {
    let rotation = egui::emath::Rot2::from_angle(angle);
    let at = |x, y| c + rotation * vec2(x, y);
    let stroke = Stroke::new(ICON_STROKE, color);
    let cap = ICON_STROKE / 2.0;
    let radius = 8.0 - cap;
    let mut points = Vec::with_capacity(34);
    for i in 0..=32 {
        let a = 0.84 + (std::f32::consts::TAU - 1.16) * i as f32 / 32.0;
        points.push(at(radius * a.cos(), radius * a.sin()));
    }
    let tip = at(radius, -2.2);
    points.push(tip);
    p.circle_filled(points[0], cap, color);
    p.add(Shape::line(points, stroke));
    let head = [at(2.2, -2.2), tip, at(radius, -radius)];
    line(p, &head, stroke);
    for point in head {
        p.circle_filled(point, cap, color);
    }
}

pub fn spinner(color: Color32) -> impl egui::Widget {
    move |ui: &mut Ui| {
        let (rect, response) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
        if ui.is_rect_visible(rect) {
            let angle = ui.input(|i| i.time.fract() as f32) * std::f32::consts::TAU;
            refresh_arrow(ui.painter(), rect.center(), color, angle);
            ui.ctx().request_repaint();
        }
        response
    }
}

/// A square, icon-only button with a hover background, tooltip and pointer cursor.
pub fn button(ui: &mut Ui, icon: Icon, tip: &str, selected: bool, p: &Palette) -> Response {
    button_with_scale(ui, icon, tip, selected, p, 1.0)
}

/// An icon button with a larger glyph for the activity bar.
pub fn activity_button(ui: &mut Ui, icon: Icon, tip: &str, selected: bool, p: &Palette) -> Response {
    let scale = match icon {
        Icon::Plus | Icon::Chat | Icon::ModeCode | Icon::Branch | Icon::Gear | Icon::Team | Icon::User | Icon::Bot | Icon::Monitor | Icon::Phone | Icon::Cli | Icon::Clock => ACTIVITY_ICON_SCALE,
        _ => 1.0,
    };
    button_with_scale(ui, icon, tip, selected, p, scale)
}

fn button_with_scale(ui: &mut Ui, icon: Icon, tip: &str, selected: bool, p: &Palette, scale: f32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand).tip(tip);
    let fill = if selected {
        Some(p.accent.gamma_multiply(0.2))
    } else if resp.is_pointer_button_down_on() {
        Some(p.line)
    } else if resp.hovered() {
        Some(p.bubble)
    } else {
        None
    };
    if let Some(f) = fill {
        ui.painter().rect_filled(rect, 8.0, f);
    }
    let color = if selected { p.selected_icon } else if resp.hovered() { p.text } else { p.weak };
    paint_icon(ui.painter(), icon, rect.center(), color, scale);
    resp
}

/// The folding arrow for `CollapsingHeader::icon` and `CollapsingState::show_toggle_button`:
/// a chevron that turns from right to down as the section opens.
pub fn chevron_icon(ui: &mut Ui, openness: f32, resp: &Response) {
    let c = resp.rect.center();
    let a = openness * std::f32::consts::FRAC_PI_2;
    let (sin, cos) = a.sin_cos();
    let rot = |x: f32, y: f32| pos2(c.x + x * cos - y * sin, c.y + x * sin + y * cos);
    let color = if resp.hovered() { ui.visuals().text_color() } else { ui.visuals().weak_text_color() };
    ui.painter().add(Shape::line(vec![rot(-2.0, -3.5), rot(2.0, 0.0), rot(-2.0, 3.5)], Stroke::new(1.25, color)));
}

pub const LABELLED_ROW_HEIGHT: f32 = 30.0;

/// An icon followed by a label, as one clickable row (sidebar entries and the like).
pub fn labelled_row(ui: &mut Ui, icon: Icon, label: &str, p: &Palette) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), LABELLED_ROW_HEIGHT), Sense::click());
    let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter().rect_filled(rect, 8.0, p.bubble.gamma_multiply(0.55));
    }
    paint(ui.painter(), icon, Rect::from_center_size(pos2(rect.left() + 18.0, rect.center().y), vec2(16.0, 16.0)), p.weak);
    ui.painter().text(pos2(rect.left() + 34.0, rect.center().y), egui::Align2::LEFT_CENTER, label, egui::FontId::proportional(14.0), p.text);
    resp
}

/// The state of a tool call as one small disc, `c` its centre: a green ring with a check (done), a
/// red ring with a cross (failed), a turning arc (running), a plain ring (waiting).
pub fn status_disc(ui: &Ui, c: Pos2, status: &str, p: &Palette, open: bool, hovered: bool) {
    let paint = ui.painter();
    let r = 7.5;
    // one colour for every state: the glyph says what happened, not a hue
    let ink = p.text;
    let glyph: u8 = match status {
        "completed" => 1,
        "failed" => 2,
        // a call that has been announced or is running: both are work in progress
        _ => 3,
    };
    if open || hovered {
        paint.circle_filled(c, r, ink.gamma_multiply(if open { 0.16 } else { 0.1 }));
    }
    if glyph == 3 {
        // a faint ring with a bright arc running round it, easing in and out, and a dot breathing in the middle
        let t = ui.input(|i| i.time) as f32;
        paint.circle_stroke(c, r, Stroke::new(1.4, ink.gamma_multiply(0.18)));
        let turn = t * 2.0 * std::f32::consts::PI / 1.1;
        let sweep = std::f32::consts::PI * (0.55 + 0.35 * (t * 2.6).sin());
        let pts: Vec<Pos2> = (0..=20).map(|k| {
            let a = turn + k as f32 / 20.0 * sweep;
            pos2(c.x + a.cos() * r, c.y + a.sin() * r)
        }).collect();
        paint.add(Shape::line(pts, Stroke::new(1.8, ink)));
        paint.circle_filled(c, 1.6 + 0.7 * (t * 4.0).sin().abs(), ink.gamma_multiply(0.55));
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(16));
        return;
    }
    paint.circle_stroke(c, r, Stroke::new(1.4, ink));
    let st = Stroke::new(1.5, ink);
    match glyph {
        1 => {
            paint.add(Shape::line(vec![c + vec2(-3.0, 0.2), c + vec2(-0.8, 2.6), c + vec2(3.2, -2.2)], st));
        }
        2 => {
            paint.line_segment([c + vec2(-2.7, -2.7), c + vec2(2.7, 2.7)], st);
            paint.line_segment([c + vec2(-2.7, 2.7), c + vec2(2.7, -2.7)], st);
        }
        _ => {}
    }
}

/// A collapsing header whose arrow is the status disc: one mark that shows how the call ended
/// and folds the section.
pub fn status_header(text: impl Into<egui::WidgetText>, status: &str, p: &Palette) -> egui::CollapsingHeader {
    let (status, p) = (status.to_string(), *p);
    egui::CollapsingHeader::new(text).icon(move |ui, openness, resp| status_disc(ui, resp.rect.center(), &status, &p, openness > 0.5, resp.hovered()))
}

/// A collapsing header with the turning chevron.
pub fn header(text: impl Into<egui::WidgetText>) -> egui::CollapsingHeader {
    egui::CollapsingHeader::new(text).icon(chevron_icon)
}

/// Which company's agent a connection talks to, judged from its name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Brand {
    Claude,
    OpenAi,
    DingTalk,
    Feishu,
    Gemini,
    /// V8, the server operations tool (`v8ctl`).
    V8,
    Telegram,
    /// Xiaohongshu (RED), the `xhs` tool.
    Xhs,
    Other,
}

impl Brand {
    pub fn detect(names: &[&str]) -> Brand {
        let all = names.join(" ").to_lowercase();
        if names.iter().any(|n| n.eq_ignore_ascii_case("telegram") || n.to_lowercase().contains("tgctl") || n.rsplit('/').next().is_some_and(|b| b == "tg")) {
            return Brand::Telegram;
        }
        if names.iter().any(|n| n.eq_ignore_ascii_case("xhs") || n.rsplit('/').next().is_some_and(|b| b == "xhs") || n.contains("小红书") || n.to_lowercase().contains("xiaohongshu")) {
            return Brand::Xhs;
        }
        if names.iter().any(|n| n.eq_ignore_ascii_case("v8") || n.to_lowercase().contains("v8ctl")) {
            return Brand::V8;
        }
        if all.contains("claude") || all.contains("anthropic") {
            Brand::Claude
        } else if ["chatgpt", "gpt", "openai", "codex"].iter().any(|k| all.contains(k)) {
            Brand::OpenAi
        } else if ["feishu", "lark", "飞书"].iter().any(|k| all.contains(k)) {
            Brand::Feishu
        } else if ["dingtalk", "dws", "钉钉"].iter().any(|k| all.contains(k)) {
            Brand::DingTalk
        } else if all.contains("gemini") {
            Brand::Gemini
        } else {
            Brand::Other
        }
    }
}

/// A simplified mark of the agent's maker, `size` points across, centred on `c`.
/// Claude: a burst of rounded rays in its orange. ChatGPT: three crossed rounded bars.
/// Anything else: a plain ring.
pub fn paint_brand(p: &Painter, brand: Brand, c: Pos2, size: f32, ink: Color32) {
    let r = size / 2.0;
    match brand {
        Brand::Claude => {
            let orange = Color32::from_rgb(217, 119, 87);
            let s = Stroke::new(size * 0.13, orange);
            for k in 0..10 {
                let a = k as f32 * std::f32::consts::TAU / 10.0;
                // alternate long and short rays so it reads as a spark, not a sun
                let (inner, outer) = if k % 2 == 0 { (r * 0.18, r) } else { (r * 0.18, r * 0.72) };
                let d = vec2(a.cos(), a.sin());
                p.line_segment([c + d * inner, c + d * outer], s);
                p.circle_filled(c + d * outer, s.width / 2.0, orange);
            }
        }
        Brand::OpenAi => {
            let s = Stroke::new(size * 0.1, ink);
            let (half, w) = (r * 0.9, r * 0.36);
            for k in 0..3 {
                let a = k as f32 * std::f32::consts::PI / 3.0;
                let (d, n) = (vec2(a.cos(), a.sin()), vec2(-a.sin(), a.cos()));
                // a capsule outline along d
                let mut pts = Vec::new();
                for i in 0..=8 {
                    let t = std::f32::consts::PI * i as f32 / 8.0;
                    pts.push(c + d * (half - w + w * t.sin()) + n * (w * t.cos()));
                }
                for i in 0..=8 {
                    let t = std::f32::consts::PI * i as f32 / 8.0;
                    pts.push(c - d * (half - w + w * t.sin()) - n * (w * t.cos()));
                }
                pts.push(pts[0]);
                p.add(Shape::line(pts, s));
            }
        }
        Brand::DingTalk => {
            // a blue disc with the white swallow, simplified to a wing and a tail
            let blue = Color32::from_rgb(50, 150, 250);
            p.circle_filled(c, r, blue);
            let at = |x: f32, y: f32| c + vec2(x, y) * r * 0.78;
            for poly in [
                vec![at(-0.55, -0.55), at(0.55, -0.25), at(0.3, 0.1), at(-0.35, -0.05)],
                vec![at(0.4, -0.02), at(0.02, 0.62), at(-0.08, 0.2)],
            ] {
                p.add(Shape::convex_polygon(poly, Color32::WHITE, Stroke::NONE));
            }
        }
        Brand::Gemini => {
            // the four-point spark: an astroid, filled from its centre
            let blue = Color32::from_rgb(66, 133, 244);
            let pts: Vec<Pos2> = (0..48).map(|i| {
                let t = std::f32::consts::TAU * i as f32 / 48.0;
                c + vec2(t.cos().powi(3), t.sin().powi(3)) * r
            }).collect();
            let mut mesh = egui::epaint::Mesh::default();
            mesh.colored_vertex(c, blue);
            for q in &pts { mesh.colored_vertex(*q, blue); }
            for i in 0..pts.len() as u32 { mesh.add_triangle(0, 1 + i, 1 + (i + 1) % pts.len() as u32); }
            p.add(Shape::mesh(mesh));
        }
        Brand::Telegram => {
            p.circle_filled(c, r, Color32::from_rgb(34, 158, 217));
            let plane = [c + vec2(-0.46, 0.0) * r, c + vec2(0.5, -0.46) * r, c + vec2(0.2, 0.5) * r, c + vec2(-0.02, 0.16) * r];
            p.add(egui::Shape::convex_polygon(vec![plane[0], plane[1], plane[2]], Color32::WHITE, Stroke::NONE));
            p.add(egui::Shape::convex_polygon(vec![plane[0], plane[3], plane[1]], Color32::from_rgb(200, 218, 234), Stroke::NONE));
        }
        Brand::Xhs => {
            // the picture is used where there is one; this is the plain red tile
            p.rect_filled(Rect::from_center_size(c, vec2(size, size)), size * 0.22, Color32::from_rgb(255, 36, 66));
        }
        Brand::Feishu | Brand::V8 | Brand::Other => {
            p.circle_stroke(c, r * 0.7, Stroke::new(size * 0.11, ink));
            p.circle_filled(c, r * 0.22, ink);
        }
    }
}
