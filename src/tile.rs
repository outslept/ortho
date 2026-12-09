//! Pure 2D window tiling geometry, fraction cycling, snap detection, and multi-monitor remapping.

/// Maximum per-edge pixel deviation tolerated when matching an existing window
/// rectangle against a canonical snap target (absorbs 1–2px DWM and DPI rounding).
pub const TOLERANCE: u32 = 2;

/// Number of canonical snap states tracked in [`snap_table`].
const SNAP_COUNT: usize = 20;

/// Percentage of screen width and height covered by [`Action::Almost`].
pub const ALMOST_PERCENT: i32 = 85;

/// Denominator of a percentage.
const PERCENT: i32 = 100;

/// Number of steps in the press cycle of [`Action::Left`] and its siblings.
const CYCLE_LEN: usize = 3;

/// Fractions `(numerator, denominator)` of the press cycle, in cycling order.
const CYCLE_FRACTIONS: [(i32, i32); CYCLE_LEN] = [(1, 2), (2, 3), (1, 3)];

/// Horizontal screen side for fractional and quarter tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HSide {
    Left,
    Right,
}

/// Vertical screen side for fractional and quarter tiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VSide {
    Top,
    Bottom,
}

/// Axis-aligned rectangle in physical screen coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    /// Returns `true` if `self` and `other` match within [`TOLERANCE`] pixels on all 4 components.
    #[must_use]
    pub const fn approx_eq(self, other: Self) -> bool {
        self.x.abs_diff(other.x) <= TOLERANCE
            && self.y.abs_diff(other.y) <= TOLERANCE
            && self.width.abs_diff(other.width) <= TOLERANCE
            && self.height.abs_diff(other.height) <= TOLERANCE
    }

    /// Returns the total Manhattan distance across `(x, y, width, height)` between two rectangles.
    #[must_use]
    pub const fn dist(self, other: Self) -> u32 {
        self.x
            .abs_diff(other.x)
            .saturating_add(self.y.abs_diff(other.y))
            .saturating_add(self.width.abs_diff(other.width))
            .saturating_add(self.height.abs_diff(other.height))
    }

    /// Returns the area of the intersection of `self` and `other`, or `0` if they do not overlap.
    #[must_use]
    pub fn overlap_area(self, other: Self) -> i64 {
        overlap_1d(self.x, self.width, other.x, other.width).saturating_mul(overlap_1d(
            self.y,
            self.height,
            other.y,
            other.height,
        ))
    }
}

/// Window tiling actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Left half, cycling `1/2 -> 2/3 -> 1/3` on repeated presses.
    Left,
    /// Right half, cycling `1/2 -> 2/3 -> 1/3` on repeated presses.
    Right,
    /// Top half, cycling `1/2 -> 2/3 -> 1/3` on repeated presses.
    Top,
    /// Bottom half, cycling `1/2 -> 2/3 -> 1/3` on repeated presses.
    Bottom,
    /// Top-left quarter (`1/2` width by `1/2` height).
    TopLeft,
    /// Top-right quarter (`1/2` width by `1/2` height).
    TopRight,
    /// Bottom-left quarter (`1/2` width by `1/2` height).
    BottomLeft,
    /// Bottom-right quarter (`1/2` width by `1/2` height).
    BottomRight,
    /// Full work area with outer `gap`, toggling to edge-to-edge (`0px` gap) on repeat press.
    Maximize,
    /// Centered `85%` width by `85%` height.
    Almost,
    /// Centers the window preserving its current size, or snaps to the Center `1/3` column
    /// if the window is already centered.
    Center,
}

/// Computes the target [`Rect`] for `action` given the monitor `screen` work area,
/// the window's `current` visible bounds, and the physical `gap` in pixels.
#[must_use]
pub fn apply(action: Action, screen: Rect, current: Rect, gap: i32) -> Rect {
    apply_to(action, screen, Some(current), gap)
}

