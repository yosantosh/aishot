//! Image preparation for vision models: downscale + JPEG (fast, 3-5x smaller than PNG).

use std::path::{Path, PathBuf};

use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageFormat, Rgba, RgbaImage};

pub const FULL_MAX_SIDE: u32 = 1280;
pub const CROP_MAX_SIDE: u32 = 1600;
pub const JPEG_QUALITY: u8 = 82;
pub const SINGLE_CLICK_CROP_RADIUS: u32 = 220;

/// Crop region (physical pixels) inside a captured monitor buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CropRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// Prepared full-screen & crop image paths for LLM vision turns.
#[derive(Debug, Clone, Default)]
pub struct PreparedImages {
    pub full_path: Option<PathBuf>,
    pub crop_path: Option<PathBuf>,
}

/// Save `img` as a JPEG no larger than `max_side` on its long edge.
pub fn save_llm_jpeg(img: &DynamicImage, max_side: u32, out: &Path) -> image::ImageResult<PathBuf> {
    let (w, h) = img.dimensions();
    let long = w.max(h);
    let scaled = if long > max_side {
        let r = max_side as f32 / long as f32;
        img.resize(
            ((w as f32 * r).round() as u32).max(1),
            ((h as f32 * r).round() as u32).max(1),
            FilterType::Triangle,
        )
    } else {
        img.clone()
    };
    let rgb = DynamicImage::ImageRgb8(scaled.to_rgb8());
    let mut file = std::io::BufWriter::new(std::fs::File::create(out)?);
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut file, JPEG_QUALITY);
    enc.encode_image(&rgb)?;
    Ok(out.to_path_buf())
}

/// Draw a subtle high-contrast target ring around `(cx, cy)` on an RGBA buffer for single-click captures.
pub fn draw_target_ring(img: &mut RgbaImage, cx: i32, cy: i32, radius: i32) {
    let (w, h) = (img.width() as i32, img.height() as i32);
    let r_outer = (radius + 2) as f32;
    let r_inner = (radius - 2).max(1) as f32;
    let r_halo = (radius + 4) as f32;
    let min_x = (cx - radius - 5).max(0);
    let max_x = (cx + radius + 5).min(w - 1);
    let min_y = (cy - radius - 5).max(0);
    let max_y = (cy + radius + 5).min(h - 1);
    for py in min_y..=max_y {
        for px in min_x..=max_x {
            let dx = (px - cx) as f32;
            let dy = (py - cy) as f32;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist >= r_inner && dist <= r_outer {
                img.put_pixel(px as u32, py as u32, Rgba([255, 82, 82, 235]));
            } else if (dist > r_outer && dist <= r_halo)
                || (dist < r_inner && dist >= r_inner - 2.0)
            {
                img.put_pixel(px as u32, py as u32, Rgba([255, 255, 255, 190]));
            }
        }
    }
}

