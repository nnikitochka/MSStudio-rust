//! Одноразовая загрузка/вычисление доски вдали от отрисовки.

use super::{IoHost, ProjectIo};
use crate::presentation::{
    PluginBoardCompleted, PluginBoardRequest,
    plugin_board::{BoardOutcome, BoardWork, ReadyBoard},
};
use msstudio_projects::plugin_graph::{GraphError, graph_signature, layout::LayoutError};
use std::sync::{
    Arc,
    atomic::Ordering,
    mpsc::{self, Receiver, TryRecvError},
};

pub(super) struct Job {
    request: PluginBoardRequest,
    receiver: Receiver<BoardOutcome>,
}

fn failed(work: &BoardWork) -> BoardOutcome {
    match work {
        BoardWork::Full { .. } => BoardOutcome::Full(Err(GraphError::InvalidInput)),
        BoardWork::Overview { .. } => BoardOutcome::Overview(Err(LayoutError::InvalidInput)),
        BoardWork::Focus { .. } => BoardOutcome::Focus(Err(LayoutError::InvalidInput)),
    }
}

impl ProjectIo {
    pub fn plugin_board_pending(&self) -> bool {
        self.plugin_board_pending.is_some()
    }

    pub fn submit_plugin_board(&mut self, host: &IoHost, request: PluginBoardRequest) {
        if self.plugin_board_pending() {
            return;
        }
        let worker = request.clone();
        let repository = self.repository.clone();
        let wake = host.wake.clone();
        let (sender, receiver) = mpsc::channel();
        // Даже сбой запуска потока завершится Disconnected, а не зависшим
        // экраном. Отдельная операция не занимает очередь файлового ввода.
        let _ = std::thread::Builder::new()
            .name("msstudio-plugin-board".into())
            .spawn(move || {
                let cancelled = || worker.cancel.load(Ordering::Relaxed);
                let result = std::panic::catch_unwind(|| match &worker.work {
                    BoardWork::Full { reuse } => {
                        let outcome = if cancelled() {
                            Err(GraphError::Cancelled)
                        } else if let Some(board) = reuse.as_ref().filter(|board| {
                            board.board.signature == graph_signature(&worker.source)
                        }) {
                            Ok(board.clone())
                        } else {
                            repository
                                .map_err(|_| GraphError::InvalidInput)
                                .and_then(|repo| {
                                    repo.plugin_graph_board(
                                        &worker.scope.watch,
                                        &worker.source,
                                        &worker.cancel,
                                    )
                                })
                                .map(ReadyBoard::new)
                        };
                        BoardOutcome::Full(outcome)
                    }
                    BoardWork::Overview { board, mode } => {
                        BoardOutcome::Overview(board.overview(*mode, cancelled).map(Arc::new))
                    }
                    BoardWork::Focus { board, center } => BoardOutcome::Focus(
                        board.dependency_chain(*center, cancelled).map(Arc::new),
                    ),
                })
                .unwrap_or_else(|_| failed(&worker.work));
                let _ = sender.send(result);
                wake();
            });
        self.plugin_board_pending = Some(Job { request, receiver });
    }

    pub fn take_plugin_board_completed(&mut self) -> Option<PluginBoardCompleted> {
        let pending = self.plugin_board_pending.as_ref()?;
        let outcome = match pending.receiver.try_recv() {
            Ok(outcome) => outcome,
            Err(TryRecvError::Disconnected) => failed(&pending.request.work),
            Err(TryRecvError::Empty) => return None,
        };
        let request = self.plugin_board_pending.take()?.request;
        Some(PluginBoardCompleted { request, outcome })
    }
}
