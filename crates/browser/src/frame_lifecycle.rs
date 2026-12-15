//! Per-renderer frame token retirement and interleaving resolution for
//! [`FrameTree`](crate::frame_tree::FrameTree).
//!
//! When the browser swaps, detaches, or discards frames across processes, a
//! well-behaved renderer may still have messages in flight on the shared
//! control channel naming the old `LocalFrameToken`, the old
//! `RemoteFrameToken`, or a newly swapped-in `Speculative` `LocalFrameToken`
//! before `DidCommitNavigation` arrives.
//!
//! This module implements the bounded retirement table (`RetiredSet`) and
//! pure lookup/classification rules covering all three frame-interleaving
//! races:
//! - **Race A** (`SwapRemoteToLocal` + in-flight parent `Remote` token): the
//!   replaced `RemoteFrameToken` is retained until acknowledged, resolving back
//!   to the still-live child when the parent still owns it (or silently
//!   absorbing once detached).
//! - **Race B** (`Speculative` window between `SwapRemoteToLocal` and
//!   `DidCommitNavigation`): owner-only child operations (`DidDetachFrame`,
//!   `DidChangeSrcDoc`, `DidChangeFramePolicy`) resolve the same-parent
//!   speculative child directly; child-side pre-commit racing messages are
//!   distinguished from unknown/spoofed tokens and absorbed cleanly.
//! - **Race C** (recursive detach & retired-parent child creation): detaching a
//!   subtree retires every descendant's `Local` (`current` + `speculative`) and
//!   `Remote` proxy tokens under their owning renderers, and
//!   `DidCreateChildFrame` whose parent is already `Retired` or `Speculative`
//!   retires the newly created child token so subsequent in-flight messages for
//!   that child are absorbed until the renderer acknowledges the barrier epoch.

use std::collections::HashMap;

use protocol::retirement::{InvalidAck, RetiredOverflow, RetiredSet};
use protocol::{LocalFrameToken, RemoteFrameToken};

use crate::bad_message::BadMessageReason;
use crate::frame_tree::FrameTreeNodeId;
use crate::render_process_host::RendererId;

/// A frame token retired on a specific renderer awaiting a monotonic
/// [`AckFrameLifecycleEpoch`](protocol::renderer::RendererHostMsg::AckFrameLifecycleEpoch)
/// barrier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum RetiredFrameToken {
    Local(LocalFrameToken),
    Remote(RemoteFrameToken),
}

/// Classification of an owner-only child frame token (`DidDetachFrame`,
/// `DidChangeSrcDoc`, `DidChangeFramePolicy`, parent `BeginNavigation`) sent by
/// a renderer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OwnerChildResolution {
    /// Active `current` frame owned by the sender (and whose parent, if any,
    /// is also owned by the sender).
    Live(FrameTreeNodeId),
    /// Same-parent `speculative` child created by `SwapRemoteToLocal` before
    /// `DidCommitNavigation` arrived (Race B).
    Speculative(FrameTreeNodeId),
    /// Retired `Local` (`SwapLocalToRemote`) or `Remote` (`SwapRemoteToLocal`,
    /// Race A) token whose underlying `FrameTreeNodeId` is still live and still
    /// owned by the sender's parent frame.
    RetiredLive(FrameTreeNodeId),
    /// Retired token whose node was detached or moved away from the sender;
    /// racing messages must be absorbed without killing the renderer.
    RetiredGone,
    /// Unknown or spoofed token (or an out-of-process child addressing itself).
    Unknown,
}

impl OwnerChildResolution {
    /// Converts a resolution into the handler target: `Ok(Some(node))` for live,
    /// speculative, or still-live swapped children; `Ok(None)` to absorb a
    /// retired gone target; `Err(unknown_reason)` for unknown/spoofed tokens.
    pub(crate) fn into_target(
        self,
        unknown_reason: BadMessageReason,
    ) -> Result<Option<FrameTreeNodeId>, BadMessageReason> {
        match self {
            Self::Live(node) | Self::Speculative(node) | Self::RetiredLive(node) => Ok(Some(node)),
            Self::RetiredGone => Ok(None),
            Self::Unknown => Err(unknown_reason),
        }
    }
}

