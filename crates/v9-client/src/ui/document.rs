use super::{Block, bold_font, cached_blocks, code_block, inline_label, list_item, ui_key};
use crate::theme;
use eframe::egui::*;
use std::path::{Path, PathBuf};

// Only intercept relative links while painting a local document.
pub(super) fn follow(ui: &Ui, url: &str) -> bool {
    let Some(base) = ui.data(|d| d.get_temp::<PathBuf>(ui_key("document-base"))) else {
        return false;
    };
    if url.starts_with("https://") || url.starts_with("http://") {
        return false;
    }
    let name = url.split('#').next().unwrap_or("");
    if !name.is_empty() && !name.contains(':') && Path::new(name).is_relative() {
        let path = base.join(name.replace("%20", " "));
        ui.data_mut(|d| {
            d.insert_temp(
                ui_key("document-target"),
                path.canonicalize().unwrap_or(path),
            )
        });
    }
    true
}

// Index individual table rows as well as blocks so a long table stays cheap.
#[derive(Clone)]
struct PreviewRow {
    block: usize,
    cell_row: usize,
    mermaid: bool,
    gap: f32,
    height: f32,
}

#[derive(Clone, Default)]
struct DocumentLayout {
    source: Option<Id>,
    rows: Vec<PreviewRow>,
    offsets: Vec<f32>,
}

impl DocumentLayout {
    fn new(blocks: &[Block], source: Id) -> Self {
        let mut layout = Self {
            source: Some(source),
            ..Default::default()
        };
        let mut last_item = false;
        for (block, b) in blocks.iter().enumerate() {
            let item = matches!(b, Block::Bullet(..) | Block::Numbered(..));
            let gap = if block == 0 {
                0.
            } else if item && last_item {
                5.
            } else if matches!(b, Block::Heading(..)) {
                30.
            } else {
                18.
            };
            last_item = item;
            let mermaid = matches!(b, Block::Code(lang, _) if lang.eq_ignore_ascii_case("mermaid"));
            let (count, estimate) = match b {
                Block::Table(rows, _) => (rows.len(), 42.),
                Block::Heading(..) => (1, 34.),
                Block::Code(..) if mermaid => (1, 240.),
                Block::Code(_, t) => (1, 42. + 17. * t.lines().count() as f32),
                Block::Quote(t) => (1, 20. + 21. * t.lines().count() as f32),
                Block::Para(t) => (1, 21. * t.lines().count() as f32),
                _ => (1, 21.),
            };
            for cell_row in 0..count {
                let gap = if cell_row == 0 { gap } else { 0. };
                layout.rows.push(PreviewRow {
                    block,
                    cell_row,
                    mermaid,
                    gap,
                    height: gap + estimate,
                });
            }
        }
        layout.offsets.resize(layout.rows.len() + 1, 0.);
        layout.reindex(0);
        layout
    }

    fn reindex(&mut self, first: usize) {
        for i in first..self.rows.len() {
            self.offsets[i + 1] = self.offsets[i] + self.rows[i].height;
        }
    }
}

pub(crate) fn show(ui: &mut Ui, path: &Path, text: &str) -> Option<PathBuf> {
    show_in_area(ui, path, text, ScrollArea::vertical())
}