/// Like [`apply`], for a window whose bounds may not be worth comparing with the tiles.
///
/// With `current == None` nothing counts as matching: the cycling actions take their first
/// step, [`Action::Maximize`] takes the padded area, and [`Action::Center`] fills it.
#[must_use]
pub fn apply_to(action: Action, screen: Rect, current: Option<Rect>, gap: i32) -> Rect {
    let g = gap.max(0);
    let inner = inset(screen, g);
    match action {
        Action::Left => cycle(current, h_cycle(inner, g, HSide::Left)),
        Action::Right => cycle(current, h_cycle(inner, g, HSide::Right)),
        Action::Top => cycle(current, v_cycle(inner, g, VSide::Top)),
        Action::Bottom => cycle(current, v_cycle(inner, g, VSide::Bottom)),
        Action::TopLeft => quarter(inner, g, HSide::Left, VSide::Top),
        Action::TopRight => quarter(inner, g, HSide::Right, VSide::Top),
        Action::BottomLeft => quarter(inner, g, HSide::Left, VSide::Bottom),
        Action::BottomRight => quarter(inner, g, HSide::Right, VSide::Bottom),
        Action::Maximize => {
            let edge_to_edge = current.is_some_and(|c| {
                g > 0
                    && c.approx_eq(inner)
                    && (!c.approx_eq(screen) || c.dist(inner) < c.dist(screen))
            });
            if edge_to_edge { screen } else { inner }
        }
        Action::Almost => almost_maximize(screen, inner),
        Action::Center => {
            let preserved = center_preserve_size(screen, current, inner);
            let col_third = center_third(inner, g);
            let advance =
                current.is_some_and(|c| c.approx_eq(preserved) && !c.approx_eq(col_third));
            if advance { col_third } else { preserved }
        }
    }
}

/// Returns `true` if `current` matches any canonical tiled position on `screen`.
#[must_use]
pub fn is_snapped(screen: Rect, current: Rect, gap: i32) -> bool {
    let g = gap.max(0);
    snap_table(screen, g).iter().any(|&target| current.approx_eq(target))
}

/// Remaps `current` from `src_screen` (with `src_gap`) to `dst_screen` (with `dst_gap`).
///
/// If `current` is snapped to a canonical tile on `src_screen`, returns the exact corresponding
/// canonical tile on `dst_screen`; otherwise scales the floating rectangle proportionally.
#[must_use]
pub fn remap_to_screen(
    current: Rect,
    src_screen: Rect,
    src_gap: i32,
    dst_screen: Rect,
    dst_gap: i32,
) -> Rect {
    let sg = src_gap.max(0);
    let dg = dst_gap.max(0);
    let src_table = snap_table(src_screen, sg);
    let best_match = src_table
        .iter()
        .enumerate()
        .filter(|&(_, &target)| current.approx_eq(target))
        .min_by_key(|&(_, &target)| current.dist(target));
    if let Some((idx, _)) = best_match {
        snap_table(dst_screen, dg)[idx]
    } else {
        map_rect_between_screens(current, src_screen, dst_screen)
    }
}

/// Maps a floating window rectangle `rect` proportionally from `src` work area to `dst` work area.
#[must_use]
pub fn map_rect_between_screens(rect: Rect, src: Rect, dst: Rect) -> Rect {
    let src_w = i64::from(src.width.max(1));
    let src_h = i64::from(src.height.max(1));
    let dst_w = i64::from(dst.width.max(1));
    let dst_h = i64::from(dst.height.max(1));
    let rel_x = i64::from(rect.x) - i64::from(src.x);
    let rel_y = i64::from(rect.y) - i64::from(src.y);
    let new_x = i64::from(dst.x) + (rel_x * dst_w) / src_w;
    let new_y = i64::from(dst.y) + (rel_y * dst_h) / src_h;
    let new_w = ((i64::from(rect.width) * dst_w) / src_w).clamp(1, dst_w);
    let new_h = ((i64::from(rect.height) * dst_h) / src_h).clamp(1, dst_h);
    // `new_w <= dst_w` and `new_h <= dst_h`, so these ranges are never empty,
    // even when `dst` has a zero or negative extent.
    let max_x = i64::from(dst.x) + dst_w - new_w;
    let max_y = i64::from(dst.y) + dst_h - new_h;
    Rect {
        x: saturate_i32(new_x.clamp(i64::from(dst.x), max_x)),
        y: saturate_i32(new_y.clamp(i64::from(dst.y), max_y)),
        width: saturate_i32(new_w),
        height: saturate_i32(new_h),
    }
}

/// Converts `value` to `i32`, saturating at the type bounds.
fn saturate_i32(value: i64) -> i32 {
    i32::try_from(value).unwrap_or(if value < 0 { i32::MIN } else { i32::MAX })
}

