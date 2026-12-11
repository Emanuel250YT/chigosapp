//! Where a PDF's pages go on screen and how big they are rendered: pages stacked top to bottom
//! and centered, zoom kept around the pointer, render scales in steps, and pages cut in tiles no
//! bigger than a texture. Sizes are in device-independent pixels (1/96 inch, as Windows reports
//! them) at 100 %. Pure logic, unit-tested.

use std::ops::Range;

use egui::{Rect, Vec2, pos2, vec2};

/// Space around and between pages, at 100 %.
pub const GAP: f32 = 14.0;
pub const ZOOM_MIN: f32 = 0.25;
pub const ZOOM_MAX: f32 = 5.0;
/// Render scales go in steps of a sixth of a doubling (about 12 %): small zoom changes reuse the
/// pages already rendered.
const STEPS_PER_DOUBLING: f32 = 6.0;

/// Page sizes and their stacked positions.
pub struct Pages {
    sizes: Vec<Vec2>,
    /// Each page's top, with `GAP` above it.
    tops: Vec<f32>,
    /// The widest page plus a gap on each side.
    width: f32,
    /// All pages with the gaps between and around them.
    height: f32,
}

impl Pages {
    pub fn new(sizes: Vec<Vec2>) -> Self {
        let mut tops = Vec::with_capacity(sizes.len());
        let mut y = GAP;
        let mut widest: f32 = 0.0;
        for size in &sizes {
            tops.push(y);
            y += size.y + GAP;
            widest = widest.max(size.x);
        }
        Self {
            sizes,
            tops,
            width: widest + 2.0 * GAP,
            height: y,
        }
    }

    pub fn len(&self) -> usize {
        self.sizes.len()
    }

    pub fn size(&self, page: usize) -> Vec2 {
        self.sizes[page]
    }

    /// Everything at `zoom`, in points.
    pub fn content_size(&self, zoom: f32) -> Vec2 {
        vec2(self.width, self.height) * zoom
    }

    /// Where `page` is at `zoom`, relative to the content's top left; pages are centered in a
    /// view `view_width` wide when the content is narrower.
    pub fn page_rect(&self, page: usize, zoom: f32, view_width: f32) -> Rect {
        let size = self.sizes[page] * zoom;
        let width = (self.width * zoom).max(view_width);
        let left = (width - size.x) / 2.0;
        Rect::from_min_size(pos2(left, self.tops[page] * zoom), size)
    }

    /// The pages that reach into `top..bottom` (content points at `zoom`).
    pub fn visible(&self, top: f32, bottom: f32, zoom: f32) -> Range<usize> {
        let first = self
            .tops
            .iter()
            .zip(&self.sizes)
            .position(|(t, s)| (t + s.y) * zoom >= top)
            .unwrap_or(self.len());
        let end = self.tops.partition_point(|t| t * zoom <= bottom);
        first..end.max(first)
    }

    /// The page at height `y` (content points at `zoom`): the one there, or the next one when
    /// `y` falls in a gap. Never past the last page.
    pub fn page_at(&self, y: f32, zoom: f32) -> usize {
        let y = y / zoom;
        let after = self.tops.partition_point(|t| *t <= y);
        if after == 0 {
            return 0;
        }
        let page = after - 1;
        if y > self.tops[page] + self.sizes[page].y && page + 1 < self.len() {
            page + 1
        } else {
            page
        }
    }

    /// The zoom at which the widest page and its gaps fill `view_width`.
    pub fn fit_width(&self, view_width: f32) -> f32 {
        if self.width <= 0.0 {
            return 1.0;
        }
        (view_width / self.width).clamp(ZOOM_MIN, ZOOM_MAX)
    }
}

/// The scroll offset that keeps the content under `anchor` (a point in the view, from its top
/// left) in place when the zoom goes from `old` to `new`.
pub fn zoom_around(offset: Vec2, anchor: Vec2, old: f32, new: f32) -> Vec2 {
    let ratio = new / old;
    let kept = (offset + anchor) * ratio - anchor;
    vec2(kept.x.max(0.0), kept.y.max(0.0))
}

/// The render step for `pixels_per_unit` device pixels per page unit, rounded up so pages are
/// never stretched.
pub fn scale_step(pixels_per_unit: f32) -> i32 {
    (pixels_per_unit.clamp(0.05, 40.0).log2() * STEPS_PER_DOUBLING - 1e-3).ceil() as i32
}

/// Device pixels per page unit at render step `step`.
pub fn step_scale(step: i32) -> f32 {
    (step as f32 / STEPS_PER_DOUBLING).exp2()
}

/// A page's size in device pixels at `scale`.
pub fn page_pixels(size: Vec2, scale: f32) -> [u32; 2] {
    [
        (size.x * scale).ceil().max(1.0) as u32,
        (size.y * scale).ceil().max(1.0) as u32,
    ]
}

/// Columns and rows of tiles at most `tile` pixels across that cover `pixels`.
pub fn tile_grid(pixels: [u32; 2], tile: u32) -> [u32; 2] {
    [pixels[0].div_ceil(tile), pixels[1].div_ceil(tile)]
}

/// The pixels of tile `index` (column, row): left, top, right, bottom.
pub fn tile_pixels(pixels: [u32; 2], tile: u32, index: [u32; 2]) -> [u32; 4] {
    let left = index[0] * tile;
    let top = index[1] * tile;
    [
        left,
        top,
        (left + tile).min(pixels[0]),
        (top + tile).min(pixels[1]),
    ]
}