/// Prepare full-screen + crop JPEGs directly from an in-memory RGBA framebuffer (zero extra PNG disk round-trip).
pub fn prepare_rgba_screenshot(
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    crop: Option<CropRect>,
    single_click_point: Option<(u32, u32)>,
    work_dir: &Path,
) -> image::ImageResult<PreparedImages> {
    let _ = std::fs::create_dir_all(work_dir);
    let full_rgba = RgbaImage::from_raw(width, height, rgba).ok_or_else(|| {
        image::ImageError::Parameter(image::error::ParameterError::from_kind(
            image::error::ParameterErrorKind::DimensionMismatch,
        ))
    })?;
    let full_dyn = DynamicImage::ImageRgba8(full_rgba.clone());
    let full_path = save_llm_jpeg(&full_dyn, FULL_MAX_SIDE, &work_dir.join("llm_full.jpg")).ok();

    let crop_img = if let Some((cx, cy)) = single_click_point {
        // A click can land on the overlay edge; keep it inside the image.
        let cx = cx.min(width.saturating_sub(1));
        let cy = cy.min(height.saturating_sub(1));
        let x0 = cx.saturating_sub(SINGLE_CLICK_CROP_RADIUS);
        let y0 = cy.saturating_sub(SINGLE_CLICK_CROP_RADIUS);
        let x1 = (cx + SINGLE_CLICK_CROP_RADIUS).min(width);
        let y1 = (cy + SINGLE_CLICK_CROP_RADIUS).min(height);
        let cw = x1.saturating_sub(x0).max(1);
        let ch = y1.saturating_sub(y0).max(1);
        let mut sub = image::imageops::crop_imm(&full_rgba, x0, y0, cw, ch).to_image();
        draw_target_ring(&mut sub, (cx - x0) as i32, (cy - y0) as i32, 18);
        Some(DynamicImage::ImageRgba8(sub))
    } else if let Some(r) = crop {
        let x = r.x.min(width.saturating_sub(1));
        let y = r.y.min(height.saturating_sub(1));
        let cw = r.width.min(width.saturating_sub(x)).max(1);
        let ch = r.height.min(height.saturating_sub(y)).max(1);
        let sub = image::imageops::crop_imm(&full_rgba, x, y, cw, ch).to_image();
        Some(DynamicImage::ImageRgba8(sub))
    } else {
        None
    };

    let crop_path = crop_img
        .and_then(|c| save_llm_jpeg(&c, CROP_MAX_SIDE, &work_dir.join("llm_crop.jpg")).ok());
    Ok(PreparedImages {
        full_path,
        crop_path,
    })
}

/// Prepare the full-screen and crop images of a screenshot for the LLM.
pub fn prepare_screenshot(
    full: &Path,
    crop: &Path,
    work_dir: &Path,
) -> (Option<PathBuf>, Option<PathBuf>) {
    let _ = std::fs::create_dir_all(work_dir);
    let f = open_bounded(full)
        .and_then(|i| save_llm_jpeg(&i, FULL_MAX_SIDE, &work_dir.join("llm_full.jpg")).ok());
    let c = open_bounded(crop)
        .and_then(|i| save_llm_jpeg(&i, CROP_MAX_SIDE, &work_dir.join("llm_crop.jpg")).ok());
    (f, c)
}

/// Decode with dimension and memory limits, so a crafted image can't exhaust memory.
pub fn open_bounded(p: &Path) -> Option<DynamicImage> {
    let mut reader = image::ImageReader::open(p)
        .ok()?
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(512 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().ok()
}

pub fn is_image(p: &Path) -> bool {
    ImageFormat::from_path(p).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downscales_to_jpeg() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("full.png");
        DynamicImage::new_rgb8(3000, 2000).save(&src).unwrap();
        let (f, _) = prepare_screenshot(&src, &d.path().join("missing.png"), d.path());
        let out = image::open(f.unwrap()).unwrap();
        assert_eq!(out.dimensions().0.max(out.dimensions().1), FULL_MAX_SIDE);
    }

    #[test]
    fn click_outside_the_image_does_not_panic() {
        let d = tempfile::tempdir().unwrap();
        let rgba = vec![20u8; 100 * 80 * 4];
        let prep =
            prepare_rgba_screenshot(100, 80, rgba, None, Some((5_000, 9_000)), d.path()).unwrap();
        assert!(prep.crop_path.is_some());
    }

    #[test]
    fn prepares_rgba_single_click_with_ring() {
        let d = tempfile::tempdir().unwrap();
        let rgba = vec![20u8; 800 * 600 * 4];
        let prep =
            prepare_rgba_screenshot(800, 600, rgba, None, Some((400, 300)), d.path()).unwrap();
        assert!(prep.full_path.as_ref().is_some_and(|p| p.is_file()));
        let crop_path = prep.crop_path.unwrap();
        let crop = image::open(&crop_path).unwrap();
        assert_eq!(crop.dimensions(), (440, 440));
    }
}