fn show_in_area(ui: &mut Ui, path: &Path, text: &str, area: ScrollArea) -> Option<PathBuf> {
    // the page follows the window theme: white paper in light, the editor background in dark
    let dark = ui.visuals().dark_mode;
    let p = theme::palette(dark);
    ui.data_mut(|d| {
        d.insert_temp(
            ui_key("document-base"),
            path.parent().unwrap_or(Path::new(".")).to_owned(),
        )
    });
    Frame::new()
        .fill(if dark { p.bg } else { Color32::WHITE })
        .inner_margin(18)
        .show(ui, |ui| {
            if !dark {
                *ui.visuals_mut() = Visuals::light();
            }
            ui.style_mut()
                .text_styles
                .insert(TextStyle::Body, FontId::proportional(16.));
            ui.style_mut().interaction.selectable_labels = true;
            let out = area.id_salt(("document", path))
                .auto_shrink([false, false])
                .show_viewport(ui, |ui, viewport| {
                    ui.set_width((ui.available_width() - 12.).max(40.));
                    ui.spacing_mut().item_spacing.y = 0.;
                    let blocks = cached_blocks(text);
                    let key = ui.make_persistent_id("preview-layout");
                    let source = key.with((text, ui.available_width().to_bits()));
                    let mut layout = ui
                        .data_mut(|d| d.remove_temp::<DocumentLayout>(key))
                        .filter(|l| l.source == Some(source))
                        .unwrap_or_else(|| DocumentLayout::new(&blocks, source));
                    let first = layout
                        .offsets
                        .partition_point(|&y| y <= viewport.top())
                        .saturating_sub(1);
                    let origin = ui.cursor().top();
                    ui.add_space(layout.offsets[first]);
                    let mut changed = false;
                    for (index, row) in layout.rows.iter_mut().enumerate().skip(first) {
                        let top = ui.cursor().top();
                        if top - origin > viewport.bottom() + 100. {
                            break;
                        }
                        ui.add_space(row.gap);
                        ui.push_id(index, |ui| match &blocks[row.block] {
                            Block::Heading(level, t) => {
                                let size = match level {
                                    1 => 27.,
                                    2 => 22.,
                                    3 => 19.,
                                    _ => 17.,
                                };
                                ui.add(
                                    Label::new(
                                        RichText::new(
                                            super::inline(t)
                                                .into_iter()
                                                .map(|(_, s)| s)
                                                .collect::<String>(),
                                        )
                                        .font(bold_font(size))
                                        .color(p.text),
                                    )
                                    .wrap(),
                                );
                                ui.add_space(7.);
                            }
                            Block::Para(t) => inline_label(ui, t, &p),
                            Block::Bullet(n, t) => list_item(ui, *n, "•", t, &p),
                            Block::Numbered(n, k, t) => list_item(ui, *n, &format!("{k}."), t, &p),
                            Block::Rule => {
                                ui.separator();
                            }
                            Block::Quote(t) => {
                                Frame::new()
                                    .fill(p.code)
                                    .inner_margin(10)
                                    .show(ui, |ui| inline_label(ui, t, &p));
                            }
                            Block::Code(lang, t) => {
                                if !row.mermaid || !flow(ui, t) {
                                    code_block(ui, lang, t, &p);
                                }
                            }
                            Block::Table(rows, header) => {
                                let r = row.cell_row;
                                let row = &rows[r];
                                if !row.is_empty() {
                                    ui.add_space(10.);
                                    ui.columns(row.len(), |cols| {
                                        for (col, cell) in cols.iter_mut().zip(row) {
                                            col.add_space(1.);
                                            super::inline_label_ex(
                                                col,
                                                cell,
                                                &p,
                                                *header && r == 0,
                                            );
                                        }
                                    });
                                    ui.add_space(10.);
                                    ui.painter().hline(
                                        ui.max_rect().x_range(),
                                        ui.cursor().top(),
                                        Stroke::new(1., if dark { p.line } else { Color32::from_gray(233) }),
                                    );
                                }
                            }
                        });
                        let height = ui.cursor().top() - top;
                        if (row.height - height).abs() > 0.1 {
                            row.height = height;
                            changed = true;
                        }
                    }
                    if changed {
                        layout.reindex(first);
                    }
                    // pad down to the end of the document; `set_min_height` counts from the cursor, which sits at
                    // the last drawn row, and would leave a blank area below the text
                    let end = origin + layout.offsets.last().copied().unwrap_or_default();
                    ui.add_space((end - ui.cursor().top()).max(0.));
                    ui.data_mut(|d| d.insert_temp(key, layout));
                });
            ui.data_mut(|d| d.insert_temp(ui_key("document-size"), (out.content_size.y, out.inner_rect.height())));
        });
    ui.data_mut(|d| {
        d.remove::<PathBuf>(ui_key("document-base"));
        d.remove_temp::<PathBuf>(ui_key("document-target"))
    })
}

