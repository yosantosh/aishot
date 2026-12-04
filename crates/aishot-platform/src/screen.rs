//! Fast multi-monitor screen capture (`xcap`) and the coordinate math around it.
//!
//! Coordinates: `xcap` reports each monitor's position and size in **physical pixels** on the
//! virtual desktop. A window on that monitor is sized in **logical pixels** = physical / that
//! monitor's own scale factor. Never mix scale factors of different monitors.

use std::sync::Arc;
use std::time::{Duration, Instant};

use aishot_core::images::CropRect;
use aishot_core::prompt::ScreenSelection;

#[derive(Debug, Clone)]
pub struct CapturedMonitor {
    pub id: u32,
    pub name: String,
    /// Physical pixels on the virtual desktop.
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale_factor: f32,
    pub is_primary: bool,
    /// RGBA pixels, `width * height * 4` bytes. Shared, so the overlay, crop, and history can use
    /// the same frame without copying tens of MB.
    pub rgba: Arc<Vec<u8>>,
}

impl CapturedMonitor {
    pub fn scale(&self) -> f32 {
        if self.scale_factor.is_finite() && self.scale_factor > 0.0 {
            self.scale_factor
        } else {
            1.0
        }
    }

    /// Monitor bounds in its own logical pixels: (x, y, w, h).
    pub fn logical_bounds(&self) -> (f32, f32, f32, f32) {
        let s = self.scale();
        (
            self.x as f32 / s,
            self.y as f32 / s,
            self.width as f32 / s,
            self.height as f32 / s,
        )
    }

    pub fn contains_physical(&self, px: i32, py: i32) -> bool {
        px >= self.x
            && py >= self.y
            && i64::from(px) < i64::from(self.x) + i64::from(self.width)
            && i64::from(py) < i64::from(self.y) + i64::from(self.height)
    }
}

/// Result of one capture pass: monitors that captured, plus the ones that failed (one broken
/// monitor no longer hides the others).
#[derive(Debug, Clone, Default)]
pub struct CaptureSet {
    pub monitors: Vec<CapturedMonitor>,
    pub failed: Vec<String>,
    pub elapsed: Duration,
}

/// Snapshot all connected monitors. Monitors are captured in parallel threads; a failing monitor
/// is reported in `failed` instead of failing the whole capture.
pub fn capture_all_monitors() -> Result<Vec<CapturedMonitor>, String> {
    let set = capture_all();
    if set.monitors.is_empty() {
        return Err(if set.failed.is_empty() {
            "No monitors found.".into()
        } else {
            format!("Screen capture failed: {}", set.failed.join("; "))
        });
    }
    for f in &set.failed {
        tracing::warn!("a monitor could not be captured: {f}");
    }
    tracing::debug!(
        ms = set.elapsed.as_millis() as u64,
        monitors = set.monitors.len(),
        "captured"
    );
    Ok(set.monitors)
}

pub fn capture_all() -> CaptureSet {
    let t0 = Instant::now();
    let count = match xcap::Monitor::all() {
        Ok(m) => m.len(),
        Err(e) => {
            return CaptureSet {
                failed: vec![format!("couldn't list monitors: {e}")],
                elapsed: t0.elapsed(),
                ..Default::default()
            }
        }
    };
    // Monitor handles aren't `Send` on Windows, so each thread lists the monitors itself and
    // captures the one at its index.
    let handles: Vec<_> = (0..count)
        .map(|i| {
            std::thread::spawn(move || -> Result<CapturedMonitor, String> {
                let m = xcap::Monitor::all()
                    .map_err(|e| format!("monitor {i}: {e}"))?
                    .into_iter()
                    .nth(i)
                    .ok_or_else(|| format!("monitor {i} disappeared"))?;
                let name = m.name().unwrap_or_default();
                let img = m.capture_image().map_err(|e| format!("{name}: {e}"))?;
                let (width, height) = img.dimensions();
                let scale_factor = m.scale_factor().unwrap_or(1.0);
                let (x, y) = to_physical(m.x().unwrap_or(0), m.y().unwrap_or(0), scale_factor);
                Ok(CapturedMonitor {
                    id: m.id().unwrap_or(0),
                    name,
                    x,
                    y,
                    width,
                    height,
                    scale_factor,
                    is_primary: m.is_primary().unwrap_or(false),
                    rgba: Arc::new(img.into_raw()),
                })
            })
        })
        .collect();
    let mut set = CaptureSet::default();
    for h in handles {
        match h.join() {
            Ok(Ok(m)) => set.monitors.push(m),
            Ok(Err(e)) => set.failed.push(e),
            Err(_) => set.failed.push("capture thread panicked".into()),
        }
    }
    // Primary first, then left to right, so "first monitor" is always the same one.
    set.monitors.sort_by_key(|m| (!m.is_primary, m.x, m.y));
    set.elapsed = t0.elapsed();
    set
}