/// Clamps `rect` so that its dimensions and coordinates fit inside `work`.
#[must_use]
pub fn clamp_to_work_area(rect: Rect, work: Rect) -> Rect {
    let width = rect.width.clamp(1, work.width.max(1));
    let height = rect.height.clamp(1, work.height.max(1));
    let x = rect.x.clamp(work.x, work.x + (work.width - width).max(0));
    let y = rect.y.clamp(work.y, work.y + (work.height - height).max(0));
    Rect { x, y, width, height }
}

/// Returns the length of the overlap of two 1D segments, or `0` if they only touch or are apart.
fn overlap_1d(a: i32, a_len: i32, b: i32, b_len: i32) -> i64 {
    let start = i64::from(a).max(i64::from(b));
    let end = (i64::from(a) + i64::from(a_len)).min(i64::from(b) + i64::from(b_len));
    (end - start).max(0)
}

/// Returns the candidate in `areas` that overlaps `rect` the most, or `None` if none overlap.
///
/// On equal overlap the later candidate wins.
#[must_use]
pub fn best_overlap_area(rect: Rect, areas: &[Rect]) -> Option<Rect> {
    areas
        .iter()
        .copied()
        .map(|area| (rect.overlap_area(area), area))
        .filter(|&(overlap, _)| overlap > 0)
        .max_by_key(|&(overlap, _)| overlap)
        .map(|(_, area)| area)
}

/// Generates all 20 canonical snap rectangles for `screen` and physical gap `g`.
fn snap_table(screen: Rect, g: i32) -> [Rect; SNAP_COUNT] {
    let inner = inset(screen, g);
    let [left_half, left_two_thirds, left_third] = h_cycle(inner, g, HSide::Left);
    let [right_half, right_two_thirds, right_third] = h_cycle(inner, g, HSide::Right);
    let [top_half, top_two_thirds, top_third] = v_cycle(inner, g, VSide::Top);
    let [bottom_half, bottom_two_thirds, bottom_third] = v_cycle(inner, g, VSide::Bottom);
    [
        left_half,
        left_two_thirds,
        left_third,
        right_half,
        right_two_thirds,
        right_third,
        top_half,
        top_two_thirds,
        top_third,
        bottom_half,
        bottom_two_thirds,
        bottom_third,
        quarter(inner, g, HSide::Left, VSide::Top),
        quarter(inner, g, HSide::Right, VSide::Top),
        quarter(inner, g, HSide::Left, VSide::Bottom),
        quarter(inner, g, HSide::Right, VSide::Bottom),
        inner,
        screen,
        almost_maximize(screen, inner),
        center_third(inner, g),
    ]
}

/// The horizontal press cycle of `side` in cycling order.
fn h_cycle(inner: Rect, gap: i32, side: HSide) -> [Rect; CYCLE_LEN] {
    CYCLE_FRACTIONS.map(|(num, den)| h_frac(inner, gap, side, num, den))
}

/// The vertical press cycle of `side` in cycling order.
fn v_cycle(inner: Rect, gap: i32, side: VSide) -> [Rect; CYCLE_LEN] {
    CYCLE_FRACTIONS.map(|(num, den)| v_frac(inner, gap, side, num, den))
}

/// Returns the step after the first one `current` matches, wrapping to the first step;
/// a `current` that is unknown or matches no step starts the cycle.
fn cycle(current: Option<Rect>, steps: [Rect; CYCLE_LEN]) -> Rect {
    let next = current
        .and_then(|c| steps.iter().position(|&step| c.approx_eq(step)))
        .map_or(0, |i| (i + 1) % CYCLE_LEN);
    steps[next]
}

/// Shrinks `r` by `gap` on all four sides, clamping width and height to at least `1`.
fn inset(r: Rect, gap: i32) -> Rect {
    Rect {
        x: r.x + gap,
        y: r.y + gap,
        width: (r.width - gap * 2).max(1),
        height: (r.height - gap * 2).max(1),
    }
}

