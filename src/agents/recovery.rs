//! Crash checkpoints belong to the host actor. Web reconnects never claim them.
use super::Manager;
use crate::protocol::{Recovery, UpgradeTurn};
use crate::store::seq_of;
use serde_json::{Value, json};

const MAX_ATTEMPTS: u8 = 2;

impl Manager {
    pub(super) fn save_work(&mut self, id: &str) -> Result<(), String> {
        self.store.mark_dirty();
        self.store.write_tree().map_err(|e| {
            let message = format!("Could not save recovery state: {e}");
            self.record(id, json!({"kind":"error","text":message}));
            message
        })
    }

    pub(super) fn held(&self, id: &str) -> bool {
        matches!(self.store.tree.recovery.get(id), Some(Recovery::Held))
    }

    pub(super) fn release_hold(&mut self, id: &str) {
        if self.held(id) {
            self.store.tree.recovery.remove(id);
            self.store.mark_dirty();
        }
    }

    /// A stop is a fence even when a report arrives or a compaction finishes later.
    pub(super) fn hold_work(&mut self, id: &str) {
        self.store.tree.recovery.insert(id.into(), Recovery::Held);
        let _ = self.save_work(id);
    }

    pub(super) fn finish_work(&mut self, id: &str) {
        if self.held(id) { return; }
        self.store.tree.recovery.remove(id);
        if self.store.get(id).is_some_and(|n| !n.queue.is_empty() || n.inbox.iter().any(|i| i["wake"] == true)) {
            self.store.tree.recovery.insert(id.into(), Recovery::Queued { attempts: 0 });
        }
        let _ = self.save_work(id);
    }

    pub(super) fn checkpoint_turn(&mut self, id: &str, user: Option<Value>, turn: UpgradeTurn) -> Result<(),String> {
        self.store.tree.recovery.insert(id.into(), Recovery::Active { user, turn, attempts: 0, blocked: false });
        self.store.write_tree().map_err(|e| {
            self.store.tree.recovery.insert(id.into(), Recovery::Held);
            self.store.mark_dirty();
            format!("Turn was not sent. Could not save recovery state: {e}")
        })
    }

    // Permission replies and tool commands are process-local. Do not reconstruct
    // them on another process or assume an unconfirmed side effect failed.
    pub(super) fn block_recovery(&mut self, id: &str, blocked: bool) {
        // A permission or unsafe tool can cross an interrupt request in flight.
        // Do not let the replacement queue bypass review, including after a crash.
        if blocked && self.rt.get(id).is_some_and(|r| r.turn && r.interrupted)
            && matches!(self.store.tree.recovery.get(id), Some(Recovery::Queued { .. }))
        {
            self.recovery_failed(id, "An approval or tool started during interruption.");
            return;
        }
        if let Some(Recovery::Active { blocked: old, .. }) = self.store.tree.recovery.get_mut(id)
            && *old != blocked
        {
            *old = blocked;
            let _ = self.save_work(id);
        }
    }

    pub(super) fn refresh_block(&mut self, id: &str) {
        let blocked = self.rt.get(id).is_some_and(|r| !r.approvals.is_empty() || !r.unsafe_tools.is_empty());
        self.block_recovery(id, blocked);
    }

    pub(super) fn recovery_failed(&mut self, id: &str, why: &str) {
        self.record(id, json!({"kind":"error","text":format!("Automatic recovery paused. {why} Review the transcript and queue before sending instructions. No pending permission was granted.")}));
        self.hold_work(id);
    }

    /// Exactly once per host, on its first MCP endpoint. Charge an attempt before
    /// starting a provider. A crash in startup itself must count against the limit.
    pub(super) fn recover_work(&mut self) {
        let ids: Vec<_> = self.store.tree.recovery.keys().cloned().collect();
        for id in ids {
            let Some(n) = self.store.get(&id) else { continue };
            if self.held(&id) || self.rt.get(&id).is_some_and(|r| r.turn) { continue; }
            if n.archived || n.readonly || n.routine.is_some() {
                self.hold_work(&id);
                continue;
            }
            if !self.registry.has(&n.engine) {
                self.recovery_failed(&id, "The saved engine is disabled.");
                continue;
            }
            let attempts = match self.store.tree.recovery.get_mut(&id) {
                Some(Recovery::Active { attempts, .. } | Recovery::Queued { attempts }) => attempts,
                _ => continue,
            };
            if *attempts >= MAX_ATTEMPTS {
                self.recovery_failed(&id, "Two automatic attempts were interrupted.");
                continue;
            }
            *attempts += 1;
            if self.save_work(&id).is_err() {
                self.recovery_failed(&id, "Could not save the attempt.");
                continue;
            }
            let Some(Recovery::Active { turn, user, blocked, .. }) = self.store.tree.recovery.get(&id).cloned() else {
                self.flush_queue(&id);
                if matches!(self.store.tree.recovery.get(&id), Some(Recovery::Queued { .. })) {
                    self.recovery_failed(&id, "The queue could not be delivered.");
                }
                continue;
            };
            // Loading also closes obsolete approval cards and interrupted tool rows.
            let events = self.store.all(&id);
            if let Some(row) = user {
                let seq = seq_of(&row);
                // A log that advanced past a stale snapshot wins over retrying
                // already finished work (e.g. disk full during a stop).
                if events.iter().rev().take_while(|e| seq_of(e) > seq).any(|e| e["kind"] == "stop") {
                    self.hold_work(&id);
                    continue;
                }
                match events.iter().rev().find(|e| seq_of(e) >= seq && e["kind"] == "user") {
                    Some(e) if seq_of(e) == seq && e["text"] == row["text"] => {}
                    None if events.last().map_or(1, |e| seq_of(e) + 1) == seq => {
                        self.record(&id, json!({"kind":"user","text":row["text"]}));
                    }
                    _ => {
                        self.recovery_failed(&id, "The saved request and transcript disagree.");
                        continue;
                    }
                }
            }
            if blocked {
                self.recovery_failed(&id, "A question, approval or tool outcome needs review.");
                continue;
            }
            self.resume_saved_turn(&id, turn, "Resumed after unexpected console shutdown");
        }
    }
}
