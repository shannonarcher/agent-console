//! A revision identifies an exact queue snapshot across tabs and restarts.
//! Index alone remains supported only for the legacy unqueue operation.
use super::Manager;
use crate::protocol::{QueueAction, Recovery};

impl Manager {
    pub(super) fn queue_action(
        &mut self,
        id: &str,
        revision: Option<&str>,
        index: usize,
        action: QueueAction,
    ) -> Result<(), String> {
        use QueueAction::*;
        let n = self.store.get(id).ok_or("no such agent")?;
        if revision.is_some_and(|v| v != n.queue_revision) || index >= n.queue.len() {
            return Err("The queue changed. Review the messages and try again.".into());
        }
        if n.readonly || n.archived {
            return Err("Open a writable agent to manage its queue.".into());
        }
        let runtime = self.rt.get(id);
        let busy = runtime.is_some_and(|r| r.turn);
        let immediate = matches!(action, Now | StartQueue);
        if runtime.is_some_and(|r| r.turn && r.interrupted) {
            return Err("Wait for the interrupted turn to stop.".into());
        }
        let deliver = immediate || action == Next;
        if deliver {
            if self.held(id) && immediate {
                return Err("Review the paused work and resume before sending.".into());
            }
            if !self.registry.has(&n.engine) {
                return Err("This agent's engine is unavailable.".into());
            }
            self.registry.validate_agy(&n.engine, Some(&n.model), Some(&n.effort))?;
            if action == StartQueue && index != 0 {
                return Err("Start the queue from its first message.".into());
            }
            if n.engine == "codex" && crate::context::batch_len(&n.queue[index..=index]) == 0 {
                return Err("Split this message before sending it.".into());
            }
            if immediate && (self.held_for_compaction(id)
                || runtime.is_some_and(|r| !r.approvals.is_empty() || !r.unsafe_tools.is_empty())
                || matches!(self.store.tree.recovery.get(id), Some(Recovery::Active { blocked: true, .. })))
            {
                return Err("Wait for pending approvals, tools or compaction before sending now.".into());
            }
        }
        let interrupt = if immediate && busy {
            if n.engine != "mock" && !runtime.is_some_and(|r| r.got_init) {
                return Err("The engine is still starting. Try again when it is ready.".into());
            }
            Some(runtime.and_then(|r| r.handle.clone()).filter(|h| h.is_alive())
                .ok_or("The engine cannot interrupt this turn.")?)
        } else {
            None
        };
        let before = n.clone();
        let recovery = self.store.tree.recovery.get(id).cloned();
        let n = self.store.get_mut(id).unwrap();
        match action {
            Next | Now => {
                n.queue[..=index].rotate_right(1);
                if index >= n.queue_solo { n.queue_solo += 1; }
            }
            Up | Down => {
                let other = if action == Up { index.checked_sub(1) } else { index.checked_add(1) };
                let other = other.filter(|&i| i < n.queue.len() && (i < n.queue_solo) == (index < n.queue_solo))
                    .ok_or("Use Send next to move a message into the priority group.")?;
                n.queue.swap(index, other);
            }
            Remove => {
                let removed = n.queue.remove(index);
                if index < n.queue_solo { n.queue_solo -= 1; }
                n.queued_images.retain(|img| {
                    !img.in_message(&removed) || n.queue.iter().any(|s| img.in_message(s))
                });
            }
            StartQueue => {}
        }
        n.queue_changed();
        // Save the replacement work before signalling. Never persist an intermediate
        // manual stop (Held), or allow an interrupt failure to consume a message.
        if interrupt.is_some() || (!busy && deliver && !self.held(id)) {
            self.store.tree.recovery.insert(id.into(), Recovery::Queued { attempts: 0 });
        }
        let saved = self.save_work(id);
        let failed = saved.is_ok() && interrupt.as_ref().is_some_and(|h| !h.try_interrupt());
        if saved.is_err() || failed {
            *self.store.get_mut(id).unwrap() = before;
            self.store.tree.recovery.remove(id);
            if let Some(state) = recovery { self.store.tree.recovery.insert(id.into(), state); }
            saved?;
            self.save_work(id)?;
            return Err("The engine could not interrupt. The queue is unchanged.".into());
        }
        if interrupt.is_some() { self.rt.get_mut(id).unwrap().interrupted = true; }
        self.touch(id);
        if !busy && deliver && !self.held_for_compaction(id) {
            self.try_flush_queue(id)?;
        }
        Ok(())
    }
}
