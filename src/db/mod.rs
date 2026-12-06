//! Domain repositories over the QuanY SQLite library.
//!
//! Raw SQL used to be spread across `storage`, `windows`, `session`, `lifecycle`, `commands`,
//! `bridge`, `files` and `document_watch`, which made every schema change a crate-wide grep.
//! Each submodule below owns one area of the schema and nothing else:
//!
//! * [`documents`] — `documents`, `draft_pieces`, `stage_receipts`, `document_sync`, and the
//!   `window_tabs` predicates that decide whether a viewport may write.
//! * [`prefs`] — `prefs`, plus the one [`prefs::validate`] gate every preference write passes.
//! * [`history`] — `closed_history`, what `Ctrl+Shift+T` pops from.
//! * [`snapshots`] — `layout_snapshots`, both named and automatic.
//!
//! [`crate::storage`] stays the thin entry point: it owns the connection, the writer lock, the
//! schema and the migrations, and re-exports these repositories so existing call sites keep
//! reading as `storage::document_summary(..)`.
pub mod documents;
pub mod history;
pub mod prefs;
pub mod snapshots;

use serde::{Deserialize, Serialize};

pub use documents::{Document, DocumentSummary, Place, StageDocument, StageResult};
pub use snapshots::LayoutSnapshotSummary;

/// Interface density, persisted as a wire value rather than a raw factor.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum UiScale {
    Compact,
    #[default]
    Standard,
    Comfortable,
    Large,
}

impl UiScale {
    pub fn factor(self) -> f64 {
        match self {
            Self::Compact => 0.9,
            Self::Standard => 1.0,
            Self::Comfortable => 1.15,
            Self::Large => 1.3,
        }
    }
}