/// Monitor geometry without capturing its pixels, for placing small windows near a point.
#[derive(Debug, Clone, Copy)]
pub struct MonitorPlacement {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale_factor: f32,
}

impl MonitorPlacement {
    pub fn scale(&self) -> f32 {
        if self.scale_factor.is_finite() && self.scale_factor > 0.0 {
            self.scale_factor
        } else {
            1.0
        }
    }

    pub fn logical_bounds(&self) -> (f32, f32, f32, f32) {
        let s = self.scale();
        (
            self.x as f32 / s,
            self.y as f32 / s,
            self.width as f32 / s,
            self.height as f32 / s,
        )
    }

    pub fn contains_physical(&self, px: i32, py: i32) -> bool {
        px >= self.x
            && py >= self.y
            && i64::from(px) < i64::from(self.x) + i64::from(self.width)
            && i64::from(py) < i64::from(self.y) + i64::from(self.height)
    }
}

/// Point units the OS uses for global mouse positions: physical pixels on Windows, logical
/// points on macOS.
pub const POINTS_ARE_LOGICAL: bool = cfg!(target_os = "macos");

/// `xcap` reports monitor position and size in points on macOS and in physical pixels
/// elsewhere. Everything in this module is physical, so convert on macOS.
fn to_physical(x: i32, y: i32, scale: f32) -> (i32, i32) {
    if POINTS_ARE_LOGICAL && scale.is_finite() && scale > 0.0 {
        (
            (x as f32 * scale).round() as i32,
            (y as f32 * scale).round() as i32,
        )
    } else {
        (x, y)
    }
}

/// The monitor containing a point in the OS's native mouse units, falling back to primary,
/// then first. Pure, so mixed-DPI layouts are tested.
pub fn placement_at_point(
    monitors: &[(MonitorPlacement, bool)],
    x: i32,
    y: i32,
    logical: bool,
) -> Option<MonitorPlacement> {
    let contains = |m: &MonitorPlacement| {
        if logical {
            let (lx, ly, lw, lh) = m.logical_bounds();
            let (fx, fy) = (x as f32, y as f32);
            fx >= lx && fy >= ly && fx < lx + lw && fy < ly + lh
        } else {
            m.contains_physical(x, y)
        }
    };
    monitors
        .iter()
        .find(|(m, _)| contains(m))
        .or_else(|| monitors.iter().find(|(_, primary)| *primary))
        .or_else(|| monitors.first())
        .map(|(m, _)| *m)
}

/// Geometry of the monitor under a mouse point, without taking a screenshot. The monitor list
/// is cached for a few seconds: enumerating displays on every mouse-up would cost several ms.
pub fn monitor_info_at_point(x: i32, y: i32) -> Option<MonitorPlacement> {
    use std::sync::Mutex;
    type Cache = Option<(Instant, Vec<(MonitorPlacement, bool)>)>;
    static CACHE: Mutex<Cache> = Mutex::new(None);
    const TTL: Duration = Duration::from_secs(5);

    let mut cache = CACHE.lock().unwrap_or_else(|p| p.into_inner());
    let fresh = cache.as_ref().is_some_and(|(t, _)| t.elapsed() < TTL);
    if !fresh {
        let monitors = xcap::Monitor::all().ok()?;
        let list = monitors
            .iter()
            .map(|m| {
                let scale = m.scale_factor().unwrap_or(1.0);
                let (x, y) = to_physical(m.x().unwrap_or(0), m.y().unwrap_or(0), scale);
                let (width, height) = to_physical(
                    m.width().unwrap_or(0) as i32,
                    m.height().unwrap_or(0) as i32,
                    scale,
                );
                (
                    MonitorPlacement {
                        x,
                        y,
                        width: width.max(0) as u32,
                        height: height.max(0) as u32,
                        scale_factor: scale,
                    },
                    m.is_primary().unwrap_or(false),
                )
            })
            .collect();
        *cache = Some((Instant::now(), list));
    }
    let (_, list) = cache.as_ref()?;
    placement_at_point(list, x, y, POINTS_ARE_LOGICAL)
}