/// Computes a left or right horizontal fraction `num / den`.
///
/// Right fractions are computed as the integer complement of the opposing `(den - num) / den`
/// left tile so adjacent tiles (e.g. `Left 2/3` + `Right 1/3`) always sum to `inner.width - gap`.
fn h_frac(inner: Rect, gap: i32, side: HSide, num: i32, den: i32) -> Rect {
    let avail = (inner.width - gap).max(1);
    match side {
        HSide::Left => {
            let w = ((avail * num) / den).max(1);
            Rect { x: inner.x, y: inner.y, width: w, height: inner.height }
        }
        HSide::Right => {
            let opp_left = (avail * (den - num)) / den;
            let w = (avail - opp_left).max(1);
            Rect { x: inner.x + opp_left + gap, y: inner.y, width: w, height: inner.height }
        }
    }
}

/// Computes a top or bottom vertical fraction `num / den`.
///
/// Bottom fractions are computed as the integer complement of the opposing `(den - num) / den`
/// top tile so adjacent vertical tiles always sum to `inner.height - gap`.
fn v_frac(inner: Rect, gap: i32, side: VSide, num: i32, den: i32) -> Rect {
    let avail = (inner.height - gap).max(1);
    match side {
        VSide::Top => {
            let h = ((avail * num) / den).max(1);
            Rect { x: inner.x, y: inner.y, width: inner.width, height: h }
        }
        VSide::Bottom => {
            let opp_top = (avail * (den - num)) / den;
            let h = (avail - opp_top).max(1);
            Rect { x: inner.x, y: inner.y + opp_top + gap, width: inner.width, height: h }
        }
    }
}

/// Computes one of the four screen quarters using complementary horizontal and vertical halves.
fn quarter(inner: Rect, gap: i32, h_side: HSide, v_side: VSide) -> Rect {
    let h = h_frac(inner, gap, h_side, 1, 2);
    let v = v_frac(inner, gap, v_side, 1, 2);
    Rect { x: h.x, y: v.y, width: h.width, height: v.height }
}

/// Computes the middle `1/3` column positioned with exact `gap` spacing between
/// `Left 1/3` and `Right 1/3` for seamless 3-column layouts (`[1/3 | 1/3 | 1/3]`).
fn center_third(inner: Rect, gap: i32) -> Rect {
    let left_col = h_frac(inner, gap, HSide::Left, 1, 3);
    let right_col = h_frac(inner, gap, HSide::Right, 1, 3);
    let start_x = left_col.x + left_col.width + gap;
    let end_x = right_col.x - gap;
    Rect { x: start_x, y: inner.y, width: (end_x - start_x).max(1), height: inner.height }
}

/// Computes a centered rectangle covering [`ALMOST_PERCENT`]% of the screen's width and height.
fn almost_maximize(screen: Rect, inner: Rect) -> Rect {
    let w = ((screen.width * ALMOST_PERCENT) / PERCENT).clamp(1, inner.width);
    let h = ((screen.height * ALMOST_PERCENT) / PERCENT).clamp(1, inner.height);
    Rect {
        x: screen.x + (screen.width - w) / 2,
        y: screen.y + (screen.height - h) / 2,
        width: w,
        height: h,
    }
}