/// Pure classifier for an owner-only `FrameToken::Local` lookup (Race B +
/// `SwapLocalToRemote` retirement).
pub(crate) const fn classify_owner_child_local(
    current: Option<(FrameTreeNodeId, bool)>,
    speculative: Option<(FrameTreeNodeId, bool)>,
    retired: Option<Option<FrameTreeNodeId>>,
) -> OwnerChildResolution {
    if let Some((node, parent_owned_by_sender)) = current {
        return if parent_owned_by_sender {
            OwnerChildResolution::Live(node)
        } else {
            OwnerChildResolution::Unknown
        };
    }
    if let Some((node, parent_owned_by_sender)) = speculative {
        return if parent_owned_by_sender {
            OwnerChildResolution::Speculative(node)
        } else {
            OwnerChildResolution::Unknown
        };
    }
    match retired {
        Some(Some(live_node)) => OwnerChildResolution::RetiredLive(live_node),
        Some(None) => OwnerChildResolution::RetiredGone,
        None => OwnerChildResolution::Unknown,
    }
}

/// Pure classifier for an owner-only `FrameToken::Remote` lookup (Race A).
pub(crate) const fn classify_owner_child_remote(
    live_remote: Option<(FrameTreeNodeId, bool)>,
    retired_remote: Option<Option<FrameTreeNodeId>>,
) -> OwnerChildResolution {
    if let Some((node, parent_owned_by_sender)) = live_remote {
        return if parent_owned_by_sender {
            OwnerChildResolution::Live(node)
        } else {
            OwnerChildResolution::Unknown
        };
    }
    match retired_remote {
        Some(Some(live_node)) => OwnerChildResolution::RetiredLive(live_node),
        Some(None) => OwnerChildResolution::RetiredGone,
        None => OwnerChildResolution::Unknown,
    }
}

/// Per-tab, per-renderer bounded retirement sets for frame `LocalFrameToken`s
/// and `RemoteFrameToken`s.
///
/// Each renderer has its own [`RetiredSet`] capped at
/// [`MAX_RETIRED_ENTRIES`](protocol::retirement::MAX_RETIRED_ENTRIES). Entries
/// store `Some(node_id)` when retired during an in-place swap so owner-only
/// operations can still alias the live child until the swap lands, or `None`
/// when detached / created under a retired parent so racing messages are
/// absorbed cleanly.
#[derive(Default)]
pub(crate) struct FrameLifecycle {
    by_renderer: HashMap<RendererId, RetiredSet<RetiredFrameToken, Option<FrameTreeNodeId>>>,
    /// Secondary O(1) index of all currently retired `LocalFrameToken`s across
    /// renderers so `DidCreateChildFrame` can enforce `FrameTokenInUse` without
    /// scanning every renderer bucket.
    retired_local_owner: HashMap<LocalFrameToken, RendererId>,
}

impl FrameLifecycle {
    /// Retires `token` under `renderer` with optional live alias `node`.
    ///
    /// When `epoch` is `Some(e)`, inserts at that caller-allocated per-renderer
    /// monotonic epoch; when `None`, advances the bucket's internal epoch.
    pub(crate) fn retire_local(
        &mut self,
        renderer: RendererId,
        token: LocalFrameToken,
        node: Option<FrameTreeNodeId>,
        epoch: Option<u64>,
    ) -> Result<u64, RetiredOverflow> {
        let key = RetiredFrameToken::Local(token);
        let issued = self.retire_one(renderer, key, node, epoch)?;
        self.retired_local_owner.insert(token, renderer);
        Ok(issued)
    }

    /// Retires `remote` under `renderer` with optional live alias `node`.
    pub(crate) fn retire_remote(
        &mut self,
        renderer: RendererId,
        remote: RemoteFrameToken,
        node: Option<FrameTreeNodeId>,
        epoch: Option<u64>,
    ) -> Result<u64, RetiredOverflow> {
        let key = RetiredFrameToken::Remote(remote);
        self.retire_one(renderer, key, node, epoch)
    }

    fn retire_one(
        &mut self,
        renderer: RendererId,
        key: RetiredFrameToken,
        node: Option<FrameTreeNodeId>,
        epoch: Option<u64>,
    ) -> Result<u64, RetiredOverflow> {
        let set = self.by_renderer.entry(renderer).or_default();
        match epoch {
            Some(e) => {
                set.try_retire_at_with(e, key, node)?;
                Ok(e)
            }
            None => set.try_retire_with(key, node),
        }
    }

