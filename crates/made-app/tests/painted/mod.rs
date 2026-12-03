//! Reads what a frame painted.

use eframe::egui;

/// Every painted text, one per line.
pub fn output_text(output: &egui::FullOutput) -> String {
    fn visit(shape: &egui::Shape, text: &mut String) {
        match shape {
            egui::Shape::Text(text_shape) => {
                text.push_str(&text_shape.galley.job.text);
                text.push('\n');
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, text);
                }
            }
            _ => {}
        }
    }
    let mut text = String::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut text);
    }
    text
}

/// One painted text with where and how it was painted.
#[allow(dead_code)] // shared by several test binaries; each uses a part
#[derive(Debug, Clone)]
pub struct PaintedText {
    pub text: String,
    /// The galley's rectangle in screen coordinates.
    pub rect: egui::Rect,
    /// The color of the first section.
    pub color: egui::Color32,
    /// The color of every section, in order.
    pub colors: Vec<egui::Color32>,
    /// How many rows the galley laid out.
    pub rows: usize,
    /// The text as laid out: what is shown, with the ellipsis of a clipped one.
    pub shown: String,
}

/// Every painted text with its rectangle and color.
#[allow(dead_code)] // shared by several test binaries; each uses a part
pub fn texts(output: &egui::FullOutput) -> Vec<PaintedText> {
    fn visit(shape: &egui::Shape, found: &mut Vec<PaintedText>) {
        match shape {
            egui::Shape::Text(text) => found.push(PaintedText {
                text: text.galley.job.text.clone(),
                rect: egui::Rect::from_min_size(text.pos, text.galley.size()),
                color: text
                    .galley
                    .job
                    .sections
                    .first()
                    .map(|section| section.format.color)
                    .unwrap_or(egui::Color32::PLACEHOLDER),
                colors: text
                    .galley
                    .job
                    .sections
                    .iter()
                    .map(|section| section.format.color)
                    .collect(),
                rows: text.galley.rows.len(),
                shown: text
                    .galley
                    .rows
                    .iter()
                    .flat_map(|row| row.glyphs.iter().map(|glyph| glyph.chr))
                    .collect(),
            }),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, found)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut found);
    }
    found
}

/// Every painted rectangle.
#[allow(dead_code)] // shared by several test binaries; each uses a part
pub fn rects(output: &egui::FullOutput) -> Vec<egui::epaint::RectShape> {
    fn visit(shape: &egui::Shape, found: &mut Vec<egui::epaint::RectShape>) {
        match shape {
            egui::Shape::Rect(rect) => found.push(rect.clone()),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, found)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut found);
    }
    found
}

/// Every painted filled polygon: its points and its fill.
#[allow(dead_code)] // shared by several test binaries; each uses a part
pub fn polygons(output: &egui::FullOutput) -> Vec<(Vec<egui::Pos2>, egui::Color32)> {
    fn visit(shape: &egui::Shape, found: &mut Vec<(Vec<egui::Pos2>, egui::Color32)>) {
        match shape {
            egui::Shape::Path(path) if path.fill != egui::Color32::TRANSPARENT => {
                found.push((path.points.clone(), path.fill));
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, found)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut found);
    }
    found
}

/// Every painted circle: its center, radius and stroke color.
#[allow(dead_code)] // shared by several test binaries; each uses a part
pub fn circles(output: &egui::FullOutput) -> Vec<(egui::Pos2, f32, egui::Color32)> {
    fn visit(shape: &egui::Shape, found: &mut Vec<(egui::Pos2, f32, egui::Color32)>) {
        match shape {
            egui::Shape::Circle(circle) => {
                found.push((circle.center, circle.radius, circle.stroke.color));
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, found)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut found);
    }
    found
}

/// Every painted open line: its points and its stroke color.
#[allow(dead_code)] // shared by several test binaries; each uses a part
pub fn lines(output: &egui::FullOutput) -> Vec<(Vec<egui::Pos2>, egui::Color32)> {
    fn visit(shape: &egui::Shape, found: &mut Vec<(Vec<egui::Pos2>, egui::Color32)>) {
        match shape {
            egui::Shape::Path(path) if path.stroke.width > 0.0 => {
                found.push((
                    path.points.clone(),
                    match path.stroke.color {
                        egui::epaint::ColorMode::Solid(color) => color,
                        egui::epaint::ColorMode::UV(_) => egui::Color32::PLACEHOLDER,
                    },
                ));
            }
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| visit(shape, found)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, &mut found);
    }
    found
}
