//! Shared ask-pipeline types: what triggered an ask, what context was gathered, and the
//! options the user picked. Platform crates fill these in; the planner and prompt builder read
//! them.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::config::{ContextProfile, Effort, OutputStyle};
use crate::doc_context::CHARS_PER_TOKEN;

/// Rectangle in physical screen pixels (virtual desktop coordinates).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScreenRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl ScreenRect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn right(&self) -> i32 {
        self.x + self.width
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.height
    }

    pub fn area(&self) -> i64 {
        i64::from(self.width.max(0)) * i64::from(self.height.max(0))
    }

    pub fn intersection(&self, other: &Self) -> Option<Self> {
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let r = self.right().min(other.right());
        let b = self.bottom().min(other.bottom());
        (r > x && b > y).then(|| Self::new(x, y, r - x, b - y))
    }

    pub fn contains_point(&self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppCategory {
    Browser,
    Mail,
    Document,
    Office,
    Code,
    Terminal,
    Chat,
    FileManager,
    #[default]
    Other,
}

/// The app the doubt came from.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AppInfo {
    pub process_name: String,
    pub exe_path: String,
    pub window_title: String,
    pub category: AppCategory,
}

/// What started an ask.
#[derive(Debug, Clone, PartialEq)]
pub enum Trigger {
    /// Text selected in an app, then the Ask AI chip clicked.
    TextSelection {
        text: String,
        bounds: Option<ScreenRect>,
        app: AppInfo,
    },
    /// A screenshot region picked in the capture overlay.
    RegionShot {
        full_image: PathBuf,
        crop_image: Option<PathBuf>,
        region: ScreenRect,
        app: AppInfo,
    },
    /// Quick-ask hotkey with a typed question.
    QuickAsk { question: String, app: AppInfo },
}

impl Trigger {
    pub fn app(&self) -> &AppInfo {
        match self {
            Self::TextSelection { app, .. }
            | Self::RegionShot { app, .. }
            | Self::QuickAsk { app, .. } => app,
        }
    }

