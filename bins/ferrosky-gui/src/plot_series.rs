// SPDX-License-Identifier: MPL-2.0
// Copyright (c) 2026 Christian Wöhrle and the Ferrosky contributors

//! The visual identities of our chart series, including monochrome Night.

use crate::theme::Theme;
use eframe::egui::Color32;
use egui_plot::{Line, LineStyle, MarkerShape, PlotUi, Points};

/// A theme colour paired with redundant, non-colour encodings.
#[derive(Clone, Copy)]
pub(crate) struct SeriesStyle {
    pub(crate) color: Color32,
    pub(crate) line: LineStyle,
    pub(crate) marker: MarkerShape,
}

impl SeriesStyle {
    /// The chart's series colours, line patterns and marker shapes.
    pub(crate) fn new(theme: Theme, index: usize) -> Self {
        let index = index % 4;
        let tokens = theme.tokens();
        let [first, second, third] = tokens.color.chart;
        Self {
            color: [first, second, third, tokens.color.warning][index],
            line: [
                LineStyle::Solid,
                LineStyle::Dashed { length: 8.0 },
                LineStyle::Dotted { spacing: 4.0 },
                LineStyle::Dashed { length: 3.0 },
            ][index],
            marker: [
                MarkerShape::Circle,
                MarkerShape::Diamond,
                MarkerShape::Square,
                MarkerShape::Up,
            ][index],
        }
    }
}

/// Plot a named trace and its points as a single legend entry.
pub(crate) fn add_series(
    plot: &mut PlotUi<'_>,
    name: &str,
    points: Vec<[f64; 2]>,
    style: SeriesStyle,
) {
    if points.is_empty() {
        return;
    }
    let (line, markers) = plot_items(name, points, style);
    plot.line(line);
    plot.points(markers);
}

fn plot_items(
    name: &str,
    points: Vec<[f64; 2]>,
    style: SeriesStyle,
) -> (Line<'static>, Points<'static>) {
    (
        Line::new(name, points.clone())
            .color(style.color)
            .style(style.line),
        Points::new(name, points)
            .color(style.color)
            .shape(style.marker)
            .radius(2.5_f32),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_plot::{PlotBounds, PlotItem, PlotTransform};

    #[test]
    fn plotted_traces_and_markers_are_distinguishable_even_without_color() {
        let _harness = egui_kittest::Harness::new_ui(|ui| {
            let transform = PlotTransform::new(
                ui.max_rect(),
                PlotBounds::from_min_max([0.0, 0.0], [1.0, 1.0]),
                [false, false],
            );
            let mut lines = Vec::new();
            let mut markers = Vec::new();
            for index in 0..4 {
                let mut style = SeriesStyle::new(Theme::Night, index);
                style.color = Color32::RED;
                let (line, points) = plot_items("test", vec![[0.1, 0.3], [0.9, 0.7]], style);
                for (item, previous) in [
                    (&line as &dyn PlotItem, &mut lines),
                    (&points as &dyn PlotItem, &mut markers),
                ] {
                    assert_eq!(item.color(), style.color);
                    let mut shapes = Vec::new();
                    item.shapes(ui, &transform, &mut shapes);
                    assert_ne!(shapes, [] as [eframe::egui::Shape; 0]);
                    assert!(!previous.contains(&shapes));
                    previous.push(shapes);
                }
            }
        });
    }

    #[test]
    fn plot_series_have_distinct_encodings_in_each_theme() {
        for theme in [Theme::Day, Theme::Dark, Theme::Night] {
            let series = [0, 1, 2, 3].map(|index| SeriesStyle::new(theme, index));
            for (index, style) in series.iter().enumerate() {
                for other in &series[..index] {
                    if theme != Theme::Night || index < 3 {
                        assert_ne!(style.color, other.color);
                    }
                    assert_ne!(style.line, other.line);
                    assert_ne!(style.marker, other.marker);
                }
                if theme == Theme::Night {
                    assert_eq!((style.color.g(), style.color.b()), (0, 0));
                }
            }
        }
    }
}