    /// Atomically retires a batch of tokens under `renderer` at a single epoch.
    /// Returns `Ok(None)` when `items` is empty.
    pub(crate) fn retire_batch<I>(
        &mut self,
        renderer: RendererId,
        items: I,
        epoch: Option<u64>,
    ) -> Result<Option<u64>, RetiredOverflow>
    where
        I: IntoIterator<Item = (RetiredFrameToken, Option<FrameTreeNodeId>)>,
    {
        let items: Vec<(RetiredFrameToken, Option<FrameTreeNodeId>)> = items.into_iter().collect();
        if items.is_empty() {
            return Ok(None);
        }
        let set = self.by_renderer.entry(renderer).or_default();
        let issued = match epoch {
            Some(e) => {
                if !set.try_retire_batch_at_with(e, items.iter().copied())? {
                    return Ok(None);
                }
                e
            }
            None => match set.try_retire_batch_with(items.iter().copied())? {
                Some(e) => e,
                None => return Ok(None),
            },
        };
        for (token, _) in items {
            if let RetiredFrameToken::Local(local) = token {
                self.retired_local_owner.insert(local, renderer);
            }
        }
        Ok(Some(issued))
    }

    /// Whether `token` is currently retired on `renderer`.
    pub(crate) fn is_retired_local(&self, renderer: RendererId, token: LocalFrameToken) -> bool {
        self.by_renderer
            .get(&renderer)
            .is_some_and(|set| set.contains(&RetiredFrameToken::Local(token)))
    }

    /// Whether `token` is currently retired on any renderer.
    pub(crate) fn contains_retired_local(&self, token: LocalFrameToken) -> bool {
        self.retired_local_owner.contains_key(&token)
    }

    /// Returns `Some(alias)` when `token` is retired on `renderer`, where
    /// `alias` is `Some(node_id)` for a swap-retired child or `None` for a
    /// detached / retired-parent token. Returns `None` when not retired.
    pub(crate) fn retired_local_alias(
        &self,
        renderer: RendererId,
        token: LocalFrameToken,
    ) -> Option<Option<FrameTreeNodeId>> {
        self.by_renderer
            .get(&renderer)
            .and_then(|set| set.get(&RetiredFrameToken::Local(token)).copied())
    }

    /// Whether `remote` is currently retired on `renderer`.
    pub(crate) fn is_retired_remote(&self, renderer: RendererId, remote: RemoteFrameToken) -> bool {
        self.by_renderer
            .get(&renderer)
            .is_some_and(|set| set.contains(&RetiredFrameToken::Remote(remote)))
    }

    /// Returns `Some(alias)` when `remote` is retired on `renderer` (Race A).
    pub(crate) fn retired_remote_alias(
        &self,
        renderer: RendererId,
        remote: RemoteFrameToken,
    ) -> Option<Option<FrameTreeNodeId>> {
        self.by_renderer
            .get(&renderer)
            .and_then(|set| set.get(&RetiredFrameToken::Remote(remote)).copied())
    }

    /// Reclaims all retired tokens for `renderer` with epoch `<= epoch` after
    /// `RenderProcessHosts` has validated `epoch` against the renderer's global
    /// issued epoch.
    pub(crate) fn ack_up_to(&mut self, renderer: RendererId, epoch: u64) -> usize {
        let Some(set) = self.by_renderer.get_mut(&renderer) else {
            return 0;
        };
        let reclaimed = set.ack_up_to_reclaimed(epoch);
        let count = reclaimed.len();
        for key in reclaimed {
            if let RetiredFrameToken::Local(local) = key
                && self.retired_local_owner.get(&local) == Some(&renderer)
            {
                self.retired_local_owner.remove(&local);
            }
        }
        count
    }

    /// Strictly validates `epoch <= current_epoch` for `renderer` and reclaims
    /// entries with epoch `<= epoch` (used when no outer per-renderer epoch
    /// registry is present).
    pub(crate) fn ack_strict(
        &mut self,
        renderer: RendererId,
        epoch: u64,
    ) -> Result<usize, InvalidAck> {
        let Some(set) = self.by_renderer.get_mut(&renderer) else {
            return if epoch == 0 {
                Ok(0)
            } else {
                Err(InvalidAck {
                    acked: epoch,
                    current: 0,
                })
            };
        };
        let reclaimed = set.ack_reclaimed(epoch)?;
        let count = reclaimed.len();
        for key in reclaimed {
            if let RetiredFrameToken::Local(local) = key
                && self.retired_local_owner.get(&local) == Some(&renderer)
            {
                self.retired_local_owner.remove(&local);
            }
        }
        Ok(count)
    }

    /// Drops all retired entries for `renderer` (called only when `renderer`
    /// has permanently exited or crashed).
    pub(crate) fn clear_renderer(&mut self, renderer: RendererId) {
        if let Some(set) = self.by_renderer.remove(&renderer) {
            for key in set.keys() {
                if let RetiredFrameToken::Local(local) = key
                    && self.retired_local_owner.get(local) == Some(&renderer)
                {
                    self.retired_local_owner.remove(local);
                }
            }
        }
    }

