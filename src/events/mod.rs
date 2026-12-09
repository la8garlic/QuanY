//! Out-of-process plugin plumbing: a fan-out event bus for external subscribers and the
//! plain-text status bar slot registry.
//!
//! The event *plumbing* lives here; the document-specific broadcasts live in [`emit`], so this
//! module stays free of the editor's domain types.
//!
//! Neither type ever carries document body text. `BridgeEvent::Activity` reports character
//! *counts* only, so a local monitoring tool cannot read an unpublished manuscript from the
//! stream. Publishing is fire-and-forget: `emit` never blocks, never reports an error and
//! never applies backpressure, so a slow or dead subscriber can never stall an editor write.
pub mod emit;

use quany_protocol::{BridgeEvent, Failure, StatusSlot};
use std::{
    collections::BTreeMap,
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter, Manager};
use tokio::{
    sync::broadcast::{Receiver, Sender},
    task::AbortHandle,
};

/// Tauri event carrying the current slot list to every open window.
const CHANGED: &str = "external-status-changed";
/// Ring capacity of the internal broadcast channel. A subscriber that falls this far behind
/// is told it lagged rather than being allowed to slow the editor down.
const CAPACITY: usize = 256;
/// Upper bound on how many distinct sources may hold a slot at once.
const MAX_SLOTS: usize = 4;
/// Upper bound on slot text length, counted in Unicode scalar values.
const MAX_TEXT: usize = 64;
/// Longest lifetime a slot may request, in seconds.
const MAX_TTL: u64 = 3600;
/// Lifetime applied when a caller does not ask for one.
const DEFAULT_TTL: u64 = 30;

/// Milliseconds since the Unix epoch, or `0` if the system clock is set before it.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// Fan-out hub for [`BridgeEvent`]s. Cloning shares the same channel.
#[derive(Clone)]
pub struct EventBus(Sender<BridgeEvent>);

impl EventBus {
    pub fn new() -> Self {
        Self(Sender::new(CAPACITY))
    }

    /// Publish an event. Never blocks, never fails and never applies backpressure: with no
    /// subscribers the event is dropped, and a slow subscriber loses the oldest events.
    pub fn emit(&self, event: BridgeEvent) {
        let _ = self.0.send(event);
    }

    pub fn subscribe(&self) -> Receiver<BridgeEvent> {
        self.0.subscribe()
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}

/// One slot as handed to the frontend. Plain text only; no markup can be injected.
///
/// Re-exported from the protocol crate so the front end, the RPC path and the event stream
/// all describe a slot with exactly one type.
pub type StatusSlotItem = StatusSlot;

struct Entry {
    text: String,
    expires_at: Instant,
}

/// The slot table plus the expiry task each source currently owns.
#[derive(Default)]
struct Registry {
    slots: BTreeMap<String, Entry>,
    /// At most one pending reaper per source. `set` and `clear` abort the previous one before
    /// storing a new handle, so a source that updates every second keeps a single timer instead
    /// of a task per update, each of which would have slept for up to an hour.
    timers: BTreeMap<String, tokio::task::AbortHandle>,
}

/// Registry of plain-text status bar slots owned by external processes.
#[derive(Default)]
pub struct StatusSlots {
    registry: Mutex<Registry>,
    /// Serialises emissions so out-of-order `StatusChanged` frames can never leave stale text.
    emit_lock: Mutex<()>,
}

impl StatusSlots {
    pub fn new() -> Self {
        Self::default()
    }

    /// Current slots in source order, after dropping anything that has expired.
    pub fn list(&self) -> Vec<StatusSlotItem> {
        let mut registry = self.lock();
        let Registry { slots, timers } = &mut *registry;
        prune(slots);
        forget_timers(slots, timers);
        snapshot(slots)
    }

