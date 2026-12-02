//! Adaptive answer window (plan E22): the model picks a size class with a `<layout/>` hint,
//! and [`place_window`] puts the window next to the doubt without covering it.
//!
//! Pure math in logical pixels, so it runs in well under a millisecond and is fully testable.

use crate::context::ScreenRect;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SizeClass {
    S,
    #[default]
    M,
    L,
    Xl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Shape {
    Compact,
    #[default]
    Balanced,
    Wide,
    Tall,
}

/// Size the model asked for. Missing or invalid hints fall back to the default (`m`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LayoutHint {
    pub size: SizeClass,
    pub shape: Shape,
}

impl LayoutHint {
    /// Parse a hint at the start of `text`, e.g. `<layout size="l" shape="wide"/>`.
    /// Returns the hint and the byte length to skip, or `None` if the text does not start with one.
    pub fn parse_prefix(text: &str) -> Option<(Self, usize)> {
        let trimmed = text.trim_start();
        let lead = text.len() - trimmed.len();
        if !trimmed.starts_with("<layout") {
            return None;
        }
        let end = trimmed.find('>')?;
        let tag = &trimmed[..end];
        let attr = |name: &str| -> Option<&str> {
            let key = format!("{name}=\"");
            let start = tag.find(&key)? + key.len();
            let len = tag[start..].find('"')?;
            Some(&tag[start..start + len])
        };
        let size = match attr("size").map(str::to_ascii_lowercase).as_deref() {
            Some("s") => SizeClass::S,
            Some("l") => SizeClass::L,
            Some("xl") => SizeClass::Xl,
            _ => SizeClass::M,
        };
        let shape = match attr("shape").map(str::to_ascii_lowercase).as_deref() {
            Some("compact") => Shape::Compact,
            Some("wide") => Shape::Wide,
            Some("tall") => Shape::Tall,
            _ => Shape::Balanced,
        };
        Some((Self { size, shape }, lead + end + 1))
    }

    /// Initial window size in logical pixels.
    pub fn base_size(self) -> (f32, f32) {
        let (w, h) = match self.size {
            SizeClass::S => (360.0, 200.0),
            SizeClass::M => (480.0, 360.0),
            SizeClass::L => (640.0, 480.0),
            SizeClass::Xl => (820.0, 600.0),
        };
        match self.shape {
            Shape::Compact => (w * 0.85, h * 0.7),
            Shape::Balanced => (w, h),
            Shape::Wide => (w * 1.25, h * 0.85),
            Shape::Tall => (w * 0.9, h * 1.25),
        }
    }
}

/// Logical-pixel rectangle for window placement.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    /// Convert physical screen pixels to logical pixels for a monitor's scale factor.
    pub fn from_physical(r: ScreenRect, scale: f32) -> Self {
        let s = if scale > 0.0 { scale } else { 1.0 };
        Self::new(
            r.x as f32 / s,
            r.y as f32 / s,
            r.width as f32 / s,
            r.height as f32 / s,
        )
    }

    fn right(&self) -> f32 {
        self.x + self.w
    }

    fn bottom(&self) -> f32 {
        self.y + self.h
    }

    fn overlap_area(&self, o: &Self) -> f32 {
        let w = (self.right().min(o.right()) - self.x.max(o.x)).max(0.0);
        let h = (self.bottom().min(o.bottom()) - self.y.max(o.y)).max(0.0);
        w * h
    }
}

/// Which side of the doubt the window ended up on; growth extends away from the doubt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Right,
    Left,
    Below,
    Above,
    /// No doubt rectangle, or no room on any side.
    Center,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub rect: Rect,
    pub side: Side,
}

/// Space kept between the doubt and the window.
pub const GAP: f32 = 12.0;
/// Space kept between the window and the work-area edges.
pub const EDGE_MARGIN: f32 = 8.0;
/// The window never grows past this share of the work area; the body scrolls instead.
pub const MAX_SHARE: f32 = 0.7;
/// Minimum usable answer window.
pub const MIN_SIZE: (f32, f32) = (280.0, 140.0);

/// Clamp a requested size to the work area limits.
pub fn clamp_size(size: (f32, f32), work: Rect) -> (f32, f32) {
    let max_w = (work.w * MAX_SHARE).max(MIN_SIZE.0);
    let max_h = (work.h * MAX_SHARE).max(MIN_SIZE.1);
    (
        size.0.clamp(MIN_SIZE.0, max_w),
        size.1.clamp(MIN_SIZE.1, max_h),
    )
}

