//! History screenshots (plan E19): every ask keeps its full screenshot, the crop, and a small
//! thumbnail so the user can tell later which ask it was.
//!
//! - Files live in `<data dir>/history/<session id>/` (user-only folder).
//! - Saving runs on a background thread, so an ask is never slowed by image encoding.
//! - A storage cap removes the oldest unpinned screenshots first; retention removes old sessions.
//! - Incognito asks and protected apps store nothing (`SaveRequest::skip`).
//! - Delete removes rows and files; delete-all also vacuums the database.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use image::{DynamicImage, GenericImageView};

use crate::config::PrivacySettings;
use crate::db::{Db, SessionImages};

pub const HISTORY_DIR: &str = "history";
pub const THUMB_MAX_SIDE: u32 = 320;
/// Stored copies are smaller than what the model gets, to keep history light.
pub const STORED_FULL_MAX_SIDE: u32 = 1600;
pub const STORED_QUALITY: u8 = 78;

/// Source images for one ask (the prepared LLM images, or raw captures).
#[derive(Debug, Clone, Default)]
pub struct SaveRequest {
    pub session_id: String,
    pub full: Option<PathBuf>,
    pub crop: Option<PathBuf>,
    /// Incognito ask or protected app: store nothing.
    pub skip: bool,
}

pub struct HistoryStore {
    db: Arc<Db>,
    root: PathBuf,
}

impl HistoryStore {
    pub fn new(db: Arc<Db>, data_dir: &Path) -> Self {
        Self {
            db,
            root: data_dir.join(HISTORY_DIR),
        }
    }

    pub fn session_dir(&self, session_id: &str) -> Option<PathBuf> {
        // Session ids are UUIDs; anything else is refused so it can't name another folder.
        crate::security::fs::plain_file_name(session_id)
            .filter(|s| s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
            .map(|s| self.root.join(s))
    }

    /// Save screenshots for a session on a background thread, then apply the storage cap.
    pub fn save_in_background(self: &Arc<Self>, req: SaveRequest, privacy: PrivacySettings) {
        if req.skip || !privacy.save_history || !privacy.save_screenshots {
            return;
        }
        let me = Arc::clone(self);
        let _ = std::thread::Builder::new()
            .name("aishot-history-save".into())
            .spawn(move || {
                if let Err(e) = me.save_now(&req) {
                    tracing::warn!("couldn't save history screenshots: {e}");
                }
                me.enforce_cap(privacy.screenshot_storage_mb * 1024 * 1024);
            });
    }

    /// Encode and store the images now (blocking). Returns the stored paths.
    pub fn save_now(&self, req: &SaveRequest) -> std::io::Result<SessionImages> {
        let dir = self.session_dir(&req.session_id).ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad session id")
        })?;
        crate::security::fs::create_private_dir(&dir)?;
        let mut out = SessionImages::default();
        let open = |p: &Path| -> Option<DynamicImage> { load_bounded(p) };
        let full = req.full.as_deref().and_then(open);
        let crop = req.crop.as_deref().and_then(open);
        if let Some(img) = &full {
            out.full = write_jpeg(img, STORED_FULL_MAX_SIDE, &dir.join("full.jpg"))?;
        }
        if let Some(img) = &crop {
            out.crop = write_jpeg(img, STORED_FULL_MAX_SIDE, &dir.join("crop.jpg"))?;
        }
        if let Some(img) = crop.as_ref().or(full.as_ref()) {
            out.thumb = write_jpeg(img, THUMB_MAX_SIDE, &dir.join("thumb.jpg"))?;
        }
        self.db
            .set_session_images(&req.session_id, &out)
            .map_err(std::io::Error::other)?;
        Ok(out)
    }

    /// Bytes used by stored screenshots.
    pub fn usage_bytes(&self) -> u64 {
        dir_size(&self.root)
    }

    /// Remove the oldest unpinned screenshots until usage is under `cap_bytes`. Sessions and
    /// their text stay; only the images go.
    pub fn enforce_cap(&self, cap_bytes: u64) -> usize {
        let mut used = self.usage_bytes();
        if used <= cap_bytes {
            return 0;
        }
        let mut removed = 0;
        for (id, imgs) in self.db.sessions_with_images_oldest_first() {
            if used <= cap_bytes {
                break;
            }
            let freed = self.remove_files(&id, &imgs);
            used = used.saturating_sub(freed);
            let _ = self.db.set_session_images(&id, &SessionImages::default());
            removed += 1;
        }
        removed
    }

    /// Delete sessions older than the retention window (pinned ones are kept).
    pub fn apply_retention(&self, retention_days: u32) -> usize {
        if retention_days == 0 {
            return 0;
        }
        let cutoff = crate::db::now_ms() - i64::from(retention_days) * 86_400_000;
        let ids = self.db.sessions_older_than(cutoff);
        let n = ids.len();
        for id in ids {
            let _ = self.delete(&id);
        }
        n
    }

    /// Delete one session: rows, search entry, and its screenshot folder.
    pub fn delete(&self, session_id: &str) -> rusqlite::Result<()> {
        let imgs = self.db.delete_session(session_id)?;
        self.remove_files(session_id, &imgs);
        Ok(())
    }

    /// Delete every session and every stored screenshot. Settings and providers are kept.
    pub fn delete_all(&self) -> rusqlite::Result<()> {
        self.db.delete_all_history()?;
        let _ = std::fs::remove_dir_all(&self.root);
        Ok(())
    }

    /// Remove files a session points to, but only inside this store's folder (the Linux daemon
    /// may point at files elsewhere, which AIShot must not delete). Returns bytes freed.
    fn remove_files(&self, session_id: &str, imgs: &SessionImages) -> u64 {
        let mut freed = 0;
        let Ok(root) = std::fs::canonicalize(&self.root) else {
            return 0;
        };
        for p in [&imgs.full, &imgs.crop, &imgs.thumb] {
            if p.is_empty() {
                continue;
            }
            if let Ok(real) = std::fs::canonicalize(p) {
                if real.starts_with(&root) {
                    freed += std::fs::metadata(&real).map(|m| m.len()).unwrap_or(0);
                    let _ = std::fs::remove_file(&real);
                }
            }
        }
        if let Some(dir) = self.session_dir(session_id) {
            let _ = std::fs::remove_dir(&dir); // only succeeds when empty
        }
        freed
    }

    /// Remove screenshot folders that no session references (after a crash or manual edits).
    pub fn sweep_orphans(&self) -> usize {
        let referenced: std::collections::HashSet<PathBuf> = self
            .db
            .all_image_paths()
            .into_iter()
            .filter_map(|p| std::fs::canonicalize(p).ok())
            .collect();
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return 0;
        };
        let mut removed = 0;
        for e in entries.flatten() {
            let dir = e.path();
            if !dir.is_dir() {
                continue;
            }
            let used = std::fs::read_dir(&dir)
                .map(|it| {
                    it.flatten().any(|f| {
                        std::fs::canonicalize(f.path()).is_ok_and(|p| referenced.contains(&p))
                    })
                })
                .unwrap_or(false);
            if !used && std::fs::remove_dir_all(&dir).is_ok() {
                removed += 1;
            }
        }
        removed
    }
}

