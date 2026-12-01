//! Pure-Rust SVG rasterizer (`resvg` + `tiny-skia`) and RGBA -> GPUI RenderImage helpers.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

use gpui_kit::RenderImage;
use image::{Frame, ImageBuffer, Rgba};
use once_cell::sync::Lazy;
use smallvec::SmallVec;

static SVG_CACHE: Lazy<Mutex<HashMap<u64, Arc<RenderImage>>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));
static FONT_DB: Lazy<Arc<resvg::usvg::fontdb::Database>> = Lazy::new(|| {
    let mut db = resvg::usvg::fontdb::Database::new();
    db.load_system_fonts();
    Arc::new(db)
});

fn hash_key(svg: &str, target_width: u32) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    svg.hash(&mut h);
    target_width.hash(&mut h);
    h.finish()
}

/// Convert premultiplied/straight RGBA pixels into GPUI's BGRA `RenderImage`.
pub fn rgba_to_render_image(
    width: u32,
    height: u32,
    mut rgba: Vec<u8>,
) -> Option<Arc<RenderImage>> {
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2); // RGBA -> BGRA expected by GPUI RenderImage
    }
    let buf: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::from_raw(width, height, rgba)?;
    let frame = Frame::new(buf);
    let mut frames = SmallVec::new();
    frames.push(frame);
    Some(Arc::new(RenderImage::new(frames)))
}

/// Rasterize an inline `<svg>` string into a cached HiDPI `gpui_kit::RenderImage`.
pub fn svg_to_render_image(svg: &str, target_width: u32) -> Option<Arc<RenderImage>> {
    let key = hash_key(svg, target_width);
    if let Some(hit) = SVG_CACHE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&key)
    {
        return Some(hit.clone());
    }

    let opt = resvg::usvg::Options {
        fontdb: FONT_DB.clone(),
        ..Default::default()
    };
    let tree = resvg::usvg::Tree::from_str(svg, &opt).ok()?;
    let size = tree.size();
    let src_w = size.width().max(1.0);
    let src_h = size.height().max(1.0);

    let w = target_width.clamp(120, 1400);
    let scale = w as f32 / src_w;
    let h = ((src_h * scale).round() as u32).clamp(40, 1200);

    let mut pixmap = resvg::tiny_skia::Pixmap::new(w, h)?;
    let transform = resvg::tiny_skia::Transform::from_scale(scale, scale);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    // tiny-skia outputs premultiplied RGBA; un-premultiply so image::Frame/GPUI composites cleanly.
    let mut rgba = pixmap.take();
    for px in rgba.as_chunks_mut::<4>().0 {
        let a = px[3];
        if a > 0 && a < 255 {
            let af = a as f32 / 255.0;
            px[0] = ((px[0] as f32 / af).min(255.0)) as u8;
            px[1] = ((px[1] as f32 / af).min(255.0)) as u8;
            px[2] = ((px[2] as f32 / af).min(255.0)) as u8;
        }
    }

    let img = rgba_to_render_image(w, h, rgba)?;
    let mut cache = SVG_CACHE.lock().unwrap_or_else(|p| p.into_inner());
    if cache.len() > 64 {
        cache.clear();
    }
    cache.insert(key, img.clone());
    Some(img)
}
