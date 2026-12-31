//! What the window has asked to be done to files: one thing at a time, and how to take it back.

use crate::platform::file_ops::{
    Answer, Conflict, OpsUpdate, OpsWorker, Outcome, Progress, Request, Reversal,
};
use std::collections::{HashSet, VecDeque};
use std::os::fd::RawFd;
use std::path::{Path, PathBuf};

/// How many things can be taken back, one after another.
const MAX_UNDO: usize = 20;

/// Entries waiting to be pasted. They are named, not held: whatever they are when pasted is what
/// goes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Clipboard {
    paths: Vec<PathBuf>,
    /// The same again for what was cut, asked about for every entry in every frame.
    cut: Option<HashSet<PathBuf>>,
}

pub(super) struct Jobs {
    worker: OpsWorker,
    clipboard: Option<Clipboard>,
    waiting: VecDeque<Request>,
    /// How far along the one being done is, while one is.
    running: Option<Progress>,
    /// Whether what is running, or ran last, deletes.
    emptying: bool,
    done: Vec<Reversal>,
}

/// What came of one turn, for the window to act on.
pub(super) enum News {
    Moved,
    Question(Conflict),
    Finished(Outcome),
}

impl Jobs {
    pub(super) fn start() -> Result<Self, String> {
        Ok(Self {
            worker: OpsWorker::start()?,
            clipboard: None,
            waiting: VecDeque::new(),
            running: None,
            emptying: false,
            done: Vec::new(),
        })
    }

    pub(super) fn fd(&self) -> RawFd {
        self.worker.fd()
    }

    pub(super) fn busy(&self) -> bool {
        self.running.is_some()
    }

    pub(super) fn emptying(&self) -> bool {
        self.busy() && self.emptying
    }

    /// How far along the running one is, from nothing to one. Absent while there is nothing to say.
    pub(super) fn fraction(&self) -> Option<f32> {
        let Progress { done, total } = self.running?;
        (total > 0).then(|| (done as f64 / total as f64).clamp(0.0, 1.0) as f32)
    }

    pub(super) fn take(&mut self, paths: Vec<PathBuf>, cut: bool) {
        if !paths.is_empty() {
            let cut = cut.then(|| paths.iter().cloned().collect());
            self.clipboard = Some(Clipboard { paths, cut });
        }
    }

    pub(super) fn can_paste(&self) -> bool {
        self.clipboard.is_some()
    }

    /// Whether this is waiting to be moved, which is drawn on it.
    pub(super) fn is_cut(&self, path: &Path) -> bool {
        let cut = self
            .clipboard
            .as_ref()
            .and_then(|clipboard| clipboard.cut.as_ref());
        cut.is_some_and(|cut| cut.contains(path))
    }

    pub(super) fn paste(&mut self, into: PathBuf) {
        // What was cut can be pasted once; it is not where it was afterwards.
        let request = match self.clipboard.take_if(|clipboard| clipboard.cut.is_some()) {
            Some(Clipboard { paths, .. }) => Request::Move {
                sources: paths,
                into,
            },
            None => match &self.clipboard {
                Some(Clipboard { paths, .. }) => Request::Copy {
                    sources: paths.clone(),
                    into,
                },
                None => return,
            },
        };
        self.submit(request);
    }

    pub(super) fn can_undo(&self) -> bool {
        !self.done.is_empty() && !self.busy()
    }

    /// Takes back the last thing done, unless something is being done now.
    pub(super) fn undo(&mut self) {
        if self.can_undo()
            && let Some(reversal) = self.done.pop()
        {
            self.submit(Request::Undo(reversal));
        }
    }

    pub(super) fn submit(&mut self, request: Request) {
        self.waiting.push_back(request);
        self.advance();
    }

    fn advance(&mut self) {
        if self.busy() {
            return;
        }
        if let Some(request) = self.waiting.pop_front() {
            self.running = Some(Progress::default());
            self.emptying = matches!(request, Request::EmptyTrash { .. });
            self.worker.submit(request);
        }
    }

    pub(super) fn answer(&self, answer: Answer, always: bool) {
        self.worker.answer(answer, always);
    }

    /// Stops the running one and forgets those behind it.
    pub(super) fn cancel(&mut self) {
        self.waiting.clear();
        self.worker.cancel();
    }

    pub(super) fn collect(&mut self) -> Vec<News> {
        let updates = self.worker.drain();
        updates
            .into_iter()
            .map(|update| match update {
                OpsUpdate::Progress(progress) => {
                    self.running = self.running.map(|_| progress);
                    News::Moved
                }
                OpsUpdate::Conflict(conflict) => News::Question(conflict),
                OpsUpdate::Finished(mut outcome) => {
                    self.running = None;
                    let reversal = std::mem::take(&mut outcome.reversal);
                    if !reversal.is_empty() {
                        if self.done.len() == MAX_UNDO {
                            self.done.remove(0);
                        }
                        self.done.push(reversal);
                    }
                    self.advance();
                    News::Finished(outcome)
                }
            })
            .collect()
    }
}