fn load_bounded(p: &Path) -> Option<DynamicImage> {
    crate::images::open_bounded(p)
}

fn write_jpeg(img: &DynamicImage, max_side: u32, out: &Path) -> std::io::Result<String> {
    let (w, h) = img.dimensions();
    let long = w.max(h).max(1);
    let img = if long > max_side {
        let r = max_side as f32 / long as f32;
        img.resize(
            ((w as f32 * r).round() as u32).max(1),
            ((h as f32 * r).round() as u32).max(1),
            image::imageops::FilterType::Triangle,
        )
    } else {
        img.clone()
    };
    let rgb = DynamicImage::ImageRgb8(img.to_rgb8());
    let tmp = out.with_extension("jpg.part");
    {
        let mut f = std::io::BufWriter::new(std::fs::File::create(&tmp)?);
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut f, STORED_QUALITY);
        enc.encode_image(&rgb).map_err(std::io::Error::other)?;
    }
    std::fs::rename(&tmp, out)?;
    Ok(out.display().to_string())
}

fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|e| {
            let p = e.path();
            match e.file_type() {
                Ok(t) if t.is_dir() => dir_size(&p),
                Ok(t) if t.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
                _ => 0,
            }
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, Arc<Db>, Arc<HistoryStore>) {
        let d = tempfile::tempdir().unwrap();
        let db = Arc::new(Db::open(&d.path().join("h.db")).unwrap());
        let store = Arc::new(HistoryStore::new(Arc::clone(&db), d.path()));
        (d, db, store)
    }

    fn png(dir: &Path, name: &str, w: u32, h: u32) -> PathBuf {
        let p = dir.join(name);
        let mut img = image::RgbImage::new(w, h);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x ^ y) % 256) as u8]);
        }
        img.save(&p).unwrap();
        p
    }

    fn session(db: &Db, id: &str) {
        db.create_session(id, "opencode", "m", &serde_json::json!({}), "t")
            .unwrap();
        let m = db.add_message(id, "assistant", "", "streaming").unwrap();
        db.finish_message(m, "answer", "done", 1, "").unwrap();
    }

    const SID: &str = "3f1c2a9e-1111-4a2b-9c3d-000000000001";

    #[test]
    fn saves_full_crop_and_thumbnail() {
        let (d, db, store) = setup();
        session(&db, SID);
        let full = png(d.path(), "f.png", 2560, 1440);
        let crop = png(d.path(), "c.png", 600, 400);
        let imgs = store
            .save_now(&SaveRequest {
                session_id: SID.into(),
                full: Some(full),
                crop: Some(crop),
                skip: false,
            })
            .unwrap();
        for p in [&imgs.full, &imgs.crop, &imgs.thumb] {
            assert!(Path::new(p).is_file(), "{p}");
        }
        let thumb = image::open(&imgs.thumb).unwrap();
        assert!(thumb.width().max(thumb.height()) <= THUMB_MAX_SIDE);
        let full = image::open(&imgs.full).unwrap();
        assert!(full.width() <= STORED_FULL_MAX_SIDE);
        let list = db.history(&crate::db::HistoryFilter {
            limit: 10,
            ..Default::default()
        });
        assert_eq!(list[0].thumb_path, imgs.thumb);
    }

    #[test]
    fn skip_and_privacy_settings_store_nothing() {
        let (d, db, store) = setup();
        session(&db, SID);
        let full = png(d.path(), "f.png", 100, 100);
        let off = PrivacySettings {
            save_screenshots: false,
            ..Default::default()
        };
        store.save_in_background(
            SaveRequest {
                session_id: SID.into(),
                full: Some(full.clone()),
                crop: None,
                skip: false,
            },
            off,
        );
        store.save_in_background(
            SaveRequest {
                session_id: SID.into(),
                full: Some(full),
                crop: None,
                skip: true,
            },
            PrivacySettings::default(),
        );
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(store.usage_bytes(), 0);
    }

    #[test]
    fn cap_removes_oldest_unpinned_screenshots_first() {
        let (d, db, store) = setup();
        let ids = [
            "00000000-0000-4000-8000-000000000001",
            "00000000-0000-4000-8000-000000000002",
            "00000000-0000-4000-8000-000000000003",
        ];
        for (i, id) in ids.iter().enumerate() {
            session(&db, id);
            let f = png(d.path(), &format!("f{i}.png"), 1200, 900);
            store
                .save_now(&SaveRequest {
                    session_id: (*id).into(),
                    full: Some(f),
                    crop: None,
                    skip: false,
                })
                .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        db.set_pinned(ids[0], true).unwrap();
        let one = store.usage_bytes() / 3;
        let removed = store.enforce_cap(one + one / 2);
        assert!(removed >= 1);
        assert!(store.usage_bytes() <= one + one / 2);
        // The pinned (oldest) one keeps its screenshot; the next-oldest unpinned loses it first.
        assert!(!db.session_images(ids[0]).unwrap().full.is_empty());
        assert!(db.session_images(ids[1]).unwrap().full.is_empty());
        // The session text is kept.
        assert!(db.session(ids[1]).is_some());
    }

    #[test]
    fn delete_removes_rows_and_files_and_delete_all_clears_everything() {
        let (d, db, store) = setup();
        session(&db, SID);
        let f = png(d.path(), "f.png", 300, 200);
        let imgs = store
            .save_now(&SaveRequest {
                session_id: SID.into(),
                full: Some(f.clone()),
                crop: None,
                skip: false,
            })
            .unwrap();
        store.delete(SID).unwrap();
        assert!(db.session(SID).is_none());
        assert!(!Path::new(&imgs.full).exists());
        assert!(!store.session_dir(SID).unwrap().exists());

        session(&db, SID);
        store
            .save_now(&SaveRequest {
                session_id: SID.into(),
                full: Some(f),
                crop: None,
                skip: false,
            })
            .unwrap();
        store.delete_all().unwrap();
        assert!(db.history(&Default::default()).is_empty());
        assert_eq!(store.usage_bytes(), 0);
        assert!(db.list_session_summaries("answer", 10).is_empty());
    }

    #[test]
    fn files_outside_the_store_are_never_deleted() {
        let (d, db, store) = setup();
        session(&db, SID);
        let outside = png(d.path(), "user-file.png", 50, 50);
        db.set_session_images(
            SID,
            &SessionImages {
                full: outside.display().to_string(),
                crop: String::new(),
                thumb: String::new(),
            },
        )
        .unwrap();
        store.delete(SID).unwrap();
        assert!(
            outside.is_file(),
            "a file the Linux daemon pointed to must survive"
        );
    }

    #[test]
    fn retention_deletes_old_unpinned_sessions_only() {
        let (_d, db, store) = setup();
        session(&db, SID);
        assert_eq!(store.apply_retention(0), 0);
        assert_eq!(store.apply_retention(30), 0);
        assert!(db.session(SID).is_some());
    }

    #[test]
    fn bad_session_ids_cannot_name_other_folders() {
        let (_d, _db, store) = setup();
        assert!(store.session_dir("../etc").is_none());
        assert!(store.session_dir("a/b").is_none());
        assert!(store.session_dir(SID).is_some());
    }

    #[test]
    fn orphan_folders_are_swept() {
        let (d, _db, store) = setup();
        let orphan = d.path().join(HISTORY_DIR).join("dead-0000");
        std::fs::create_dir_all(&orphan).unwrap();
        std::fs::write(orphan.join("full.jpg"), b"x").unwrap();
        assert_eq!(store.sweep_orphans(), 1);
        assert!(!orphan.exists());
    }
}
