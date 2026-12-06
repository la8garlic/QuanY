//! Reference cards: the light, always-on-top notes a reader tears out of a selection.
//!
//! A card is pure memory. It never enters the `windows` table, never flushes, never votes on
//! the exit policy and vanishes with its window, so the only state it owns is the excerpt the
//! front end cannot get back once the window is gone. Because that excerpt comes from a
//! selection the user made, it is capped here rather than trusted: 256 KiB is far more than a
//! card can display and keeps a runaway selection from pinning memory for the whole run.
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard},
};

/// Longest excerpt a card may hold, in bytes of UTF-8.
pub const EXCERPT_LIMIT: usize = 256 * 1024;
/// A card title ends up in a native title bar, so it stays a label rather than a paragraph.
const TITLE_LIMIT: usize = 128;
/// A card is a desktop note: more than this and the user has lost track of them anyway.
pub const MAX_CARDS: usize = 24;

/// The default and minimum card geometry, in logical pixels.
pub const CARD_WIDTH: f64 = 340.0;
pub const CARD_HEIGHT: f64 = 240.0;
pub const CARD_MIN_WIDTH: f64 = 240.0;
pub const CARD_MIN_HEIGHT: f64 = 160.0;

/// One torn-out excerpt, addressed by the label of the window that renders it.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReferenceCard {
    pub id: String,
    pub title: String,
    pub excerpt: String,
    /// The document the excerpt came from, as the editor labelled it (a path or a draft name).
    pub source_doc: String,
    /// 1-based line the excerpt starts on, matching `doc-jump`.
    pub line: usize,
}

impl ReferenceCard {
    /// Build a card, clipping both texts to what a note window can actually hold.
    pub fn new(id: String, title: String, excerpt: String, source_doc: String, line: usize) -> Self {
        Self {
            id,
            title: clip(title.trim(), TITLE_LIMIT),
            excerpt: clip(&excerpt, EXCERPT_LIMIT),
            source_doc,
            line,
        }
    }
}

/// Truncate to `limit` bytes without ever splitting a character.
pub fn clip(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_owned();
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// The cards currently torn out, keyed by window label. Destroying a window removes its entry,
/// so a closed card can never linger as an unreachable excerpt.
#[derive(Default)]
pub struct CardStore(Mutex<HashMap<String, ReferenceCard>>);

impl CardStore {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, ReferenceCard>> {
        self.0.lock().expect("reference cards lock poisoned")
    }

    pub fn insert(&self, card: ReferenceCard) {
        self.lock().insert(card.id.clone(), card);
    }

    pub fn get(&self, id: &str) -> Option<ReferenceCard> {
        self.lock().get(id).cloned()
    }

    pub fn remove(&self, id: &str) -> Option<ReferenceCard> {
        self.lock().remove(id)
    }

    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn clear(&self) {
        self.lock().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_clips_its_excerpt_and_title_on_character_boundaries() {
        let long = "泉".repeat(EXCERPT_LIMIT);
        let card = ReferenceCard::new(
            "ref-card-1".into(),
            "a".repeat(TITLE_LIMIT + 10),
            long,
            "草稿".into(),
            7,
        );
        // 256 KiB is not a multiple of three, so clipping a run of three-byte characters has to
        // stop one byte short rather than split the last one.
        assert_eq!(card.excerpt.len(), EXCERPT_LIMIT - 1);
        assert!(card.excerpt.len() <= EXCERPT_LIMIT);
        assert!(card.excerpt.chars().all(|unit| unit == '泉'));
        assert_eq!(card.title.len(), TITLE_LIMIT);
        // A short text is kept verbatim, and neither field gains or loses characters.
        let short = ReferenceCard::new("ref-card-2".into(), " 邻句 ".into(), "原文".into(), "d".into(), 1);
        assert_eq!(short.title, "邻句");
        assert_eq!(short.excerpt, "原文");
        // Clipping at a boundary that splits a three-byte character stops before it.
        assert_eq!(clip("泉涌", 4), "泉");
        assert_eq!(clip("泉涌", 6), "泉涌");
    }

    #[test]
    fn the_store_hands_a_card_back_and_drops_it_when_it_is_closed() {
        let store = CardStore::default();
        let card = ReferenceCard::new(
            "ref-card-3".into(),
            "设定".into(),
            "第一句。".into(),
            "C:/drafts/a.md".into(),
            12,
        );
        store.insert(card);
        let stored = store.get("ref-card-3").expect("the stored card");
        assert_eq!(stored.excerpt, "第一句。");
        assert_eq!(stored.line, 12);
        assert_eq!(store.len(), 1);
        assert!(store.remove("ref-card-3").is_some());
        assert!(store.get("ref-card-3").is_none());
        assert_eq!(store.len(), 0);
        assert!(store.remove("ref-card-3").is_none());
    }
}