/// Place a window of `size` next to `doubt` inside `work` (the monitor's work area, which
/// already excludes the taskbar or dock). Tries right, left, below, then above, preferring the
/// side with the most free space; falls back to the spot that covers the least of the doubt.
pub fn place_window(doubt: Option<Rect>, size: (f32, f32), work: Rect) -> Placement {
    let (w, h) = clamp_size(size, work);
    let min_x = work.x + EDGE_MARGIN;
    let min_y = work.y + EDGE_MARGIN;
    let max_x = (work.right() - EDGE_MARGIN - w).max(min_x);
    let max_y = (work.bottom() - EDGE_MARGIN - h).max(min_y);

    let Some(d) = doubt else {
        let x = (work.x + (work.w - w) / 2.0).clamp(min_x, max_x);
        let y = (work.y + (work.h - h) / 3.0).clamp(min_y, max_y);
        return Placement {
            rect: Rect::new(x, y, w, h),
            side: Side::Center,
        };
    };

    // Free space on each side of the doubt, inside the work area.
    let space_right = work.right() - EDGE_MARGIN - (d.right() + GAP);
    let space_left = (d.x - GAP) - (work.x + EDGE_MARGIN);
    let space_below = work.bottom() - EDGE_MARGIN - (d.bottom() + GAP);
    let space_above = (d.y - GAP) - (work.y + EDGE_MARGIN);

    let align_y = d.y.clamp(min_y, max_y);
    let align_x = d.x.clamp(min_x, max_x);
    let mut candidates = [
        (
            Side::Right,
            space_right,
            w,
            Rect::new(d.right() + GAP, align_y, w, h),
        ),
        (
            Side::Left,
            space_left,
            w,
            Rect::new(d.x - GAP - w, align_y, w, h),
        ),
        (
            Side::Below,
            space_below,
            h,
            Rect::new(align_x, d.bottom() + GAP, w, h),
        ),
        (
            Side::Above,
            space_above,
            h,
            Rect::new(align_x, d.y - GAP - h, w, h),
        ),
    ];
    // Most free space first; ties keep the right/left/below/above order (sort is stable).
    candidates.sort_by(|a, b| (b.1 - b.2).total_cmp(&(a.1 - a.2)));

    if let Some((side, _, _, rect)) = candidates.iter().find(|c| c.1 >= c.2) {
        return Placement {
            rect: *rect,
            side: *side,
        };
    }

    // Nothing fits cleanly: clamp every candidate into the work area and keep the one that
    // covers the least of the doubt.
    let mut best = None;
    for (side, _, _, rect) in candidates {
        let clamped = Rect::new(rect.x.clamp(min_x, max_x), rect.y.clamp(min_y, max_y), w, h);
        let cover = clamped.overlap_area(&d);
        if best.as_ref().is_none_or(|(c, _)| cover < *c) {
            best = Some((
                cover,
                Placement {
                    rect: clamped,
                    side,
                },
            ));
        }
    }
    best.map(|(_, p)| p).unwrap_or(Placement {
        rect: Rect::new(min_x, min_y, w, h),
        side: Side::Center,
    })
}