    /// Where the doubt is on screen; the answer window is placed next to it.
    pub fn doubt_rect(&self) -> Option<ScreenRect> {
        match self {
            Self::TextSelection { bounds, .. } => *bounds,
            Self::RegionShot { region, .. } => Some(*region),
            Self::QuickAsk { .. } => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextSource {
    Selection,
    Accessibility,
    ActiveFile,
    Browser,
    Mail,
    WindowList,
    Screenshot,
    Memory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sensitivity {
    #[default]
    Normal,
    /// May contain personal data (mail, chat); redaction must run before sending.
    Personal,
    /// Must never leave the machine.
    Blocked,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ContextPayload {
    Text(String),
    Image(PathBuf),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContextItem {
    pub source: ContextSource,
    pub label: String,
    /// Higher is more important; the budget keeps the highest first.
    pub priority: u8,
    pub payload: ContextPayload,
    pub sensitivity: Sensitivity,
}

impl ContextItem {
    pub fn text(
        source: ContextSource,
        label: impl Into<String>,
        priority: u8,
        text: impl Into<String>,
    ) -> Self {
        Self {
            source,
            label: label.into(),
            priority,
            payload: ContextPayload::Text(text.into()),
            sensitivity: Sensitivity::Normal,
        }
    }

    pub fn image(
        source: ContextSource,
        label: impl Into<String>,
        priority: u8,
        path: PathBuf,
    ) -> Self {
        Self {
            source,
            label: label.into(),
            priority,
            payload: ContextPayload::Image(path),
            sensitivity: Sensitivity::Normal,
        }
    }

    /// Text tokens this item costs (images are budgeted separately).
    pub fn token_estimate(&self) -> usize {
        match &self.payload {
            ContextPayload::Text(t) => t.chars().count().div_ceil(CHARS_PER_TOKEN),
            ContextPayload::Image(_) => 0,
        }
    }
}

/// Context gathered for one ask, after the budget was applied.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ContextBundle {
    pub items: Vec<ContextItem>,
    /// Sources dropped to stay within budget, for the "what was sent" view.
    pub dropped: Vec<ContextSource>,
}

impl ContextBundle {
    /// Keep items by priority until the text budget is spent. Blocked items are always dropped.
    /// Images are kept up to `max_images`. Original order is preserved for the kept items.
    pub fn with_budget(items: Vec<ContextItem>, text_budget: usize, max_images: usize) -> Self {
        let mut order: Vec<usize> = (0..items.len()).collect();
        order.sort_by_key(|&i| std::cmp::Reverse(items[i].priority));
        let mut keep = vec![false; items.len()];
        let (mut tokens, mut images) = (0usize, 0usize);
        let mut dropped = Vec::new();
        for i in order {
            let item = &items[i];
            let fits = match (&item.sensitivity, &item.payload) {
                (Sensitivity::Blocked, _) => false,
                (_, ContextPayload::Image(_)) => images < max_images,
                (_, ContextPayload::Text(_)) => tokens + item.token_estimate() <= text_budget,
            };
            if fits {
                keep[i] = true;
                match item.payload {
                    ContextPayload::Image(_) => images += 1,
                    ContextPayload::Text(_) => tokens += item.token_estimate(),
                }
            } else {
                dropped.push(item.source);
            }
        }
        let items = items
            .into_iter()
            .zip(keep)
            .filter_map(|(item, k)| k.then_some(item))
            .collect();
        Self { items, dropped }
    }

    pub fn text_tokens(&self) -> usize {
        self.items.iter().map(ContextItem::token_estimate).sum()
    }
}

/// What the user picked for this ask (overlay toolbar or settings defaults).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskOptions {
    pub provider_id: String,
    pub model_id: String,
    pub effort: Effort,
    pub style: OutputStyle,
    pub profile: ContextProfile,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_item(source: ContextSource, priority: u8, chars: usize) -> ContextItem {
        ContextItem::text(source, "t", priority, "x".repeat(chars))
    }

    #[test]
    fn budget_keeps_highest_priority_and_original_order() {
        let items = vec![
            text_item(ContextSource::WindowList, 1, 400),
            text_item(ContextSource::Selection, 9, 400),
            text_item(ContextSource::ActiveFile, 5, 400),
        ];
        let b = ContextBundle::with_budget(items, 200, 2);
        let kept: Vec<_> = b.items.iter().map(|i| i.source).collect();
        assert_eq!(
            kept,
            vec![ContextSource::Selection, ContextSource::ActiveFile]
        );
        assert_eq!(b.dropped, vec![ContextSource::WindowList]);
        assert!(b.text_tokens() <= 200);
    }

    #[test]
    fn blocked_items_never_survive() {
        let mut secret = text_item(ContextSource::Mail, 10, 4);
        secret.sensitivity = Sensitivity::Blocked;
        let b = ContextBundle::with_budget(vec![secret], 10_000, 2);
        assert!(b.items.is_empty());
        assert_eq!(b.dropped, vec![ContextSource::Mail]);
    }

    #[test]
    fn images_are_capped_separately() {
        let items = (0..3)
            .map(|i| {
                ContextItem::image(
                    ContextSource::Screenshot,
                    "img",
                    5,
                    PathBuf::from(format!("{i}.jpg")),
                )
            })
            .collect();
        let b = ContextBundle::with_budget(items, 0, 2);
        assert_eq!(b.items.len(), 2);
    }

    #[test]
    fn rect_intersection() {
        let a = ScreenRect::new(0, 0, 100, 100);
        assert_eq!(
            a.intersection(&ScreenRect::new(50, 50, 100, 100)),
            Some(ScreenRect::new(50, 50, 50, 50))
        );
        assert_eq!(a.intersection(&ScreenRect::new(100, 0, 10, 10)), None);
    }

    #[test]
    fn region_shot_doubt_rect_is_the_region() {
        let t = Trigger::RegionShot {
            full_image: "f.jpg".into(),
            crop_image: None,
            region: ScreenRect::new(10, 20, 30, 40),
            app: AppInfo::default(),
        };
        assert_eq!(t.doubt_rect(), Some(ScreenRect::new(10, 20, 30, 40)));
    }
}
