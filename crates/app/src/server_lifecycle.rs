//! Restart is tied to one specific PTY tab, including while its worker joins.
use crate::localization::Key;
use msstudio_projects::projects::ServerLaunch;
use msstudio_terminal::terminal::{Session, Status, TabId};

pub enum RunSlot {
    Ready,
    Previous,
    Unavailable,
    Finishing,
    Starting,
    Running(TabId),
    Stopping(TabId),
    Restarting(TabId),
}

struct PendingRestart {
    previous: TabId,
    target: ServerLaunch,
}

#[derive(Default)]
pub struct ServerLifecycle {
    pending: Option<PendingRestart>,
}

impl ServerLifecycle {
    pub fn slot(&self, id: TabId, session: &Session) -> RunSlot {
        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.previous == id)
        {
            return RunSlot::Restarting(id);
        }
        self.slot_for(id, session.status(), session.worker_done())
    }

    fn slot_for(&self, id: TabId, status: Status, worker_done: bool) -> RunSlot {
        match status {
            Status::Starting => RunSlot::Starting,
            Status::Running { .. } => RunSlot::Running(id),
            Status::Stopping => RunSlot::Stopping(id),
            Status::Closing => RunSlot::Finishing,
            Status::Exited(_) | Status::Failed(_) if worker_done => RunSlot::Previous,
            Status::Exited(_) | Status::Failed(_) => RunSlot::Finishing,
        }
    }

    /// The caller resolves the tab by canonical root and checks its identity.
    pub fn begin(&mut self, target: ServerLaunch, id: TabId, session: &Session) -> bool {
        if self.pending.is_some()
            || !matches!(session.status(), Status::Running { .. })
            || !session.terminate()
        {
            return false;
        }
        self.pending = Some(PendingRestart {
            previous: id,
            target,
        });
        true
    }

    pub fn target(&self) -> Option<&ServerLaunch> {
        self.pending.as_ref().map(|pending| &pending.target)
    }

    pub fn cancel(&mut self) -> bool {
        self.pending.take().is_some()
    }

    pub fn cancel_of(&mut self, id: TabId) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| pending.previous == id)
            && self.cancel()
    }

    /// Only a reaped process and joined worker may yield a single new launch.
    pub fn poll(
        &mut self,
        phase: impl FnOnce(TabId) -> Option<(Status, bool)>,
        can_launch: bool,
        wake: impl FnOnce(),
    ) -> Result<Option<ServerLaunch>, Key> {
        let Some(pending) = self.pending.as_ref() else {
            return Ok(None);
        };
        match phase(pending.previous) {
            Some((Status::Stopping, _)) => Ok(None),
            Some((Status::Exited(_), false)) => {
                wake();
                Ok(None)
            }
            Some((Status::Exited(_), true)) if can_launch => {
                Ok(self.pending.take().map(|pending| pending.target))
            }
            _ => {
                self.cancel();
                Err(Key::ToolbarRerunCancelled)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use msstudio_projects::projects::{Project, ServerCore};
    use msstudio_terminal::terminal::Sessions;

    fn pending() -> (ServerLifecycle, TabId) {
        let project: Project = serde_json::from_value(serde_json::json!({
            "id":1,"name":"Test","roots":[{"id":1,"name":"Server","path":"/fixture"}]
        }))
        .unwrap();
        let core: ServerCore = serde_json::from_value(serde_json::json!({
            "kind":"paperclip","evidence":"launcher","jar":"test.jar"
        }))
        .unwrap();
        let target = ServerLaunch::new(
            project.id(),
            project.roots()[0].binding(),
            &core,
            "Test".into(),
            None,
        )
        .unwrap();
        let previous = Sessions::default()
            .open(msstudio_terminal::terminal::SessionGroup::Server, || ())
            .unwrap();
        (
            ServerLifecycle {
                pending: Some(PendingRestart { previous, target }),
            },
            previous,
        )
    }
    #[test]
    fn second_stop_belongs_only_to_the_stopping_tab() {
        let (_, id) = pending();
        let state = ServerLifecycle::default();
        assert!(
            matches!(state.slot_for(id, Status::Stopping, false), RunSlot::Stopping(owner) if owner == id)
        );
        assert!(matches!(
            state.slot_for(id, Status::Closing, false),
            RunSlot::Finishing
        ));
        assert!(matches!(
            state.slot_for(id, Status::Exited(Some(0)), true),
            RunSlot::Previous
        ));
    }

    #[test]
    fn restart_waits_for_join_and_is_taken_once() {
        let (mut state, id) = pending();
        let mut woke = false;
        assert!(matches!(
            state.poll(
                |old| {
                    assert_eq!(old, id);
                    Some((Status::Exited(Some(0)), false))
                },
                true,
                || woke = true
            ),
            Ok(None)
        ));
        assert!(woke);
        assert!(matches!(
            state.poll(|_| Some((Status::Exited(Some(0)), true)), true, || panic!()),
            Ok(Some(_))
        ));
        assert!(matches!(
            state.poll(|_| panic!(), true, || panic!()),
            Ok(None)
        ));
    }
    #[test]
    fn removed_tab_or_window_close_cancels_pending_restart() {
        for phase in [None, Some((Status::Exited(None), true))] {
            let (mut state, _) = pending();
            assert!(matches!(
                state.poll(|_| phase, false, || panic!()),
                Err(Key::ToolbarRerunCancelled)
            ));
            assert!(state.target().is_none());
        }
    }
}