    /// Drops all retired entries across all renderers (called on whole-tree
    /// reset).
    pub(crate) fn clear_all(&mut self) {
        self.by_renderer.clear();
        self.retired_local_owner.clear();
    }

    #[cfg(test)]
    pub(crate) fn len_for(&self, renderer: RendererId) -> usize {
        self.by_renderer.get(&renderer).map_or(0, RetiredSet::len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local(n: u8) -> LocalFrameToken {
        LocalFrameToken([n; 16])
    }

    fn remote(n: u8) -> RemoteFrameToken {
        RemoteFrameToken([n; 16])
    }

    #[test]
    fn race_a_remote_classification_distinguishes_live_retired_and_unknown() {
        let node = FrameTreeNodeId::new();
        assert_eq!(
            classify_owner_child_remote(Some((node, true)), None),
            OwnerChildResolution::Live(node)
        );
        assert_eq!(
            classify_owner_child_remote(Some((node, false)), None),
            OwnerChildResolution::Unknown
        );
        // Race A: remote retired during SwapRemoteToLocal while node is still live.
        assert_eq!(
            classify_owner_child_remote(None, Some(Some(node))),
            OwnerChildResolution::RetiredLive(node)
        );
        // Race A after detach: retired remote has no live node -> absorb cleanly.
        assert_eq!(
            classify_owner_child_remote(None, Some(None)),
            OwnerChildResolution::RetiredGone
        );
        assert_eq!(
            classify_owner_child_remote(None, None)
                .into_target(BadMessageReason::SrcdocOfUnknownFrame),
            Err(BadMessageReason::SrcdocOfUnknownFrame)
        );
    }

    #[test]
    fn race_b_speculative_classification_requires_same_parent_ownership() {
        let node = FrameTreeNodeId::new();
        // Same-parent SwapRemoteToLocal speculative child resolves cleanly.
        assert_eq!(
            classify_owner_child_local(None, Some((node, true)), None)
                .into_target(BadMessageReason::DetachUnknownFrame),
            Ok(Some(node))
        );
        // Cross-process speculative local root cannot mutate/detach itself.
        assert_eq!(
            classify_owner_child_local(None, Some((node, false)), None)
                .into_target(BadMessageReason::DetachUnknownFrame),
            Err(BadMessageReason::DetachUnknownFrame)
        );
    }

    #[test]
    fn race_c_batch_retire_reclaims_deterministically_on_ack_and_keeps_index_in_sync() {
        let mut lifecycle = FrameLifecycle::default();
        let r1 = RendererId(1);
        let r2 = RendererId(2);
        let node = FrameTreeNodeId::new();

        let e1 = lifecycle
            .retire_batch(
                r1,
                [
                    (RetiredFrameToken::Local(local(1)), Some(node)),
                    (RetiredFrameToken::Remote(remote(2)), None),
                ],
                Some(1),
            )
            .unwrap();
        assert_eq!(e1, Some(1));
        assert!(lifecycle.is_retired_local(r1, local(1)));
        assert!(lifecycle.contains_retired_local(local(1)));
        assert_eq!(
            lifecycle.retired_local_alias(r1, local(1)),
            Some(Some(node))
        );
        assert!(lifecycle.is_retired_remote(r1, remote(2)));
        assert!(!lifecycle.is_retired_local(r2, local(1)));

        let e2 = lifecycle.retire_local(r1, local(3), None, Some(2)).unwrap();
        assert_eq!(e2, 2);
        assert_eq!(lifecycle.len_for(r1), 3);

        // Partial ack reclaims epoch 1 while retaining epoch 2.
        assert_eq!(lifecycle.ack_strict(r1, 1), Ok(2));
        assert!(!lifecycle.is_retired_local(r1, local(1)));
        assert!(!lifecycle.contains_retired_local(local(1)));
        assert!(!lifecycle.is_retired_remote(r1, remote(2)));
        assert!(lifecycle.is_retired_local(r1, local(3)));
        assert!(lifecycle.contains_retired_local(local(3)));

        // Forged future ack is rejected by ack_strict.
        assert!(lifecycle.ack_strict(r1, 3).is_err());

        // Ack epoch 2 empties the set and index cleanly.
        assert_eq!(lifecycle.ack_strict(r1, 2), Ok(1));
        assert_eq!(lifecycle.len_for(r1), 0);
        assert!(!lifecycle.contains_retired_local(local(3)));
    }
}