#[derive(Default)]
struct Graph<'a> {
    nodes: Vec<(&'a str, &'a str, bool)>,
    edges: Vec<(usize, usize, &'a str, bool)>,
}
impl<'a> Graph<'a> {
    fn node(&mut self, s: &'a str) -> Option<usize> {
        let s = s.trim();
        let end = s.find(['[', '{']).unwrap_or(s.len());
        let id = &s[..end];
        if id.is_empty() || !id.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return None;
        }
        let shape = &s[end..];
        let decision = shape.starts_with('{');
        let label = if shape.is_empty() {
            id
        } else {
            shape
                .strip_prefix(if decision { '{' } else { '[' })?
                .strip_suffix(if decision { '}' } else { ']' })?
                .trim_matches('"')
        };
        let i = self
            .nodes
            .iter()
            .position(|n| n.0 == id)
            .unwrap_or(self.nodes.len());
        if i == self.nodes.len() {
            self.nodes.push((id, label, decision))
        } else if !shape.is_empty() {
            self.nodes[i] = (id, label, decision)
        }
        Some(i)
    }
    fn parse(text: &'a str) -> Option<Self> {
        let mut lines = text
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with("%%"));
        if !matches!(
            lines.next()?,
            "graph TD" | "flowchart TD" | "graph TB" | "flowchart TB"
        ) {
            return None;
        }
        let mut g = Self::default();
        for line in lines {
            let dotted = line.contains("-.->");
            let (a, b) = line.split_once(if dotted { "-.->" } else { "-->" })?;
            let (label, b) = if let Some(t) = b.trim().strip_prefix('|') {
                t.split_once('|')?
            } else {
                ("", b)
            };
            let a = g.node(a)?;
            let b = g.node(b.trim_end_matches(';'))?;
            if g.nodes.len() > 128 || g.edges.len() > 256 {
                return None;
            }
            g.edges.push((a, b, label, dotted));
        }
        (!g.edges.is_empty()).then_some(g)
    }
    // DFS finishing order keeps feedback edges out of the longest-path ranking.
    fn ranks(&self) -> Vec<usize> {
        fn visit(g: &Graph<'_>, i: usize, seen: &mut [bool], order: &mut Vec<usize>) {
            if std::mem::replace(&mut seen[i], true) {
                return;
            }
            for &(a, b, ..) in &g.edges {
                if a == i {
                    visit(g, b, seen, order)
                }
            }
            order.push(i);
        }
        let mut order = vec![];
        let mut seen = vec![false; self.nodes.len()];
        for i in 0..seen.len() {
            visit(self, i, &mut seen, &mut order)
        }
        let mut rank = vec![0; seen.len()];
        for i in order.into_iter().rev() {
            seen[i] = false;
            for &(a, b, ..) in &self.edges {
                if a == i && seen[b] {
                    rank[b] = rank[b].max(rank[a] + 1)
                }
            }
        }
        rank
    }
}
fn flow(ui: &mut Ui, text: &str) -> bool {
    let Some(g) = Graph::parse(text) else {
        return false;
    };
    let ranks = g.ranks();
    let mut counts = vec![0; ranks.len()];
    let slots: Vec<_> = ranks
        .iter()
        .map(|&r| {
            counts[r] += 1;
            counts[r] - 1
        })
        .collect();
    let blue = Color32::from_rgb(0, 91, 175);
    let border = Stroke::new(1., Color32::from_rgb(198, 217, 234));
    let wire = Stroke::new(1., Color32::from_gray(151));
    let labels: Vec<_> = g
        .nodes
        .iter()
        .map(|n| {
            ui.painter()
                .layout(n.1.to_owned(), bold_font(13.), blue, 192.)
        })
        .collect();
    let h = labels.iter().map(|l| l.size().y + 22.).fold(54., f32::max);
    let pitch = h + 80.;
    let columns = *counts.iter().max().unwrap() as f32;
    let width = columns * 260. + 180.;
    let height = (1 + *ranks.iter().max().unwrap()) as f32 * pitch;
    ScrollArea::horizontal()
        .id_salt(ui.next_auto_id())
        .show(ui, |ui| {
            let (area, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
            let p = ui.painter();
            let boxes: Vec<_> = ranks
                .iter()
                .enumerate()
                .map(|(i, &r)| {
                    let x = 90. + 130. * (columns - counts[r] as f32) + 260. * slots[i] as f32;
                    Rect::from_center_size(
                        area.min + vec2(x, 10. + h / 2. + r as f32 * pitch),
                        vec2((labels[i].size().x + 36.).max(132.), h),
                    )
                })
                .collect();
            let mut tags = vec![];
            for (k, &(a, b, label, dotted)) in g.edges.iter().enumerate() {
                let start = boxes[a].center_bottom();
                let end = boxes[b].center_top();
                let mid = start.y + 40.;
                let (points, at) = if ranks[b] == ranks[a] + 1 {
                    let x = end.x + (start.x - end.x) * 0.2;
                    (
                        vec![start, pos2(start.x, mid), pos2(end.x, mid), end],
                        pos2(x, mid),
                    )
                } else {
                    let left = boxes[b].center().x < area.center().x || ranks[b] <= ranks[a];
                    let pad = 16. + (k % 6) as f32 * 10.;
                    let x = if left {
                        area.left() + pad
                    } else {
                        area.right() - pad
                    };
                    let tip = if left {
                        boxes[b].left_center()
                    } else {
                        boxes[b].right_center()
                    };
                    (
                        vec![start, pos2(start.x, mid), pos2(x, mid), pos2(x, tip.y), tip],
                        pos2((start.x + x) / 2., mid),
                    )
                };
                let tip = *points.last().unwrap();
                let v = (tip - points[points.len() - 2]).normalized();
                if dotted {
                    p.extend(Shape::dashed_line(&points, wire, 4., 4.));
                } else {
                    p.add(Shape::line(points, wire));
                }
                p.arrow(tip - v * 18., v * 18., wire);
                if !label.is_empty() {
                    tags.push((at, label))
                }
            }
            for (i, r) in boxes.iter().enumerate() {
                let decision = g.nodes[i].2;
                p.rect_filled(
                    *r,
                    14,
                    if decision {
                        Color32::from_rgb(245, 250, 255)
                    } else {
                        Color32::from_rgb(228, 243, 255)
                    },
                );
                p.rect_stroke(*r, 14, border, StrokeKind::Inside);
                p.galley(r.center() - labels[i].size() / 2., labels[i].clone(), blue);
            }
            for (at, label) in tags {
                let l = p.layout_no_wrap(label.to_owned(), bold_font(12.), blue);
                let rect = Rect::from_center_size(at, l.size() + vec2(18., 8.));
                p.rect_filled(rect, 12, Color32::from_rgb(245, 250, 255));
                p.rect_stroke(rect, 12, border, StrokeKind::Inside);
                p.galley(at - l.size() / 2., l, blue);
            }
        });
    true
}

#[test]
fn flow_branches_and_feedback() {
    let g = Graph::parse(
        "flowchart TD\nA[\"启动\"] --> B{\"登录？\"}\nB -->|是| C\nB -.->|否| D\nD --> B",
    )
    .unwrap();
    assert_eq!(g.ranks(), vec![0, 1, 2, 2]);
    assert_eq!(g.nodes[1], ("B", "登录？", true));
    assert_eq!(g.edges[2], (1, 3, "否", true));
    assert!(Graph::parse("flowchart LR\nA --> B").is_none());
}

#[test]
fn markdown_document_layout() {
    let fallback = "# 示例\n\n| ID | 条件 | 结果 |\n|---|---|---|\n| R01 | 选择 | 完成 |\n\n```mermaid\nflowchart TD\nA[\"启动 / 重启 App\"] --> B{\"登录状态？\"}\n```";
    let text = std::env::var("V9_TEST_MARKDOWN")
        .map(|path| std::fs::read_to_string(path).unwrap())
        .unwrap_or_else(|_| fallback.to_owned());
    let ctx = Context::default();
    crate::ui::install_fonts(&ctx);
    for width in [640., 1440.] {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 3600.))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            CentralPanel::default().show(ui, |ui| {
                show(ui, Path::new("example.md"), &text);
            });
        });
        output.textures_delta.clear();
        let runs: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect();
        assert!(runs.contains(&"R01"), "{runs:?}");
        assert!(runs.contains(&"登录状态？"), "{runs:?}");
        assert!(
            !runs
                .iter()
                .any(|s| s.contains("flowchart TD") || s.contains("|---|"))
        );
    }
}

