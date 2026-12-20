//! Foreground lifecycle of one schedule check. Cache hydration is passive:
//! only an explicit request surviving until delivery can start network work.

use std::path::PathBuf;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::{ShowRow, UpNextLibrary, UpNextMsg};
use crate::library::up_next::schedules::{Completion, Progress, Schedules};
use crate::tui::dialogs::{Mailbox, WorkflowMsg};
use crate::tui::search::Spawn;

pub(super) enum CheckState {
    Idle,
    Loading,
    CheckAfterLoad { force: bool },
    Running { id: u64, cancel: CancellationToken },
}

impl CheckState {
    pub(super) fn loading(&self) -> bool {
        matches!(self, Self::Loading | Self::CheckAfterLoad { .. })
    }

    pub(super) fn busy(&self) -> bool {
        matches!(self, Self::CheckAfterLoad { .. } | Self::Running { .. })
    }

    pub(super) fn id(&self) -> Option<u64> {
        match self {
            Self::Running { id, .. } => Some(*id),
            _ => None,
        }
    }

    pub(super) fn cancel(&mut self) -> bool {
        match self {
            Self::CheckAfterLoad { .. } => *self = Self::Loading,
            Self::Running { cancel, .. } => {
                cancel.cancel();
                *self = Self::Idle;
            }
            _ => return false,
        }
        true
    }
}

/// Shared across dialog instances so neither the pool nor the check generation
/// resets on close/reopen.
pub(super) struct Checks {
    schedules: Arc<Schedules>,
    spawn: Spawn,
    post: Mailbox,
    next_check: u64,
}

impl Checks {
    pub(super) fn new(url: String, path: Option<PathBuf>, spawn: Spawn, post: Mailbox) -> Self {
        Self {
            schedules: Arc::new(Schedules::new(url, path)),
            spawn,
            post,
            next_check: 0,
        }
    }

    pub(super) fn hydrate(&self, screen: u64, library: &UpNextLibrary) -> CheckState {
        let Some(load) = self
            .schedules
            .hydrate(library.library.clone(), library.today)
        else {
            return CheckState::Idle;
        };
        let post = self.post.clone();
        (self.spawn)(Box::pin(async move {
            let rows = load
                .await
                .into_iter()
                .map(|(tokens, (name, show))| {
                    let mut row = ShowRow::new(&name, &tokens, show);
                    row.lookup_complete = true;
                    (tokens, row)
                })
                .collect();
            post(WorkflowMsg::UpNext(UpNextMsg::Hydrated { screen, rows }));
        }));
        CheckState::Loading
    }

    pub(super) fn request(
        &mut self,
        state: &mut CheckState,
        library: &mut UpNextLibrary,
        force: bool,
    ) -> Option<String> {
        if state.busy() {
            return None;
        }
        if state.loading() {
            *state = CheckState::CheckAfterLoad { force };
            return Some("Loading cached schedules…".into());
        }
        if force {
            for row in &mut library.rows {
                if row.show.is_eligible() {
                    row.lookup_complete = false;
                }
            }
        }
        let rows: Vec<_> = library
            .rows
            .iter()
            .enumerate()
            .filter(|(_, row)| library.checkable(row))
            .map(|(i, row)| (i, row.name.clone()))
            .collect();
        let total = rows.len();
        if total == 0 {
            return None;
        }
        self.next_check += 1;
        let check = self.next_check;
        let cancel = CancellationToken::new();
        *state = CheckState::Running {
            id: check,
            cancel: cancel.clone(),
        };
        let schedules = self.schedules.clone();
        let post = self.post.clone();
        (self.spawn)(Box::pin(async move {
            let progress = post.clone();
            let work = tokio::spawn(async move {
                schedules
                    .check(rows, cancel, |n, update| {
                        progress(WorkflowMsg::UpNext(match update {
                            Progress::Checked { row, result } => UpNextMsg::Checked {
                                check,
                                row,
                                result,
                                n,
                                total,
                            },
                            Progress::Waiting { attempt, max, wait } => UpNextMsg::RateLimited {
                                check,
                                attempt,
                                max,
                                wait_secs: wait.as_secs(),
                                n,
                                total,
                            },
                        }));
                    })
                    .await
            });
            let message = match work.await {
                Ok(Completion::Complete) => "Schedule check complete",
                Ok(Completion::RateLimited) => "TVmaze rate limit · try again later",
                Err(error) if error.is_panic() => {
                    post(WorkflowMsg::UpNext(UpNextMsg::Panicked {
                        check,
                        panic: error.into_panic(),
                    }));
                    return;
                }
                Ok(Completion::Cancelled) | Err(_) => return,
            };
            post(WorkflowMsg::UpNext(UpNextMsg::CheckedAll {
                check,
                message,
            }));
        }));
        Some(format!("Checking dates with TVmaze · 0/{total}"))
    }
}
