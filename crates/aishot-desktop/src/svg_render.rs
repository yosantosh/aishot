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

/// Largest SVG source accepted from model output.
pub const MAX_SVG_BYTES: usize = 256 * 1024;
/// Rough element cap, so a huge generated diagram can't stall rendering.
pub const MAX_SVG_ELEMENTS: usize = 4_000;
/// `<use>` references allowed per diagram.
pub const MAX_SVG_USES: usize = 32;

/// SVG from the model is untrusted: size and element caps, and no external or embedded
/// resources. `<image>`, `<foreignObject>`, `<script>`, and any `href` that is not a same-document
/// `#fragment` reference are rejected.
pub fn svg_is_safe(svg: &str) -> bool {
    // `<use>` can repeat whole subtrees (and nest), so a few of them can expand to millions of
    // drawn nodes; diagrams rarely need more than a handful.
    if svg.len() > MAX_SVG_BYTES
        || svg.matches('<').count() > MAX_SVG_ELEMENTS
        || svg.to_ascii_lowercase().matches("<use").count() > MAX_SVG_USES
    {
        return false;
    }
    let low = svg.to_ascii_lowercase();
    if [
        "<image",
        "<foreignobject",
        "<script",
        "<!entity",
        "<!doctype",
        "@import",
    ]
    .iter()
    .any(|t| low.contains(t))
    {
        return false;
    }
    let mut rest = low.as_str();
    while let Some(i) = rest.find("href") {
        let after = rest[i + 4..].trim_start();
        let Some(value) = after.strip_prefix('=').map(str::trim_start) else {
            rest = &rest[i + 4..];
            continue;
        };
        let value = value.trim_start_matches(['"', '\'']);
        if !value.starts_with('#') {
            return false;
        }
        rest = &rest[i + 4..];
    }
    // `url(...)` in styles may only point to same-document fragments.
    let mut rest = low.as_str();
    while let Some(i) = rest.find("url(") {
        let value = rest[i + 4..].trim_start().trim_start_matches(['"', '\'']);
        if !value.starts_with('#') {
            return false;
        }
        rest = &rest[i + 4..];
    }
    true
}

/// usvg options that never touch the file system or network: no resources dir, and image
/// hrefs always resolve to nothing.
fn safe_options() -> resvg::usvg::Options<'static> {
    resvg::usvg::Options {
        fontdb: FONT_DB.clone(),
        resources_dir: None,
        image_href_resolver: resvg::usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    }
}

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

    if !svg_is_safe(svg) {
        return None;
    }
    let tree = resvg::usvg::Tree::from_str(svg, &safe_options()).ok()?;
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
    // 16 entries x at most 1400x1200x4 bytes is about 107 MB worst case.
    if cache.len() >= 16 {
        cache.clear();
    }
    cache.insert(key, img.clone());
    Some(img)
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = r##"<svg viewBox="0 0 10 10" xmlns="http://www.w3.org/2000/svg"><defs><linearGradient id="g"/></defs><rect width="10" height="10" fill="url(#g)"/><use href="#g"/></svg>"##;

    #[test]
    fn plain_diagram_is_safe() {
        assert!(svg_is_safe(OK));
    }

    #[test]
    fn external_and_embedded_resources_are_rejected() {
        for bad in [
            r#"<svg><image href="file:///C:/Users/me/secret.png"/></svg>"#,
            r#"<svg><image xlink:href="data:image/png;base64,AAAA"/></svg>"#,
            r#"<svg><use href="https://evil.example/x.svg#a"/></svg>"#,
            r#"<svg><rect fill="url(https://evil.example/p)"/></svg>"#,
            r#"<svg><foreignObject><div>x</div></foreignObject></svg>"#,
            r#"<svg><script>alert(1)</script></svg>"#,
            r#"<!DOCTYPE svg [<!ENTITY x SYSTEM "file:///etc/passwd">]><svg>&x;</svg>"#,
            r#"<svg><style>@import "https://evil.example/a.css";</style></svg>"#,
        ] {
            assert!(!svg_is_safe(bad), "{bad}");
        }
    }

    #[test]
    fn oversized_svg_is_rejected() {
        let big = format!("<svg>{}</svg>", "<g/>".repeat(MAX_SVG_ELEMENTS + 1));
        assert!(!svg_is_safe(&big));
        let huge = format!("<svg><text>{}</text></svg>", "a".repeat(MAX_SVG_BYTES));
        assert!(!svg_is_safe(&huge));
    }
}
