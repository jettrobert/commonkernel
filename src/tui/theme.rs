//! Colors. Kept in one place so snapshot diffs that change a color are easy to trace.

use ratatui::style::Color;

use crate::event::Layer;

pub const DIM: Color = Color::Rgb(139, 148, 158);
pub const TEXT: Color = Color::Rgb(201, 209, 217);
pub const AMBER: Color = Color::Rgb(227, 179, 65);
pub const RED: Color = Color::Rgb(255, 123, 114);
pub const PURPLE: Color = Color::Rgb(210, 168, 255);
pub const GREEN: Color = Color::Rgb(126, 231, 135);
pub const BLUE: Color = Color::Rgb(121, 192, 255);
pub const TEAL: Color = Color::Rgb(86, 212, 221);
pub const BORDER: Color = Color::Rgb(48, 54, 61);
/// The model's thinking: muted violet, set apart from the answer text.
pub const THINK: Color = Color::Rgb(176, 156, 214);
/// Background of the selected row.
pub const SEL: Color = Color::Rgb(31, 42, 68);

/// Color for a stored layer name. Takes the string (not `Layer`) because undecodable rows
/// only have the stored column.
pub fn layer_color(layer: &str) -> Color {
    match layer {
        l if l == Layer::Os.as_str() => BLUE,
        l if l == Layer::Net.as_str() => PURPLE,
        l if l == Layer::Model.as_str() => AMBER,
        l if l == Layer::Loop.as_str() => GREEN,
        l if l == Layer::Env.as_str() => TEAL,
        l if l == Layer::Surface.as_str() => TEXT,
        _ => RED,
    }
}