#[test]
fn preview_preserves_window_theme() {
    let ctx = Context::default();
    for (theme, preview) in [
        ("dark", true),
        ("dark", false),
        ("light", true),
        ("dark", false),
    ] {
        crate::ui::apply_theme(&ctx, theme);
        let mut out = ctx.run_ui(RawInput::default(), |ui| {
            CentralPanel::default().show(ui, |ui| {
                if preview {
                    show(ui, Path::new("theme.md"), "# Preview");
                }
                assert_eq!(ui.visuals().dark_mode, theme == "dark");
            });
        });
        out.textures_delta.clear();
        assert_eq!(ctx.global_style().visuals.dark_mode, theme == "dark");
        assert!(ctx.style_of(Theme::Dark).visuals.dark_mode);
        assert!(!ctx.style_of(Theme::Light).visuals.dark_mode);
    }
}

#[test]
fn long_document_viewport() {
    let ctx = Context::default();
    crate::ui::install_fonts(&ctx);
    let text: String = (0..1000).map(|i| format!("## Section {i}\n\n- **项目** {i} [link](readme.md)\n\n|Key|Value|\n|---|---|\n|{i}|内容|\n\n")).collect();
    for frame in 0..5 {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900., 720.))),
            ..Default::default()
        };
        let start = std::time::Instant::now();
        let mut output = ctx.run_ui(input, |ui| {
            CentralPanel::default().show(ui, |ui| {
                let path = Path::new("long.md");
                let mut area = ScrollArea::vertical();
                if frame == 3 {
                    let layout = DocumentLayout::new(&cached_blocks(&text), ui.scope_id());
                    area = area.vertical_scroll_offset(layout.offsets.last().unwrap() - 600.);
                }
                show_in_area(ui, path, &text, area);
            });
        });
        output.textures_delta.clear();
        eprintln!(
            "markdown frame {:?}, {} shapes",
            start.elapsed(),
            output.shapes.len()
        );
        assert!(
            output.shapes.len() < 200,
            "offscreen rows should be skipped"
        );
        if frame != 3 {
            let expected = if frame < 3 {
                "Section 0"
            } else {
                "Section 999"
            };
            assert!(
                output
                    .shapes
                    .iter()
                    .any(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text() == expected))
            );
        }
    }
}

#[test]
fn preview_is_as_tall_as_its_rows() {
    let ctx = Context::default();
    crate::ui::install_fonts(&ctx);
    let text: String = (0..60).map(|i| format!("## Section {i}\n\npara {i} text\n\n```rust\nfn a() {{}}\n```\n\n- item {i}\n- item b\n\n")).collect();
    let (mut size, mut total) = ((0.0, 0.0), 0.0);
    for frame in 0..6 {
        let input = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900., 720.))), ..Default::default() };
        let mut output = ctx.run_ui(input, |ui| {
            CentralPanel::default().show(ui, |ui| {
                let mut area = ScrollArea::vertical();
                if frame >= 2 {
                    area = area.vertical_scroll_offset(8000.);
                }
                show_in_area(ui, Path::new("p.md"), &text, area);
                size = ui.data(|d| d.get_temp::<(f32, f32)>(ui_key("document-size"))).unwrap_or_default();
                total = *DocumentLayout::new(&cached_blocks(&text), ui.scope_id()).offsets.last().unwrap();
            });
        });
        output.textures_delta.clear();
    }
    assert!(size.0 <= total + 1.0, "content {} is taller than the document {}", size.0, total);
}
