//! The outline the main editor publishes for the standalone outline panel.
//!
//! The panel is a separate WebView, so it cannot read the editor's DOM. The main editor
//! debounces its headings and pushes them here; the panel asks for the last snapshot when it
//! opens and then follows `outline-changed`. Only the newest outline is kept — this is a live
//! mirror, not a history.
use serde::{Deserialize, Serialize};
use std::sync::{Mutex, MutexGuard};

/// One heading of the published outline. `line` is 1-based, matching `doc-jump`.
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct OutlineEntry {
    /// Heading depth, `1` for the top level.
    pub level: u32,
    pub title: String,
    pub line: usize,
}

/// The cached outline plus the heading that is currently being edited.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
pub struct CachedOutline {
    pub doc_id: Option<i64>,
    /// Display name of the document the outline belongs to, shown above the panel's list.
    pub doc_title: String,
    pub items: Vec<OutlineEntry>,
    /// Index into `items`, or `-1` when the cursor is not inside a heading.
    pub active_index: i32,
}

/// Managed state holding the last outline a main editor published.
#[derive(Default)]
pub struct OutlineCache(Mutex<CachedOutline>);

impl OutlineCache {
    fn lock(&self) -> MutexGuard<'_, CachedOutline> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn store(
        &self,
        doc_id: i64,
        doc_title: String,
        items: Vec<OutlineEntry>,
        active_index: i32,
    ) -> CachedOutline {
        let mut cached = self.lock();
        cached.doc_id = Some(doc_id);
        cached.doc_title = doc_title;
        cached.items = items;
        cached.active_index = active_index;
        cached.clone()
    }

    pub fn get(&self) -> CachedOutline {
        self.lock().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cache_keeps_only_the_newest_outline() {
        let cache = OutlineCache::default();
        assert_eq!(cache.get(), CachedOutline::default());
        let first = cache.store(
            7,
            "第一章".to_owned(),
            vec![OutlineEntry {
                level: 1,
                title: "第一章".into(),
                line: 1,
            }],
            0,
        );
        assert_eq!(first.doc_id, Some(7));
        assert_eq!(first.doc_title, "第一章");
        assert_eq!(cache.get().items.len(), 1);
        cache.store(9, "夜渡".to_owned(), Vec::new(), -1);
        let latest = cache.get();
        assert_eq!(latest.doc_id, Some(9));
        // The title follows the document: a newer snapshot replaces the older name wholesale.
        assert_eq!(latest.doc_title, "夜渡");
        assert!(latest.items.is_empty());
        assert_eq!(latest.active_index, -1);
    }
}
