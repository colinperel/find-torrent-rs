//! Serial ready-show searches. Use a single controller for a whole screen:
//! its generation and analysis limits must survive cancellation and retargeting.

use std::collections::VecDeque;
use std::sync::Arc;

use super::{ShowRow, UpNextLibrary, UpNextMsg, episode_label};
use crate::client::ProwlarrClient;
use crate::library::UpNextSearchPlan;
use crate::models::{Magnitude, category_ids};
use crate::search::ScheduleStatus;
use crate::titles::EpisodeTarget;
use crate::tui::dialogs::{Mailbox, WorkflowMsg};
use crate::tui::search::{SearchController, SearchMessage, SearchUpdate, Spawn};
use crate::tui::state::{SearchOutcome, SearchRequest, Searching};

struct Active {
    index: usize,
    plan: UpNextSearchPlan,
    single: bool,
}

pub(super) enum QueueUpdate {
    Progressed,
    Finished {
        index: usize,
        single: bool,
        result: Result<Box<SearchOutcome>, String>,
    },
}

pub(super) struct SearchQueue {
    search: SearchController,
    pending: VecDeque<usize>,
    active: Option<Active>,
}

impl SearchQueue {
    pub(super) fn new(
        client: ProwlarrClient,
        limit: Magnitude,
        indexer: Option<String>,
        spawn: Spawn,
        post: Mailbox,
        screen: u64,
    ) -> Self {
        let initial = SearchRequest::new("", false, indexer, category_ids("tv").ok());
        let post = Arc::new(move |message| {
            post(WorkflowMsg::UpNext(UpNextMsg::Search { screen, message }))
        });
        Self {
            // Up Next already has the schedule: never launch another TVmaze lookup.
            search: SearchController::new(client, limit, initial, spawn, post, None),
            pending: VecDeque::new(),
            active: None,
        }
    }

    pub(super) fn current(&self) -> Option<usize> {
        self.active.as_ref().map(|active| active.index)
    }

    pub(super) fn searching(&self) -> Option<&Searching> {
        self.search.searching()
    }

    pub(super) fn queued(&self) -> usize {
        self.pending.len()
    }

    pub(super) fn all_ready(&mut self, library: &UpNextLibrary) {
        self.pending.extend(
            library
                .rows
                .iter()
                .enumerate()
                .filter(|(_, row)| row.is_ready())
                .map(|(i, _)| i),
        );
        self.start_next(library, false);
    }

    pub(super) fn single(&mut self, library: &UpNextLibrary, index: usize) {
        self.pending.push_back(index);
        self.start_next(library, true);
    }

    fn start_next(&mut self, library: &UpNextLibrary, single: bool) {
        while let Some(index) = self.pending.pop_front() {
            let row = &library.rows[index];
            let Some(plan) = row.show.search_plan() else {
                continue;
            };
            let request = request(self.search.request().clone(), row, &plan);
            self.active = Some(Active {
                index,
                plan,
                single,
            });
            self.search.start(request);
            return;
        }
    }

    /// A grab can change the active target. Pending targets are always
    /// resolved just before launch, so already submitted shows drop out.
    pub(super) fn retarget(&mut self, library: &UpNextLibrary) -> bool {
        let Some(active) = &self.active else {
            return false;
        };
        let row = &library.rows[active.index];
        if row
            .show
            .search_plan()
            .is_some_and(|plan| same_search_target(&active.plan, &plan))
        {
            return false;
        }
        let single = active.single;
        if row.is_ready() {
            self.pending.push_front(active.index);
        }
        self.search.cancel();
        self.active = None;
        self.start_next(library, single);
        true
    }

    pub(super) fn handle(
        &mut self,
        library: &UpNextLibrary,
        message: SearchMessage,
    ) -> Option<QueueUpdate> {
        let result = match self.search.handle(message)? {
            SearchUpdate::Progressed => return Some(QueueUpdate::Progressed),
            SearchUpdate::AirdatesLanded => return None,
            SearchUpdate::Landed { .. } => {
                let mut outcome = self.search.outcome().expect("landed search has an outcome");
                if let Some(schedule) = library.rows[self.current()?].show.schedule() {
                    outcome.status.schedule = ScheduleStatus::Available(schedule.clone());
                }
                Ok(Box::new(outcome))
            }
            SearchUpdate::Failed { .. } => Err(self.search.failed()?.error.clone()),
        };
        let active = self.active.take()?;
        self.start_next(library, false);
        Some(QueueUpdate::Finished {
            index: active.index,
            single: active.single,
            result,
        })
    }

    pub(super) fn cancel(&mut self) -> bool {
        if self.active.take().is_none() {
            return false;
        }
        self.pending.clear();
        self.search.cancel();
        true
    }

    pub(super) fn shutdown(&mut self) {
        self.search.shutdown();
    }
}

fn same_search_target(a: &UpNextSearchPlan, b: &UpNextSearchPlan) -> bool {
    match (a, b) {
        (UpNextSearchPlan::Episode(a), UpNextSearchPlan::Episode(b)) => a == b,
        (
            UpNextSearchPlan::Season { season: a, .. },
            UpNextSearchPlan::Season { season: b, .. },
        ) => a == b,
        _ => false,
    }
}

fn request(mut request: SearchRequest, row: &ShowRow, plan: &UpNextSearchPlan) -> SearchRequest {
    match plan {
        UpNextSearchPlan::Episode(episode) => {
            // Coordinates beyond u32 still search, but saturate to a target
            // no listing can match (the title grammar stops at S99E999).
            let coordinate = |n: &Magnitude| u32::try_from(n.as_biguint()).unwrap_or(u32::MAX);
            request.query = format!("{} {}", row.name, episode_label(episode));
            request.episode_target = Some(EpisodeTarget {
                series: row.tokens.clone(),
                season: coordinate(&episode.0),
                episode: coordinate(&episode.1),
            });
        }
        UpNextSearchPlan::Season { season, .. } => {
            request.query = format!("{} S{season:02}", row.name);
            request.episode_target = None;
        }
    }
    request
}
