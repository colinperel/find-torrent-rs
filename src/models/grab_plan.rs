//! Planning and tallying a batch of grabs.
use std::collections::HashMap;

use super::Release;

#[derive(Debug, Default)]
pub struct GrabPlan {
    pub send: Vec<usize>,
    pub ungrabbable: Vec<usize>,
    pub shared: Vec<(usize, usize)>,
}
/// Tally of one grab batch. Picks omitted as shared targets count toward
/// completion: their content was sent through the pick they share with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct GrabSummary {
    pub requested: usize,
    pub attempted: usize,
    pub succeeded: usize,
    pub skipped: usize,
    pub shared: usize,
}
impl GrabSummary {
    pub fn failed(&self) -> usize {
        self.attempted.saturating_sub(self.succeeded)
    }
    pub fn complete(&self) -> bool {
        self.succeeded + self.shared == self.requested
    }
}
/// IDs supplied by the caller are retained so confirmations can name the original picks.
pub fn plan_grabs<'a>(picks: impl IntoIterator<Item = (usize, &'a Release)>) -> GrabPlan {
    use std::collections::hash_map::Entry;
    let mut first = HashMap::new();
    let mut plan = GrabPlan::default();
    for (id, r) in picks {
        match r.grab_target().map(|target| first.entry(target)) {
            None => plan.ungrabbable.push(id),
            Some(Entry::Occupied(e)) => plan.shared.push((id, *e.get())),
            Some(Entry::Vacant(e)) => {
                e.insert(id);
                plan.send.push(id)
            }
        }
    }
    plan
}