/// Every monitor's physical geometry, in the OS's order (one cheap enumeration, no pixels).
pub fn monitor_placements() -> Vec<MonitorPlacement> {
    let Ok(monitors) = xcap::Monitor::all() else {
        return Vec::new();
    };
    monitors
        .iter()
        .map(|m| {
            let scale = m.scale_factor().unwrap_or(1.0);
            let (x, y) = to_physical(m.x().unwrap_or(0), m.y().unwrap_or(0), scale);
            let (w, h) = to_physical(
                m.width().unwrap_or(0) as i32,
                m.height().unwrap_or(0) as i32,
                scale,
            );
            MonitorPlacement {
                x,
                y,
                width: w.max(0) as u32,
                height: h.max(0) as u32,
                scale_factor: scale,
            }
        })
        .collect()
}

/// The monitor containing physical point `(px, py)`, falling back to primary, then first.
pub fn monitor_at_point(
    monitors: &[CapturedMonitor],
    px: i32,
    py: i32,
) -> Option<&CapturedMonitor> {
    monitors
        .iter()
        .find(|m| m.contains_physical(px, py))
        .or_else(|| monitors.iter().find(|m| m.is_primary))
        .or_else(|| monitors.first())
}

/// A drag (or click) in an overlay window's logical coordinates, converted to a crop in that
/// monitor's physical pixels, clamped inside the frame. `None` for a zero-size drag outside.
pub fn logical_to_crop(
    mon: &CapturedMonitor,
    lx: f32,
    ly: f32,
    lw: f32,
    lh: f32,
) -> Option<CropRect> {
    let s = mon.scale();
    let (w, h) = (mon.width, mon.height);
    if w == 0 || h == 0 {
        return None;
    }
    let x0 = (lx.min(lx + lw) * s).round().clamp(0.0, (w - 1) as f32) as u32;
    let y0 = (ly.min(ly + lh) * s).round().clamp(0.0, (h - 1) as f32) as u32;
    let x1 = (lx.max(lx + lw) * s).round().clamp(0.0, w as f32) as u32;
    let y1 = (ly.max(ly + lh) * s).round().clamp(0.0, h as f32) as u32;
    Some(CropRect {
        x: x0,
        y: y0,
        width: x1.saturating_sub(x0).max(1),
        height: y1.saturating_sub(y0).max(1),
    })
}

/// A click in logical overlay coordinates, as a physical pixel inside the frame.
pub fn logical_to_pixel(mon: &CapturedMonitor, lx: f32, ly: f32) -> (u32, u32) {
    let s = mon.scale();
    let x = (lx * s)
        .round()
        .clamp(0.0, mon.width.saturating_sub(1) as f32) as u32;
    let y = (ly * s)
        .round()
        .clamp(0.0, mon.height.saturating_sub(1) as f32) as u32;
    (x, y)
}

/// A crop on `mon`, as a physical rect on the virtual desktop (for placing the answer window
/// next to the doubt).
pub fn crop_to_screen(mon: &CapturedMonitor, r: &CropRect) -> aishot_core::context::ScreenRect {
    aishot_core::context::ScreenRect::new(
        mon.x + r.x as i32,
        mon.y + r.y as i32,
        r.width as i32,
        r.height as i32,
    )
}

