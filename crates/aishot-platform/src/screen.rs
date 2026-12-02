//! Fast multi-monitor screen capture using `xcap` plus virtual-desktop coordinate math.

use aishot_core::images::CropRect;
use aishot_core::prompt::ScreenSelection;

#[derive(Debug, Clone)]
pub struct CapturedMonitor {
    pub id: u32,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale_factor: f32,
    pub is_primary: bool,
    pub rgba: Vec<u8>,
}

/// Snapshot all connected monitors into in-memory RGBA buffers in a single fast pass.
pub fn capture_all_monitors() -> Result<Vec<CapturedMonitor>, String> {
    let monitors =
        xcap::Monitor::all().map_err(|e| format!("Failed to enumerate monitors: {e}"))?;
    let mut out = Vec::with_capacity(monitors.len());
    for m in monitors {
        let img = m
            .capture_image()
            .map_err(|e| format!("Failed to capture monitor: {e}"))?;
        let (width, height) = img.dimensions();
        out.push(CapturedMonitor {
            id: m.id().unwrap_or(0),
            name: m.name().unwrap_or_default(),
            x: m.x().unwrap_or(0),
            y: m.y().unwrap_or(0),
            width,
            height,
            scale_factor: m.scale_factor().unwrap_or(1.0),
            is_primary: m.is_primary().unwrap_or(false),
            rgba: img.into_raw(),
        });
    }
    Ok(out)
}

/// Find the monitor containing global logical/physical point `(px, py)`, falling back to primary/first.
pub fn monitor_at_point(
    monitors: &[CapturedMonitor],
    px: i32,
    py: i32,
) -> Option<&CapturedMonitor> {
    monitors
        .iter()
        .find(|m| px >= m.x && px < m.x + m.width as i32 && py >= m.y && py < m.y + m.height as i32)
        .or_else(|| monitors.iter().find(|m| m.is_primary))
        .or_else(|| monitors.first())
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
        assert!((sel.ny - 0.25).abs() < 1e-6);
        assert!((sel.nw - 0.5).abs() < 1e-6);
        assert!((sel.nh - 0.5).abs() < 1e-6);
    }

    #[test]
    fn picks_monitor_by_point_or_primary() {
        let mons = vec![
            CapturedMonitor {
                id: 1,
                name: "L".into(),
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                scale_factor: 1.0,
                is_primary: true,
                rgba: vec![],
            },
            CapturedMonitor {
                id: 2,
                name: "R".into(),
                x: 1920,
                y: 0,
                width: 1920,
                height: 1080,
                scale_factor: 1.0,
                is_primary: false,
                rgba: vec![],
            },
        ];
        assert_eq!(monitor_at_point(&mons, 2000, 100).unwrap().id, 2);
        assert_eq!(monitor_at_point(&mons, -50, -50).unwrap().id, 1);
    }
}