/// The tiles of a page of `pixels` that reach into `visible` (a rectangle in the page's own
/// device pixels).
pub fn tiles_in(pixels: [u32; 2], tile: u32, visible: Rect) -> Vec<[u32; 2]> {
    let [columns, rows] = tile_grid(pixels, tile);
    let span = |from: f32, to: f32, count: u32| {
        let first = (from.max(0.0) / tile as f32).floor() as u32;
        let last = ((to.max(0.0) / tile as f32).ceil() as u32).min(count);
        first.min(count)..last
    };
    let mut tiles = Vec::new();
    for row in span(visible.top(), visible.bottom(), rows) {
        for column in span(visible.left(), visible.right(), columns) {
            tiles.push([column, row]);
        }
    }
    tiles
}

#[cfg(test)]
mod tests {
    use egui::{Rect, pos2, vec2};

    use crate::docview::pages::{
        GAP, Pages, page_pixels, scale_step, step_scale, tile_grid, tile_pixels, tiles_in,
        zoom_around,
    };

    /// Three US Letter pages and a landscape one.
    fn pages() -> Pages {
        Pages::new(vec![
            vec2(816.0, 1056.0),
            vec2(816.0, 1056.0),
            vec2(1056.0, 816.0),
            vec2(816.0, 1056.0),
        ])
    }

    #[test]
    fn stacked_and_centered() {
        let pages = pages();
        let size = pages.content_size(1.0);
        assert_eq!(size.x, 1056.0 + 2.0 * GAP);
        assert_eq!(size.y, 1056.0 * 3.0 + 816.0 + 5.0 * GAP);
        // Narrower pages sit in the middle; a wide view centers everything.
        let first = pages.page_rect(0, 1.0, 0.0);
        assert_eq!(first.left(), (size.x - 816.0) / 2.0);
        assert_eq!(first.top(), GAP);
        let wide = pages.page_rect(2, 0.5, 2000.0);
        assert_eq!(wide.center().x, 1000.0);
        assert_eq!(wide.width(), 528.0);
        assert_eq!(
            pages.page_rect(1, 2.0, 0.0).top(),
            (GAP * 2.0 + 1056.0) * 2.0
        );
    }

    #[test]
    fn visible_pages_and_current_page() {
        let pages = pages();
        assert_eq!(pages.visible(0.0, 500.0, 1.0), 0..1);
        // The gap between the first two pages, and a bit of the second.
        assert_eq!(pages.visible(1000.0, 1100.0, 1.0), 0..2);
        assert_eq!(pages.visible(0.0, 1e6, 1.0), 0..4);
        assert_eq!(pages.visible(1e6, 2e6, 1.0), 4..4);
        assert_eq!(pages.visible(1400.0, 1500.0, 0.5), 2..4);
        assert_eq!(pages.page_at(0.0, 1.0), 0);
        assert_eq!(pages.page_at(500.0, 1.0), 0);
        // In the gap below page 1: the next page.
        assert_eq!(pages.page_at(GAP + 1056.0 + 5.0, 1.0), 1);
        assert_eq!(pages.page_at(1100.0 * 2.0, 2.0), 1);
        assert_eq!(pages.page_at(1e7, 1.0), 3);
    }

    #[test]
    fn fit_width_and_zoom_around_the_pointer() {
        let pages = pages();
        let fit = pages.fit_width(1084.0 / 2.0);
        assert!((fit - 0.5).abs() < 1e-6);
        // The point under the pointer stays: (100 + 50) at 1x is 300 at 2x, minus the 50.
        assert_eq!(
            zoom_around(vec2(0.0, 100.0), vec2(10.0, 50.0), 1.0, 2.0),
            vec2(10.0, 250.0)
        );
        assert_eq!(
            zoom_around(vec2(0.0, 0.0), vec2(0.0, 300.0), 2.0, 1.0),
            vec2(0.0, 0.0)
        );
    }

    #[test]
    fn render_steps_never_stretch() {
        for scale in [0.3, 0.5, 1.0, 1.25, 1.5, 2.0, 3.7] {
            let step = scale_step(scale);
            assert!(step_scale(step) >= scale * 0.999, "{scale}");
            assert!(step_scale(step) < scale * 1.13, "{scale}");
        }
        assert_eq!(scale_step(1.0), 0);
        assert_eq!(scale_step(2.0), 6);
        assert_eq!(scale_step(1.01), scale_step(1.1));
        assert_eq!(page_pixels(vec2(816.0, 1056.0), 1.5), [1224, 1584]);
    }

    #[test]
    fn tiles_cover_the_page() {
        assert_eq!(tile_grid([1224, 1584], 2048), [1, 1]);
        assert_eq!(tile_grid([4100, 2048], 2048), [3, 1]);
        assert_eq!(
            tile_pixels([4100, 2048], 2048, [2, 0]),
            [4096, 0, 4100, 2048]
        );
        let visible = Rect::from_min_max(pos2(100.0, 2100.0), pos2(2500.0, 2200.0));
        assert_eq!(tiles_in([4100, 5000], 2048, visible), vec![[0, 1], [1, 1]]);
        let outside = Rect::from_min_max(pos2(-50.0, -50.0), pos2(-1.0, -1.0));
        assert!(tiles_in([100, 100], 2048, outside).is_empty());
    }
}