/// Convert a local selection rectangle on `mon` into `CropRect` + normalized `ScreenSelection`.
pub fn normalize_selection(
    mon_w: u32,
    mon_h: u32,
    rect: Option<CropRect>,
    single_click: bool,
    whole_screen: bool,
) -> ScreenSelection {
    let w = mon_w.max(1) as f32;
    let h = mon_h.max(1) as f32;
    match rect {
        Some(r) => ScreenSelection {
            single_click,
            nx: (r.x as f32 / w).clamp(0.0, 1.0),
            ny: (r.y as f32 / h).clamp(0.0, 1.0),
            nw: (r.width as f32 / w).clamp(0.0, 1.0),
            nh: (r.height as f32 / h).clamp(0.0, 1.0),
            whole_screen,
            window: false,
        },
        None => ScreenSelection {
            single_click,
            nx: 0.0,
            ny: 0.0,
            nw: 1.0,
            nh: 1.0,
            whole_screen,
            window: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(id: u32, x: i32, y: i32, w: u32, h: u32, scale: f32, primary: bool) -> CapturedMonitor {
        CapturedMonitor {
            id,
            name: format!("M{id}"),
            x,
            y,
            width: w,
            height: h,
            scale_factor: scale,
            is_primary: primary,
            rgba: Arc::new(vec![]),
        }
    }

    #[test]
    fn normalizes_selection_coords() {
        let sel = normalize_selection(
            2000,
            1000,
            Some(CropRect {
                x: 500,
                y: 250,
                width: 1000,
                height: 500,
            }),
            false,
            false,
        );
        assert!((sel.nx - 0.25).abs() < 1e-6);
        assert!((sel.nw - 0.5).abs() < 1e-6);
    }

    #[test]
    fn picks_monitor_by_physical_point_or_primary() {
        let mons = vec![
            mon(1, 0, 0, 1920, 1080, 1.0, true),
            mon(2, 1920, 0, 3840, 2160, 2.0, false),
        ];
        assert_eq!(monitor_at_point(&mons, 2000, 100).unwrap().id, 2);
        assert_eq!(monitor_at_point(&mons, 5759, 2159).unwrap().id, 2);
        assert_eq!(monitor_at_point(&mons, -50, -50).unwrap().id, 1);
    }

    #[test]
    fn mixed_dpi_uses_each_monitors_own_scale() {
        // 1080p at 100% on the left, 4K at 200% on the right.
        let left = mon(1, 0, 0, 1920, 1080, 1.0, true);
        let right = mon(2, 1920, 0, 3840, 2160, 2.0, false);
        assert_eq!(left.logical_bounds(), (0.0, 0.0, 1920.0, 1080.0));
        assert_eq!(right.logical_bounds(), (960.0, 0.0, 1920.0, 1080.0));
        // A 100x50 logical drag at (10, 20) on the 4K monitor is 200x100 physical at (20, 40).
        let c = logical_to_crop(&right, 10.0, 20.0, 100.0, 50.0).unwrap();
        assert_eq!((c.x, c.y, c.width, c.height), (20, 40, 200, 100));
        let screen = crop_to_screen(&right, &c);
        assert_eq!((screen.x, screen.y), (1940, 40));
    }

    #[test]
    fn crops_are_clamped_and_backward_drags_work() {
        let m = mon(1, 0, 0, 1000, 800, 1.5, true);
        // Dragged from bottom-right to top-left, partly outside the frame.
        let c = logical_to_crop(&m, 700.0, 600.0, -900.0, -700.0).unwrap();
        assert_eq!((c.x, c.y), (0, 0));
        assert!(c.x + c.width <= 1000 && c.y + c.height <= 800);
        assert_eq!(logical_to_pixel(&m, 10_000.0, -5.0), (999, 0));
    }

    #[test]
    fn monitor_placement_uses_its_own_scale() {
        let m = MonitorPlacement {
            x: 1920,
            y: 0,
            width: 3840,
            height: 2160,
            scale_factor: 2.0,
        };
        assert_eq!(m.logical_bounds(), (960.0, 0.0, 1920.0, 1080.0));
        assert!(m.contains_physical(1920, 0));
        assert!(m.contains_physical(5759, 2159));
        assert!(!m.contains_physical(5760, 0));
        assert!(!m.contains_physical(1919, 0));
    }

    #[test]
    fn placement_lookup_in_physical_and_logical_units() {
        let left = MonitorPlacement {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale_factor: 1.0,
        };
        let right = MonitorPlacement {
            x: 1920,
            y: 0,
            width: 3840,
            height: 2160,
            scale_factor: 2.0,
        };
        let list = [(left, true), (right, false)];
        // Physical (Windows): x = 3000 is on the 4K monitor.
        assert_eq!(placement_at_point(&list, 3000, 100, false).unwrap().x, 1920);
        assert_eq!(placement_at_point(&list, 100, 100, false).unwrap().x, 0);

        // Logical (macOS): a 4K Retina display right of a 1920-point display starts at
        // 1920 points = 3840 physical, and spans 1920..3840 points.
        let mac_right = MonitorPlacement { x: 3840, ..right };
        let mac = [(left, true), (mac_right, false)];
        assert_eq!(placement_at_point(&mac, 2000, 100, true).unwrap().x, 3840);
        assert_eq!(placement_at_point(&mac, 1000, 100, true).unwrap().x, 0);

        // Off every monitor: primary.
        assert_eq!(placement_at_point(&list, -500, -500, false).unwrap().x, 0);
        assert!(placement_at_point(&[], 0, 0, false).is_none());
    }

    #[test]
    fn bad_scale_factor_falls_back_to_one() {
        let m = mon(1, 0, 0, 100, 100, f32::NAN, true);
        assert_eq!(m.scale(), 1.0);
        let z = mon(1, 0, 0, 100, 100, 0.0, true);
        assert_eq!(z.scale(), 1.0);
    }
}
