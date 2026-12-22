//! What the browser keeps, or does, for each renderer, each kind with its own
//! budget (the renderer's [`RenderProcessHost`](crate::RenderProcessHost)
//! makes them): a page that asks for more fails that request, as a broken
//! blob, or waits, as a sound too many does, and its renderer goes on. Chromium has no such budget for a renderer:
//! its blobs have one limit for the browser
//! (`storage::BlobMemoryController`). A body the browser keeps for none: a
//! load's comes through a data pipe, which holds no more than its capacity.
//!
//! Each is shared, as an `Arc`: what it keeps can be let go on any thread
//! (a blob's last reference on the IO thread or the UI thread), and lives
//! past the renderer (a blob another renderer was given). Not on a path a
//! message takes: once a blob, or as a sound begins to play.

use std::sync::{Arc, Weak};

use base::budget::Budget;

use crate::RendererId;

/// How many budgets a renderer has.
const BUDGETS: usize = 2;

/// A renderer's budgets, one for each kind of thing the browser keeps for
/// it.
#[derive(Debug, Clone)]
pub(crate) struct RendererBudget {
    /// The in-memory blobs the renderer made, until no one has them.
    pub(crate) blobs: Arc<Budget>,
    /// How many sounds of its play.
    pub(crate) playing_sounds: Arc<Budget>,
}

impl RendererBudget {
    pub(crate) fn new() -> Self {
        Self {
            blobs: Arc::new(Budget::new(
                protocol::blob::RENDERER_BLOB_MEMORY_BUDGET_BYTES,
            )),
            playing_sounds: Arc::new(Budget::new(audio::MAX_PLAYING_OF_CLIENT)),
        }
    }

    fn items(&self) -> [(BudgetItem, &Arc<Budget>); BUDGETS] {
        [
            (BudgetItem::Blobs, &self.blobs),
            (BudgetItem::PlayingSounds, &self.playing_sounds),
        ]
    }
}

/// A kind of thing the browser keeps for a renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetItem {
    /// In bytes.
    Blobs,
    PlayingSounds,
}

impl BudgetItem {
    /// Its name, as automation reads it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Blobs => "blobs",
            Self::PlayingSounds => "playingSounds",
        }
    }
}

/// One budget of a renderer, as it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetReading {
    pub item: BudgetItem,
    pub used: u64,
    pub peak: u64,
    pub limit: u64,
}

/// A renderer's budgets, as they are now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RendererBudgetReading {
    pub renderer: RendererId,
    /// Its process's, if it has one of its own.
    pub pid: Option<u32>,
    /// Its host is gone, and something it had the browser keep isn't let
    /// go yet.
    pub ended: bool,
    pub items: Vec<BudgetReading>,
}

/// Every renderer's budgets, kept for as long as anything holds them: a
/// renderer's host has them while it lives, and what is charged to them
/// after (a blob it made) keeps them, so a reader sees what an ended
/// renderer hasn't given back.
#[derive(Default)]
pub(crate) struct RendererBudgets {
    budgets: Vec<KeptBudgets>,
}

struct KeptBudgets {
    renderer: RendererId,
    pid: Option<u32>,
    items: [(BudgetItem, Weak<Budget>); BUDGETS],
}

impl KeptBudgets {
    fn held(&self) -> bool {
        self.items
            .iter()
            .any(|(_, budget)| budget.strong_count() > 0)
    }
}

impl RendererBudgets {
    /// Keeps `budget`, a new renderer's, for readers; lets go of those no
    /// one holds any more.
    pub(crate) fn add(&mut self, renderer: RendererId, pid: Option<u32>, budget: &RendererBudget) {
        self.budgets.retain(KeptBudgets::held);
        self.budgets.push(KeptBudgets {
            renderer,
            pid,
            items: budget
                .items()
                .map(|(item, budget)| (item, Arc::downgrade(budget))),
        });
    }

    /// Every renderer's budgets that something still holds, `live` saying
    /// whose host is.
    pub(crate) fn read(&self, live: impl Fn(RendererId) -> bool) -> Vec<RendererBudgetReading> {
        self.budgets
            .iter()
            .filter_map(|kept| {
                let items: Vec<BudgetReading> = kept
                    .items
                    .iter()
                    .filter_map(|(item, budget)| {
                        let budget = budget.upgrade()?;
                        Some(BudgetReading {
                            item: *item,
                            used: budget.used(),
                            peak: budget.peak(),
                            limit: budget.limit(),
                        })
                    })
                    .collect();
                (!items.is_empty()).then(|| RendererBudgetReading {
                    renderer: kept.renderer,
                    pid: kept.pid,
                    ended: !live(kept.renderer),
                    items,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ended_renderers_budgets_are_read_while_something_holds_them() {
        let mut budgets = RendererBudgets::default();
        let budget = RendererBudget::new();
        budgets.add(RendererId(7), Some(70), &budget);
        let blob = budget.blobs.try_charge(5).unwrap();
        let live = budgets.read(|_| true);
        assert_eq!(live.len(), 1);
        assert!(!live[0].ended);
        assert_eq!(
            live[0]
                .items
                .iter()
                .map(|item| item.item)
                .collect::<Vec<_>>(),
            [BudgetItem::Blobs, BudgetItem::PlayingSounds]
        );
        drop(budget);
        let ended = budgets.read(|_| false);
        assert_eq!(ended.len(), 1);
        assert!(ended[0].ended);
        assert_eq!(
            ended[0].items,
            [BudgetReading {
                item: BudgetItem::Blobs,
                used: 5,
                peak: 5,
                limit: protocol::blob::RENDERER_BLOB_MEMORY_BUDGET_BYTES,
            }]
        );
        drop(blob);
        assert!(budgets.read(|_| false).is_empty());
        budgets.add(RendererId(8), None, &RendererBudget::new());
        assert_eq!(budgets.budgets.len(), 1, "the one no one held is let go");
    }
}