/// Centers a window of `current` size within `screen`, clamping its dimensions to `inner`.
///
/// A window of unknown size (`None`) is given the size of `inner`.
fn center_preserve_size(screen: Rect, current: Option<Rect>, inner: Rect) -> Rect {
    let w = current.map_or(inner.width, |c| c.width.clamp(1, inner.width));
    let h = current.map_or(inner.height, |c| c.height.clamp(1, inner.height));
    Rect {
        x: screen.x + (screen.width - w) / 2,
        y: screen.y + (screen.height - h) / 2,
        width: w,
        height: h,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN_1080P: Rect = Rect { x: 0, y: 0, width: 1920, height: 1080 };
    const FLOATING: Rect = Rect { x: 140, y: 120, width: 900, height: 650 };

    #[test]
    fn left_and_right_cycle_through_halves_and_thirds() {
        let gap = 8;
        let l1 = apply(Action::Left, SCREEN_1080P, FLOATING, gap);
        let l2 = apply(Action::Left, SCREEN_1080P, l1, gap);
        let l3 = apply(Action::Left, SCREEN_1080P, l2, gap);
        let l4 = apply(Action::Left, SCREEN_1080P, l3, gap);
        assert_eq!(l1, l4);
        assert!(l2.width > l1.width);
        assert!(l3.width < l1.width);
        // Opposing 2/3 left and 1/3 right must have exact `gap` between them
        let r1 = apply(Action::Right, SCREEN_1080P, FLOATING, gap);
        let r2 = apply(Action::Right, SCREEN_1080P, r1, gap);
        let r3 = apply(Action::Right, SCREEN_1080P, r2, gap);
        assert_eq!(l2.x + l2.width + gap, r3.x);
        assert_eq!(r3.x + r3.width + gap, SCREEN_1080P.width);
    }

    #[test]
    fn top_and_bottom_cycle_through_halves_and_thirds_without_seams() {
        let odd_screen = Rect { x: 0, y: 0, width: 1920, height: 1051 };
        let gap = 9;
        let t1 = apply(Action::Top, odd_screen, FLOATING, gap);
        let t2 = apply(Action::Top, odd_screen, t1, gap);
        let t3 = apply(Action::Top, odd_screen, t2, gap);
        let b1 = apply(Action::Bottom, odd_screen, FLOATING, gap);
        let b2 = apply(Action::Bottom, odd_screen, b1, gap);
        let b3 = apply(Action::Bottom, odd_screen, b2, gap);
        // Top 1/2 + Bottom 1/2
        assert_eq!(t1.y + t1.height + gap, b1.y);
        assert_eq!(b1.y + b1.height + gap, odd_screen.height);
        // Top 2/3 + Bottom 1/3
        assert_eq!(t2.y + t2.height + gap, b3.y);
        assert_eq!(b3.y + b3.height + gap, odd_screen.height);
        // Top 1/3 + Bottom 2/3
        assert_eq!(t3.y + t3.height + gap, b2.y);
    }

    #[test]
    fn quarters_and_almost_tile_expected_screen_regions() {
        let gap = 8;
        let tl = apply(Action::TopLeft, SCREEN_1080P, FLOATING, gap);
        let tr = apply(Action::TopRight, SCREEN_1080P, FLOATING, gap);
        let bl = apply(Action::BottomLeft, SCREEN_1080P, FLOATING, gap);
        let br = apply(Action::BottomRight, SCREEN_1080P, FLOATING, gap);
        assert_eq!(tl.x, gap);
        assert_eq!(tl.y, gap);
        assert_eq!(tl.x + tl.width + gap, tr.x);
        assert_eq!(tl.y + tl.height + gap, bl.y);
        assert_eq!(br.x, tr.x);
        assert_eq!(br.y, bl.y);
        let almost = apply(Action::Almost, SCREEN_1080P, FLOATING, gap);
        assert_eq!(almost.width, (1920 * ALMOST_PERCENT) / 100);
        assert_eq!(almost.height, (1080 * ALMOST_PERCENT) / 100);
        assert_eq!(almost.x, (1920 - almost.width) / 2);
        assert_eq!(almost.y, (1080 - almost.height) / 2);
    }

    #[test]
    fn maximize_toggles_between_padded_and_zero_gap_fullscreen_including_gap_one() {
        for gap in [1, 8] {
            let expected_padded =
                Rect { x: gap, y: gap, width: 1920 - gap * 2, height: 1080 - gap * 2 };
            let max_padded = apply(Action::Maximize, SCREEN_1080P, FLOATING, gap);
            assert_eq!(max_padded, expected_padded);
            let max_full = apply(Action::Maximize, SCREEN_1080P, max_padded, gap);
            assert_eq!(max_full, SCREEN_1080P);
            let max_again = apply(Action::Maximize, SCREEN_1080P, max_full, gap);
            assert_eq!(max_again, expected_padded);
        }
    }

    #[test]
    fn center_cycles_from_preserved_size_to_center_third_column() {
        let gap = 8;
        let c1 = apply(Action::Center, SCREEN_1080P, FLOATING, gap);
        assert_eq!(c1.width, FLOATING.width);
        assert_eq!(c1.height, FLOATING.height);
        // Pressing Center again when already centered snaps to the middle 1/3 column
        let c2 = apply(Action::Center, SCREEN_1080P, c1, gap);
        let left_third = h_frac(inset(SCREEN_1080P, gap), gap, HSide::Left, 1, 3);
        let right_third = h_frac(inset(SCREEN_1080P, gap), gap, HSide::Right, 1, 3);
        assert_eq!(left_third.x + left_third.width + gap, c2.x);
        assert_eq!(c2.x + c2.width + gap, right_third.x);
        assert!(is_snapped(SCREEN_1080P, c2, gap));
    }

    #[test]
    fn remap_to_screen_preserves_exact_grid_tile_or_scales_floating_window() {
        let src = SCREEN_1080P;
        let dst = Rect { x: -3840, y: 0, width: 3840, height: 2160 };
        let src_gap = 8;
        let dst_gap = 12;
        // Window snapped to Left 2/3 on 1080p monitor maps to exact Left 2/3 on 4K monitor
        let l1 = apply(Action::Left, src, FLOATING, src_gap);
        let l2_src = apply(Action::Left, src, l1, src_gap);
        let remapped = remap_to_screen(l2_src, src, src_gap, dst, dst_gap);
        let dst_l1 = apply(Action::Left, dst, FLOATING, dst_gap);
        let expected_dst_l2 = apply(Action::Left, dst, dst_l1, dst_gap);
        assert_eq!(remapped, expected_dst_l2);
        // Floating window scales proportionally (including negative monitor coordinates)
        let scaled = remap_to_screen(FLOATING, src, src_gap, dst, dst_gap);
        assert_eq!(scaled, Rect { x: -3840 + 280, y: 240, width: 1800, height: 1300 });
    }

    #[test]
    fn clamp_to_work_area_keeps_restored_window_on_screen() {
        let work = Rect { x: 0, y: 0, width: 1920, height: 1080 };
        let offscreen = Rect { x: 1600, y: 900, width: 800, height: 600 };
        let clamped = clamp_to_work_area(offscreen, work);
        assert_eq!(clamped, Rect { x: 1120, y: 480, width: 800, height: 600 });
    }

    #[test]
    fn map_rect_to_degenerate_destination_yields_unit_size() {
        for (width, height) in [(0, 0), (-5, -5)] {
            let dst = Rect { x: 100, y: 50, width, height };
            let mapped = map_rect_between_screens(FLOATING, SCREEN_1080P, dst);
            assert_eq!(mapped, Rect { x: 100, y: 50, width: 1, height: 1 });
        }
    }

    #[test]
    fn best_overlap_area_picks_monitor_containing_most_of_rect() {
        let left = SCREEN_1080P;
        let right = Rect { x: 1920, y: 0, width: 1920, height: 1080 };
        // 1700..2200: 220 px on the left monitor, 280 px on the right one.
        let straddling = Rect { x: 1700, y: 100, width: 500, height: 400 };
        assert_eq!(best_overlap_area(straddling, &[left, right]), Some(right));
        // 1500..2000: 420 px on the left monitor, 80 px on the right one.
        let mostly_left = Rect { x: 1500, ..straddling };
        assert_eq!(best_overlap_area(mostly_left, &[left, right]), Some(left));
        // Outside every monitor, merely touching an edge, and no candidates at all.
        let far = Rect { x: 9000, y: 0, width: 100, height: 100 };
        let touching = Rect { x: 1920, y: 0, width: 10, height: 10 };
        assert_eq!(best_overlap_area(far, &[left, right]), None);
        assert_eq!(best_overlap_area(touching, &[left]), None);
        assert_eq!(best_overlap_area(straddling, &[]), None);
    }

    #[test]
    fn apply_to_without_bounds_starts_cycles_at_the_first_step() {
        let gap = 8;
        for action in [Action::Left, Action::Right, Action::Top, Action::Bottom] {
            let first = apply(action, SCREEN_1080P, FLOATING, gap);
            let second = apply(action, SCREEN_1080P, first, gap);
            assert_ne!(first, second);
            assert_eq!(apply_to(action, SCREEN_1080P, None, gap), first);
            assert_eq!(apply_to(action, SCREEN_1080P, Some(first), gap), second);
        }
    }

    #[test]
    fn apply_to_without_bounds_maximizes_and_centers_to_the_padded_area() {
        let gap = 8;
        let inner = inset(SCREEN_1080P, gap);
        assert_eq!(apply_to(Action::Maximize, SCREEN_1080P, None, gap), inner);
        assert_eq!(apply_to(Action::Center, SCREEN_1080P, None, gap), inner);
        let almost = apply(Action::Almost, SCREEN_1080P, FLOATING, gap);
        assert_eq!(apply_to(Action::Almost, SCREEN_1080P, None, gap), almost);
        let known = apply_to(Action::Left, SCREEN_1080P, Some(FLOATING), gap);
        assert_eq!(known, apply(Action::Left, SCREEN_1080P, FLOATING, gap));
    }
}