/// Grow the window to `new_size` while streaming. It never shrinks, extends away from the doubt,
/// and stays inside the work area.
pub fn grow_window(current: Placement, new_size: (f32, f32), work: Rect) -> Placement {
    let (tw, th) = clamp_size(new_size, work);
    let w = tw.max(current.rect.w);
    let h = th.max(current.rect.h);
    let r = current.rect;
    let (mut x, mut y) = (r.x, r.y);
    match current.side {
        Side::Left => x = r.right() - w,
        Side::Above => y = r.bottom() - h,
        Side::Right | Side::Below | Side::Center => {}
    }
    let max_x = (work.right() - EDGE_MARGIN - w).max(work.x + EDGE_MARGIN);
    let max_y = (work.bottom() - EDGE_MARGIN - h).max(work.y + EDGE_MARGIN);
    x = x.clamp(work.x + EDGE_MARGIN, max_x);
    y = y.clamp(work.y + EDGE_MARGIN, max_y);
    Placement {
        rect: Rect::new(x, y, w, h),
        side: current.side,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: Rect = Rect::new(0.0, 0.0, 1920.0, 1040.0);

    fn inside(r: &Rect, work: &Rect) -> bool {
        r.x >= work.x && r.y >= work.y && r.right() <= work.right() && r.bottom() <= work.bottom()
    }

    #[test]
    fn parses_layout_hint_and_skip_length() {
        let text = "  <layout size=\"l\" shape=\"wide\"/>Hello";
        let (hint, skip) = LayoutHint::parse_prefix(text).unwrap();
        assert_eq!(
            hint,
            LayoutHint {
                size: SizeClass::L,
                shape: Shape::Wide
            }
        );
        assert_eq!(&text[skip..], "Hello");
    }

    #[test]
    fn invalid_hint_values_fall_back_to_medium() {
        let (hint, _) = LayoutHint::parse_prefix("<layout size=\"huge\"/>").unwrap();
        assert_eq!(hint, LayoutHint::default());
        assert!(LayoutHint::parse_prefix("Answer first").is_none());
        assert!(LayoutHint::parse_prefix("<layout size=\"s\"").is_none());
    }

    #[test]
    fn small_answer_is_smaller_than_table_answer() {
        let small = LayoutHint {
            size: SizeClass::S,
            shape: Shape::Compact,
        }
        .base_size();
        let table = LayoutHint {
            size: SizeClass::L,
            shape: Shape::Wide,
        }
        .base_size();
        assert!(small.0 < table.0 && small.1 < table.1);
    }

    #[test]
    fn prefers_right_of_doubt_when_room() {
        let doubt = Rect::new(200.0, 300.0, 300.0, 40.0);
        let p = place_window(Some(doubt), (480.0, 360.0), WORK);
        assert_eq!(p.side, Side::Right);
        assert_eq!(p.rect.x, doubt.right() + GAP);
        assert_eq!(p.rect.overlap_area(&doubt), 0.0);
    }

    #[test]
    fn uses_left_near_right_edge() {
        let doubt = Rect::new(1500.0, 300.0, 380.0, 40.0);
        let p = place_window(Some(doubt), (480.0, 360.0), WORK);
        assert_eq!(p.side, Side::Left);
        assert_eq!(p.rect.overlap_area(&doubt), 0.0);
        assert!(inside(&p.rect, &WORK));
    }

    #[test]
    fn uses_below_for_wide_doubt_at_top() {
        let doubt = Rect::new(40.0, 40.0, 1840.0, 60.0);
        let p = place_window(Some(doubt), (480.0, 360.0), WORK);
        assert_eq!(p.side, Side::Below);
        assert_eq!(p.rect.overlap_area(&doubt), 0.0);
    }

    #[test]
    fn uses_above_for_wide_doubt_at_bottom() {
        let doubt = Rect::new(40.0, 900.0, 1840.0, 100.0);
        let p = place_window(Some(doubt), (480.0, 360.0), WORK);
        assert_eq!(p.side, Side::Above);
        assert_eq!(p.rect.overlap_area(&doubt), 0.0);
        assert!(inside(&p.rect, &WORK));
    }

    #[test]
    fn huge_doubt_gets_least_coverage_inside_work_area() {
        let doubt = Rect::new(20.0, 20.0, 1880.0, 1000.0);
        let p = place_window(Some(doubt), (480.0, 360.0), WORK);
        assert!(inside(&p.rect, &WORK));
        assert!(p.rect.overlap_area(&doubt) <= 480.0 * 360.0);
    }

    #[test]
    fn no_doubt_centers_window() {
        let p = place_window(None, (480.0, 360.0), WORK);
        assert_eq!(p.side, Side::Center);
        assert!((p.rect.x - 720.0).abs() < 0.01);
    }

    #[test]
    fn second_monitor_with_offset_stays_on_that_monitor() {
        let work = Rect::new(1920.0, 0.0, 1280.0, 760.0);
        let doubt = Rect::new(2000.0, 100.0, 200.0, 30.0);
        let p = place_window(Some(doubt), (640.0, 480.0), work);
        assert!(inside(&p.rect, &work));
        assert_eq!(p.rect.overlap_area(&doubt), 0.0);
    }

    #[test]
    fn mixed_dpi_physical_rect_converts_to_logical() {
        let r = Rect::from_physical(ScreenRect::new(300, 150, 600, 90), 1.5);
        assert_eq!(r, Rect::new(200.0, 100.0, 400.0, 60.0));
    }

    #[test]
    fn size_is_capped_at_seventy_percent_of_work_area() {
        let (w, h) = clamp_size((5000.0, 5000.0), WORK);
        assert!((w - 1920.0 * MAX_SHARE).abs() < 0.01);
        assert!((h - 1040.0 * MAX_SHARE).abs() < 0.01);
    }

    #[test]
    fn grow_never_shrinks_and_extends_away_from_doubt() {
        let doubt = Rect::new(1500.0, 300.0, 380.0, 40.0);
        let p = place_window(Some(doubt), (360.0, 200.0), WORK);
        assert_eq!(p.side, Side::Left);
        let right_edge = p.rect.right();
        let grown = grow_window(p, (640.0, 480.0), WORK);
        assert!((grown.rect.right() - right_edge).abs() < 0.01);
        assert_eq!(grown.rect.overlap_area(&doubt), 0.0);
        let same = grow_window(grown, (100.0, 100.0), WORK);
        assert_eq!(same.rect, grown.rect);
    }

    #[test]
    fn placement_is_fast() {
        let start = std::time::Instant::now();
        for i in 0..10_000 {
            let doubt = Rect::new((i % 1800) as f32, (i % 1000) as f32, 120.0, 30.0);
            std::hint::black_box(place_window(Some(doubt), (480.0, 360.0), WORK));
        }
        // 10k placements well under 50 ms even in debug builds.
        assert!(start.elapsed() < std::time::Duration::from_millis(50));
    }
}