    /// Validate and store one slot without touching the Tauri side. Only the tests need this
    /// seam; the bridge always goes through [`Self::set`] so the frontend is notified.
    #[cfg(test)]
    pub fn apply(
        &self,
        source: &str,
        text: Option<&str>,
        ttl_secs: Option<u64>,
    ) -> Result<Vec<StatusSlotItem>, Failure> {
        let mut registry = self.lock();
        let Registry { slots, .. } = &mut *registry;
        let validated = validate_write(source, text, ttl_secs)?;
        prune(slots);
        apply_write(slots, source, validated)?;
        Ok(snapshot(slots))
    }

    /// Store one slot, tell the frontend, and schedule the reaper for its expiry.
    pub fn set(
        &self,
        app: &AppHandle,
        source: &str,
        text: Option<&str>,
        ttl_secs: Option<u64>,
    ) -> Result<Vec<StatusSlotItem>, Failure> {
        let _emit_guard = self.lock_emit();
        let mut registry = self.lock();
        let Registry { slots, timers } = &mut *registry;
        let validated = validate_write(source, text, ttl_secs)?;
        prune(slots);
        let stored = apply_write(slots, source, validated)?;
        let items = snapshot(slots);
        // Whatever this source had pending is now wrong: its expiry has just moved, or its slot
        // is gone altogether. `abort` is a synchronous, non-blocking call, so it is safe under
        // the lock and can never deadlock against the task it cancels.
        if let Some(previous) = timers.remove(source) {
            previous.abort();
        }
        if let Some(expires_at) = stored {
            let handle = app.clone();
            let reaper = tauri::async_runtime::spawn(async move {
                tokio::time::sleep(expires_at.saturating_duration_since(Instant::now())).await;
                prune_and_emit(&handle);
            });
            // Tauri's `JoinHandle` is a wrapper; the inner tokio handle is what exposes a
            // detachable `AbortHandle`, and dropping the join handle leaves the task running.
            timers.insert(source.to_owned(), reaper.inner().abort_handle());
        }
        drop(registry);
        emit(app, &items);
        Ok(items)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.registry
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_emit(&self) -> std::sync::MutexGuard<'_, ()> {
        self.emit_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Drop expired entries and report whether the visible list actually changed, so an idle
/// reaper never wakes the frontend for nothing.
fn prune_and_emit(app: &AppHandle) {
    let slots = app.state::<StatusSlots>();
    let _emit_guard = slots.lock_emit();
    let mut registry = slots.lock();
    let Registry { slots, timers } = &mut *registry;
    let changed = prune(slots);
    forget_timers(slots, timers);
    let items = snapshot(slots);
    drop(registry);
    if changed {
        emit(app, &items);
    }
}

/// Release the handles of sources that no longer hold a slot. Dropping an `AbortHandle` does not
/// cancel anything — the task has already done its job — it only stops the table growing with
/// one dead entry per source name the editor has ever seen.
fn forget_timers(slots: &BTreeMap<String, Entry>, timers: &mut BTreeMap<String, AbortHandle>) {
    timers.retain(|source, _| slots.contains_key(source));
}

/// Tell the front end and every bridge subscriber about a real change.
fn emit(app: &AppHandle, items: &[StatusSlotItem]) {
    if let Err(error) = app.emit(CHANGED, items) {
        eprintln!("QuanY external status: {error}");
    }
    app.state::<EventBus>().emit(BridgeEvent::StatusChanged {
        ts_ms: now_ms(),
        slots: items.to_vec(),
    });
}

fn prune(slots: &mut BTreeMap<String, Entry>) -> bool {
    let now = Instant::now();
    let before = slots.len();
    slots.retain(|_, entry| entry.expires_at > now);
    slots.len() != before
}

fn snapshot(slots: &BTreeMap<String, Entry>) -> Vec<StatusSlotItem> {
    slots
        .iter()
        .map(|(source, entry)| StatusSlotItem {
            source: source.clone(),
            text: entry.text.clone(),
        })
        .collect()
}
enum ValidatedWrite {
    Clear,
    Set { text: String, ttl_secs: u64 },
}

fn validate_write(
    source: &str,
    text: Option<&str>,
    ttl_secs: Option<u64>,
) -> Result<ValidatedWrite, Failure> {
    if !valid_source(source) {
        return Err(Failure::new(
            "invalid_request",
            "A status slot source must match ^[a-z0-9][a-z0-9_-]{0,31}$",
        ));
    }
    let text = match text.map(sanitize) {
        Some(text) if !text.is_empty() => text,
        _ => return Ok(ValidatedWrite::Clear),
    };
    if text.chars().count() > MAX_TEXT {
        return Err(Failure::new(
            "invalid_request",
            format!("Status slot text is limited to {MAX_TEXT} characters"),
        ));
    }
    let ttl = ttl_secs.unwrap_or(DEFAULT_TTL);
    if !(1..=MAX_TTL).contains(&ttl) {
        return Err(Failure::new(
            "invalid_request",
            format!("ttl_secs must be between 1 and {MAX_TTL}"),
        ));
    }
    Ok(ValidatedWrite::Set {
        text,
        ttl_secs: ttl,
    })
}

/// Apply one validated write. Returns the expiry instant when a slot was stored, `None` when the
/// call cleared one.
fn apply_write(
    slots: &mut BTreeMap<String, Entry>,
    source: &str,
    validated: ValidatedWrite,
) -> Result<Option<Instant>, Failure> {
    let ValidatedWrite::Set { text, ttl_secs } = validated else {
        slots.remove(source);
        return Ok(None);
    };
    if slots.len() >= MAX_SLOTS && !slots.contains_key(source) {
        return Err(Failure::new(
            "invalid_request",
            format!("At most {MAX_SLOTS} status slot sources may be active"),
        ));
    }
    let expires_at = Instant::now() + Duration::from_secs(ttl_secs);
    slots.insert(source.to_owned(), Entry { text, expires_at });
    Ok(Some(expires_at))
}

/// Fold every control character into a space and trim the ends, so a slot can never break
/// the single-line status bar or smuggle in a terminal escape.
fn sanitize(text: &str) -> String {
    text.chars()
        .map(|unit| if unit.is_control() { ' ' } else { unit })
        .collect::<String>()
        .trim()
        .to_owned()
}

/// One safe identifier, shared by status slots and agent-authored patch sources so both surfaces
/// accept exactly the same slugs and nothing that could smuggle markup or a control character.
pub(crate) fn valid_source(source: &str) -> bool {
    let mut bytes = source.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    (first.is_ascii_lowercase() || first.is_ascii_digit())
        && source.len() <= 32
        && bytes.all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_' || byte == b'-'
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use quany_protocol::EventTopic;
    use tokio::sync::broadcast::error::TryRecvError;

    /// A fixed timestamp keeps comparisons deterministic; `now_ms` is covered separately.
    fn activity(doc_version: u64) -> BridgeEvent {
        BridgeEvent::Activity {
            ts_ms: 1_700_000_000_000,
            window_id: "editor-1".into(),
            doc_id: 1,
            inserted_chars: 1,
            deleted_utf16: 0,
            doc_version,
        }
    }

    #[test]
    fn a_slow_subscriber_lags_without_blocking_the_sender() {
        let bus = EventBus::new();
        let mut receiver = bus.subscribe();
        let published = CAPACITY as u64 * 4;
        // Far more than the ring capacity, with nobody draining the receiver.
        for version in 0..published {
            bus.emit(activity(version));
        }
        // Emitting never blocked or failed, and the oldest events were dropped.
        match receiver.try_recv() {
            Err(TryRecvError::Lagged(dropped)) => {
                assert_eq!(dropped, published - CAPACITY as u64);
            }
            other => panic!("expected a lagged receiver, got {other:?}"),
        }
        // The ring kept exactly the newest CAPACITY events.
        assert_eq!(
            receiver.try_recv().expect("a retained event"),
            activity(published - CAPACITY as u64)
        );
    }

    #[test]
    fn emitting_without_subscribers_is_silent() {
        let bus = EventBus::new();
        bus.emit(activity(1));
        let mut receiver = bus.subscribe();
        bus.emit(activity(2));
        assert_eq!(receiver.try_recv().expect("a fresh event"), activity(2));
        assert!(matches!(receiver.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn every_subscriber_sees_every_event() {
        let bus = EventBus::new();
        let mut first = bus.subscribe();
        let mut second = bus.subscribe();
        bus.emit(activity(1));
        assert_eq!(first.try_recv().expect("first"), activity(1));
        assert_eq!(second.try_recv().expect("second"), activity(1));
    }

    #[test]
    fn now_ms_is_a_plausible_wall_clock() {
        // Later than 2020-01-01, so a clock set before the epoch would be caught.
        assert!(now_ms() > 1_577_836_800_000);
    }

    fn text_of(items: &[StatusSlotItem], source: &str) -> String {
        items
            .iter()
            .find(|item| item.source == source)
            .map(|item| item.text.clone())
            .unwrap_or_else(|| panic!("no slot for {source}"))
    }

    #[test]
    fn source_identifiers_are_validated() {
        // A fresh registry per case keeps the four-slot ceiling out of the way.
        for good in ["a", "0", "typing-speed", "a_b-9", &"x".repeat(32)] {
            assert!(
                StatusSlots::new().apply(good, Some("ok"), Some(30)).is_ok(),
                "rejected {good}"
            );
        }
        for bad in [
            "",
            "-lead",
            "_lead",
            "Upper",
            "sp ace",
            "dot.dot",
            "斜",
            &"x".repeat(33),
        ] {
            let failure = StatusSlots::new()
                .apply(bad, Some("ok"), Some(30))
                .expect_err("an invalid source is rejected");
            assert_eq!(failure.error, "invalid_request", "accepted {bad}");
        }
    }

    #[test]
    fn text_is_length_limited_and_control_characters_are_folded() {
        let slots = StatusSlots::new();
        let exact = "字".repeat(MAX_TEXT);
        assert_eq!(
            text_of(
                &slots.apply("a", Some(&exact), Some(30)).expect("64 chars"),
                "a"
            ),
            exact
        );
        // The limit counts Unicode scalar values, so 64 CJK characters are accepted.
        let too_long = "字".repeat(MAX_TEXT + 1);
        let failure = slots
            .apply("b", Some(&too_long), Some(30))
            .expect_err("65 chars");
        assert_eq!(failure.error, "invalid_request");

        let folded = slots
            .apply("c", Some("  今日\n\t2,450 字 · 68 字/分\r\n "), Some(30))
            .expect("control characters");
        assert_eq!(text_of(&folded, "c"), "今日  2,450 字 · 68 字/分");
        assert!(!text_of(&folded, "c").chars().any(char::is_control));
    }

    /// Clearing one source removes only its own slot; the other sources keep theirs.
    #[test]
    fn clearing_one_source_leaves_the_others() {
        let slots = StatusSlots::new();
        for (source, text) in [("alpha", "a"), ("beta", "b"), ("gamma", "c")] {
            slots.apply(source, Some(text), Some(30)).expect("set");
        }
        let remaining = slots.apply("beta", None, None).expect("clear");
        assert_eq!(
            remaining
                .iter()
                .map(|item| item.source.as_str())
                .collect::<Vec<_>>(),
            ["alpha", "gamma"]
        );
        // The slot really is gone from the registry, not merely hidden from this answer.
        assert_eq!(slots.list().len(), 2);
        assert!(slots.list().iter().all(|item| item.source != "beta"));
    }

    #[test]
    fn blank_text_clears_a_slot_and_absent_text_is_a_no_op() {
        let slots = StatusSlots::new();
        assert_eq!(
            slots.apply("a", Some("今日 1 字"), Some(30)).expect("set")[0].text,
            "今日 1 字"
        );
        assert!(slots
            .apply("a", Some("   \n\t "), Some(30))
            .expect("blank")
            .is_empty());
        assert!(slots.apply("a", None, Some(30)).expect("none").is_empty());
        // Clearing an unknown source is not an error.
        assert!(slots
            .apply("ghost", None, Some(30))
            .expect("unknown")
            .is_empty());
    }

    #[test]
    fn at_most_four_sources_may_hold_a_slot() {
        let slots = StatusSlots::new();
        for source in ["a", "b", "c", "d"] {
            assert!(slots.apply(source, Some("ok"), Some(30)).is_ok());
        }
        let failure = slots
            .apply("e", Some("ok"), Some(30))
            .expect_err("a fifth source is rejected");
        assert_eq!(failure.error, "invalid_request");
        // Refreshing an existing source still works at the limit.
        assert_eq!(
            slots
                .apply("a", Some("still ok"), Some(30))
                .expect("refresh")
                .len(),
            4
        );
        // Freeing one makes room again.
        assert!(slots.apply("a", None, Some(30)).expect("clear").len() == 3);
        assert!(slots.apply("e", Some("ok"), Some(30)).is_ok());
    }

    #[test]
    fn ttl_is_bounded() {
        let slots = StatusSlots::new();
        assert!(slots.apply("a", Some("ok"), None).is_ok(), "default ttl");
        assert!(slots.apply("a", Some("ok"), Some(1)).is_ok());
        assert!(slots.apply("a", Some("ok"), Some(MAX_TTL)).is_ok());
        for bad in [0, MAX_TTL + 1, u64::MAX] {
            let failure = slots
                .apply("a", Some("ok"), Some(bad))
                .expect_err("an out-of-range ttl is rejected");
            assert_eq!(failure.error, "invalid_request");
        }
    }

    #[test]
    fn expired_slots_are_reclaimed_and_count_towards_the_limit() {
        let slots = StatusSlots::new();
        for source in ["a", "b", "c", "d"] {
            slots.apply(source, Some("ok"), Some(30)).expect("set");
        }
        // Age one entry past its deadline; a real clock is not needed to prove the sweep.
        slots.lock().slots.get_mut("a").expect("slot a").expires_at =
            Instant::now() - Duration::from_secs(1);
        assert_eq!(
            slots
                .list()
                .iter()
                .map(|item| item.source.as_str())
                .collect::<Vec<_>>(),
            ["b", "c", "d"]
        );
        // The freed slot no longer counts against the limit.
        assert_eq!(
            slots.apply("e", Some("ok"), Some(30)).expect("fifth").len(),
            4
        );
    }

    #[test]
    fn slots_are_listed_in_stable_source_order() {
        let slots = StatusSlots::new();
        for source in ["zeta", "alpha", "mid"] {
            slots.apply(source, Some(source), Some(30)).expect("set");
        }
        let items = slots.list();
        assert_eq!(
            items,
            [
                StatusSlotItem {
                    source: "alpha".into(),
                    text: "alpha".into()
                },
                StatusSlotItem {
                    source: "mid".into(),
                    text: "mid".into()
                },
                StatusSlotItem {
                    source: "zeta".into(),
                    text: "zeta".into()
                },
            ]
        );
    }

    #[test]
    fn a_rejected_write_leaves_the_registry_untouched() {
        let slots = StatusSlots::new();
        slots.apply("a", Some("kept"), Some(30)).expect("set");
        slots.apply("expired", Some("gone"), Some(30)).expect("set");
        slots
            .lock()
            .slots
            .get_mut("expired")
            .expect("expired")
            .expires_at = Instant::now() - Duration::from_secs(1);
        assert!(slots
            .apply("a", Some(&"字".repeat(MAX_TEXT + 1)), Some(30))
            .is_err());
        assert!(slots.apply("Bad Source", Some("x"), Some(30)).is_err());
        assert!(slots.apply("a", Some("x"), Some(0)).is_err());
        // Invalid requests must not prune expired entries silently before rejecting.
        assert!(slots.lock().slots.contains_key("expired"));
        assert_eq!(slots.list()[0].text, "kept");
    }

    #[test]
    fn event_topics_map_to_the_expected_filter() {
        assert_eq!(activity(1).topic(), Some(EventTopic::Activity));
        assert_eq!(BridgeEvent::Lagged { dropped: 1 }.topic(), None);
    }
}
