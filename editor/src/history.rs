//! Snapshot-based undo/redo over the encoded project document.
//!
//! Each frame the editor reports the current document bytes plus whether the interaction has
//! settled (no pointer button held, no text field focused). A change becomes an undo step only once
//! it settles, so a whole fader drag or typing session collapses into one step.

pub(crate) const MAX_STEPS: usize = 200;

/// Signature of an encoded document (equal bytes, equal signature): what "unsaved changes" compares.
pub(crate) fn doc_sig(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

#[derive(Default)]
pub(crate) struct History {
    undo: Vec<Vec<u8>>,
    redo: Vec<Vec<u8>>,
    /// The last settled document; the state an undo returns *from*.
    current: Vec<u8>,
    /// `doc_sig(current)`, kept in step with `current` (it only changes on reset / a recorded step /
    /// undo / redo), so the per-frame unsaved-changes marker costs nothing.
    current_sig: u64,
    /// When the live document was last encoded and compared ([`History::check_due`]).
    last_check: Option<std::time::Instant>,
    /// Input arrived somewhere `check_due` doesn't see (a pop-out viewport) since the last check.
    poked: bool,
}

/// Longest time a document change can go unrecorded when no input explains it (e.g. a worker
/// thread's result applied to the document). Input-driven edits are checked the same frame.
pub(crate) const IDLE_CHECK: std::time::Duration = std::time::Duration::from_millis(250);

impl History {
    /// Whether the editor should encode the live document and [`observe`](History::observe) it
    /// now: on a frame with input (`input`, or a [`poke`](History::poke) since the last check),
    /// otherwise at most every [`IDLE_CHECK`]. `Err(wait)` = not yet, look again after `wait`.
    /// Encoding a large document every frame costs real CPU while Meters / Simulation repaint
    /// continuously; every edit is still recorded, at the latest `IDLE_CHECK` later.
    pub(crate) fn check_due(
        &mut self,
        input: bool,
        now: std::time::Instant,
    ) -> Result<(), std::time::Duration> {
        let input = input || std::mem::take(&mut self.poked);
        match self.last_check {
            Some(t) if !input && now.duration_since(t) < IDLE_CHECK => {
                Err(IDLE_CHECK - now.duration_since(t))
            }
            _ => {
                self.last_check = Some(now);
                Ok(())
            }
        }
    }

    /// Note input the next [`check_due`](History::check_due) can't see for itself.
    pub(crate) fn poke(&mut self) {
        self.poked = true;
    }

    /// Forget all steps and take `doc` as the baseline (after New/Open/load).
    pub(crate) fn reset(&mut self, doc: Vec<u8>) {
        self.undo.clear();
        self.redo.clear();
        self.set_current(doc);
    }

    fn set_current(&mut self, doc: Vec<u8>) -> Vec<u8> {
        self.current_sig = doc_sig(&doc);
        std::mem::replace(&mut self.current, doc)
    }

    /// Signature of the last settled document (see [`doc_sig`]).
    pub(crate) fn current_sig(&self) -> u64 {
        self.current_sig
    }

    /// Record `doc` as a new step if it differs from the last settled state and `settled` is true.
    /// Returns true when a step was recorded.
    pub(crate) fn observe(&mut self, doc: Vec<u8>, settled: bool) -> bool {
        if !settled || doc == self.current {
            return false;
        }
        let prev = self.set_current(doc);
        self.undo.push(prev);
        if self.undo.len() > MAX_STEPS {
            self.undo.remove(0);
        }
        self.redo.clear();
        true
    }

    pub(crate) fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub(crate) fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Step back. `live` is the document as it is right now: an unsettled edit is committed first
    /// so that undo reverts exactly it. Returns the document to restore.
    pub(crate) fn undo(&mut self, live: Vec<u8>) -> Option<Vec<u8>> {
        self.observe(live, true);
        let prev = self.undo.pop()?;
        let cur = self.set_current(prev.clone());
        self.redo.push(cur);
        Some(prev)
    }

    /// Step forward again. Returns the document to restore.
    pub(crate) fn redo(&mut self, live: Vec<u8>) -> Option<Vec<u8>> {
        if live != self.current {
            // A fresh edit since the last undo invalidates the redo branch.
            self.observe(live, true);
            return None;
        }
        let next = self.redo.pop()?;
        let cur = self.set_current(next.clone());
        self.undo.push(cur);
        Some(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> Vec<u8> {
        s.as_bytes().to_vec()
    }

    #[test]
    fn unsettled_changes_coalesce_into_one_step() {
        let mut h = History::default();
        h.reset(d("a"));
        // A drag: many intermediate states while the pointer is held.
        for s in ["a1", "a2", "a3"] {
            assert!(!h.observe(d(s), false));
        }
        assert!(h.observe(d("a4"), true));
        assert!(!h.observe(d("a4"), true), "no step for an unchanged document");
        assert_eq!(h.undo(d("a4")), Some(d("a")));
        assert!(!h.can_undo());
    }

    #[test]
    fn multi_step_undo_redo_round_trip() {
        let mut h = History::default();
        h.reset(d("0"));
        h.observe(d("1"), true);
        h.observe(d("2"), true);
        assert_eq!(h.undo(d("2")), Some(d("1")));
        assert_eq!(h.undo(d("1")), Some(d("0")));
        assert_eq!(h.undo(d("0")), None);
        assert_eq!(h.redo(d("0")), Some(d("1")));
        assert_eq!(h.redo(d("1")), Some(d("2")));
        assert_eq!(h.redo(d("2")), None);
    }

    #[test]
    fn undo_commits_a_pending_edit_first() {
        let mut h = History::default();
        h.reset(d("0"));
        // Edit never settled (e.g. undo pressed mid-drag): undo must revert to the settled state.
        h.observe(d("1"), false);
        assert_eq!(h.undo(d("1")), Some(d("0")));
        assert_eq!(h.redo(d("0")), Some(d("1")));
    }

    #[test]
    fn new_edit_discards_redo_branch() {
        let mut h = History::default();
        h.reset(d("0"));
        h.observe(d("1"), true);
        h.undo(d("1"));
        h.observe(d("x"), true);
        assert!(!h.can_redo());
        assert_eq!(h.undo(d("x")), Some(d("0")));
    }

    #[test]
    fn current_sig_follows_the_settled_document() {
        let mut h = History::default();
        h.reset(d("0"));
        assert_eq!(h.current_sig(), doc_sig(b"0"));
        h.observe(d("1"), false);
        assert_eq!(h.current_sig(), doc_sig(b"0"), "unsettled edits aren't the settled state yet");
        h.observe(d("1"), true);
        assert_eq!(h.current_sig(), doc_sig(b"1"));
        h.undo(d("1"));
        assert_eq!(h.current_sig(), doc_sig(b"0"));
        h.redo(d("0"));
        assert_eq!(h.current_sig(), doc_sig(b"1"));
    }

    #[test]
    fn idle_frames_check_at_most_every_idle_check() {
        let mut h = History::default();
        let t0 = std::time::Instant::now();
        assert!(h.check_due(false, t0).is_ok(), "the first frame always checks");
        let ms = |n| t0 + std::time::Duration::from_millis(n);
        assert_eq!(h.check_due(false, ms(100)), Err(std::time::Duration::from_millis(150)));
        assert!(h.check_due(true, ms(110)).is_ok(), "input checks at once");
        assert!(h.check_due(false, ms(200)).is_err());
        h.poke();
        assert!(h.check_due(false, ms(210)).is_ok(), "so does input seen elsewhere");
        assert!(h.check_due(false, ms(300)).is_err());
        assert!(h.check_due(false, ms(460)).is_ok(), "and idle frames after IDLE_CHECK");
    }

    #[test]
    fn history_is_capped() {
        let mut h = History::default();
        h.reset(d("start"));
        for i in 0..MAX_STEPS + 50 {
            h.observe(i.to_string().into_bytes(), true);
        }
        let mut n = 0;
        let mut live = (MAX_STEPS + 49).to_string().into_bytes();
        while let Some(prev) = h.undo(live) {
            live = prev;
            n += 1;
        }
        assert_eq!(n, MAX_STEPS);
    }
}
