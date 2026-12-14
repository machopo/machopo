//! Authoritative per-tab fullscreen coordinator (`WebContentsImpl` /
//! `FullscreenController` cross-process `FrameTree` state machine).
//!
//! Tracks the tab's active fullscreen target stack and root-to-target frame
//! chain, assigning monotonic generation numbers so stale local-exit messages
//! racing with newer fullscreen sessions are ignored without tearing down the
//! active fullscreen element.

use std::collections::HashMap;

use base::SequenceNumber;

use crate::frame_tree::FrameTreeNodeId;

/// One IPC instruction emitted by [`FullscreenCoordinator`] for [`crate::WebContents`]
/// to dispatch to the corresponding live `FrameTreeNode`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FullscreenAction {
    /// Authorize `node` to enter fullscreen on the element saved under
    /// `request_id`.
    EnterTarget {
        node: FrameTreeNodeId,
        request_id: u64,
        generation: u64,
    },
    /// Enter fullscreen on the `<iframe>` inside `node` that owns `child`.
    EnterAncestor {
        node: FrameTreeNodeId,
        child: FrameTreeNodeId,
        generation: u64,
    },
    /// Instruct `node` to exit fullscreen (`clear_all: true` clears the whole
    /// stack; `false` pops only the topmost element).
    Exit {
        node: FrameTreeNodeId,
        request_id: Option<u64>,
        generation: u64,
        clear_all: bool,
    },
}

/// Ordered IPC actions plus optional tab-level fullscreen transition produced
/// by a [`FullscreenCoordinator`] step.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct FullscreenTransition {
    pub(crate) actions: Vec<FullscreenAction>,
    pub(crate) tab_fullscreen_changed: Option<bool>,
}

/// Per-tab browser-authoritative fullscreen state machine.
pub(crate) struct FullscreenCoordinator {
    generations: SequenceNumber<u64>,
    /// Bottom-to-top stack of active fullscreen target frames. Each entry is a
    /// strict ancestor of the next (length > 1 occurs when an ancestor already
    /// had a fullscreen element and a descendant subsequently entered
    /// fullscreen).
    stack: Vec<FrameTreeNodeId>,
    /// Root-to-target active fullscreen chain (`ancestors_top_down(target) + [target]`).
    /// Empty iff `stack` is empty.
    chain: Vec<FrameTreeNodeId>,
    /// Latest generation issued to each node currently in `chain`.
    node_generations: HashMap<FrameTreeNodeId, u64>,
}

impl FullscreenCoordinator {
    pub(crate) fn new() -> Self {
        Self {
            generations: SequenceNumber::starting_at(1),
            stack: Vec::new(),
            chain: Vec::new(),
            node_generations: HashMap::new(),
        }
    }

    pub(crate) fn is_fullscreen(&self) -> bool {
        !self.stack.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn target(&self) -> Option<FrameTreeNodeId> {
        self.stack.last().copied()
    }

    /// Grants fullscreen to the last node of `new_chain` (ordered root-down to
    /// target). Supports initial entry, same-frame nested entry, descendant
    /// stacking over an ancestor fullscreen element, and cross-frame
    /// replacement without flickering tab fullscreen off and back on.
    pub(crate) fn enter(
        &mut self,
        new_chain: Vec<FrameTreeNodeId>,
        request_id: u64,
    ) -> FullscreenTransition {
        let Some(&target) = new_chain.last() else {
            return FullscreenTransition::default();
        };

        // Case 1: same-frame nested fullscreen. Keep existing ancestors and
        // generation intact so untouched ancestors stay synchronized.
        if self.stack.last() == Some(&target) {
            let generation = match self.node_generations.get(&target).copied() {
                Some(existing) => existing,
                None => {
                    let next = self.generations.get_next();
                    self.node_generations.insert(target, next);
                    next
                }
            };
            return FullscreenTransition {
                actions: vec![FullscreenAction::EnterTarget {
                    node: target,
                    request_id,
                    generation,
                }],
                tab_fullscreen_changed: None,
            };
        }

        // Case 2: initial entry from non-fullscreen state.
        if self.stack.is_empty() {
            let generation = self.generations.get_next();
            let mut actions = Vec::new();
            self.push_enter_actions(&new_chain, 0, target, request_id, generation, &mut actions);
            self.stack.push(target);
            self.chain = new_chain;
            return FullscreenTransition {
                actions,
                tab_fullscreen_changed: Some(true),
            };
        }

        // Case 3: tab is already fullscreen on a different target.
        let mut actions = Vec::new();
        let old_chain = std::mem::take(&mut self.chain);
        let lcp = old_chain
            .iter()
            .zip(new_chain.iter())
            .take_while(|(a, b)| a == b)
            .count();

        let Some(branch_idx) = lcp.checked_sub(1) else {
            // Disjoint roots (should not occur within a single FrameTree):
            // tear down old chain completely and enter new chain cleanly.
            for old_node in old_chain.into_iter().rev() {
                let old_gen = self.node_generations.remove(&old_node).unwrap_or(0);
                actions.push(FullscreenAction::Exit {
                    node: old_node,
                    request_id: None,
                    generation: old_gen,
                    clear_all: true,
                });
            }
            self.stack.clear();
            let generation = self.generations.get_next();
            self.push_enter_actions(&new_chain, 0, target, request_id, generation, &mut actions);
            self.stack.push(target);
            self.chain = new_chain;
            return FullscreenTransition {
                actions,
                tab_fullscreen_changed: None,
            };
        };

        let old_target_is_strict_ancestor =
            self.stack.last().copied().is_some_and(|old_target| {
                new_chain.iter().rev().skip(1).any(|&anc| anc == old_target)
            });

        if !old_target_is_strict_ancestor {
            // Preserve only stack entries that remain ancestors of (or equal
            // to) the new target.
            self.stack.retain(|node| new_chain.contains(node));

            // Tear down frames strictly below `branch_idx` in `old_chain`.
            for old_node in old_chain.iter().skip(lcp).copied().rev() {
                let old_gen = self.node_generations.remove(&old_node).unwrap_or(0);
                actions.push(FullscreenAction::Exit {
                    node: old_node,
                    request_id: None,
                    generation: old_gen,
                    clear_all: true,
                });
            }
            // At the divergence node itself (when old chain extended past it),
            // clear or pop its stale child iframe using its OLD generation so
            // any transient local-empty echo is ignored once the new generation
            // is recorded below.
            if old_chain.len() > lcp
                && let Some(&branch_node) = old_chain.get(branch_idx)
            {
                let old_gen = self
                    .node_generations
                    .get(&branch_node)
                    .copied()
                    .unwrap_or(0);
                let clear_all = !self.stack.contains(&branch_node);
                actions.push(FullscreenAction::Exit {
                    node: branch_node,
                    request_id: None,
                    generation: old_gen,
                    clear_all,
                });
            }
        }

        let generation = self.generations.get_next();
        self.push_enter_actions(
            &new_chain,
            branch_idx,
            target,
            request_id,
            generation,
            &mut actions,
        );
        if self.stack.last() != Some(&target) {
            self.stack.push(target);
        }
        self.chain = new_chain;

        FullscreenTransition {
            actions,
            tab_fullscreen_changed: None,
        }
    }

    /// Handles `Document.exitFullscreen()` from `node`.
    pub(crate) fn exit_from_renderer(
        &mut self,
        node: FrameTreeNodeId,
        request_id: u64,
        exits_document: bool,
    ) -> FullscreenTransition {
        let Some(pos) = self.chain.iter().position(|&n| n == node) else {
            // Raced with browser-initiated exit: resolve the renderer's exit
            // promise cleanly.
            return FullscreenTransition {
                actions: vec![FullscreenAction::Exit {
                    node,
                    request_id: Some(request_id),
                    generation: 0,
                    clear_all: true,
                }],
                tab_fullscreen_changed: None,
            };
        };

        // Nested exit inside the active target frame while at least one
        // underlying element remains in the same document.
        if pos.saturating_add(1) == self.chain.len() && !exits_document {
            let generation = self.node_generations.get(&node).copied().unwrap_or(0);
            return FullscreenTransition {
                actions: vec![FullscreenAction::Exit {
                    node,
                    request_id: Some(request_id),
                    generation,
                    clear_all: false,
                }],
                tab_fullscreen_changed: None,
            };
        }

        // Strict ancestor exits its child iframe while retaining its own
        // underlying fullscreen element.
        if !exits_document {
            let generation = self.generations.get_next();
            let mut actions = Vec::new();
            let keep_len = pos.saturating_add(1);
            for desc in self.chain.iter().skip(keep_len).copied().rev() {
                self.node_generations.remove(&desc);
                actions.push(FullscreenAction::Exit {
                    node: desc,
                    request_id: None,
                    generation,
                    clear_all: true,
                });
            }
            self.node_generations.insert(node, generation);
            actions.push(FullscreenAction::Exit {
                node,
                request_id: Some(request_id),
                generation,
                clear_all: false,
            });
            self.chain.truncate(keep_len);
            self.stack.retain(|n| self.chain.contains(n));
            if self.stack.last() != Some(&node) {
                self.stack.push(node);
            }
            return FullscreenTransition {
                actions,
                tab_fullscreen_changed: None,
            };
        }

        self.unwind_from_index(pos, Some((node, request_id)), true)
    }

    /// Handles `RendererHostMsg::DidExitFullscreenLocal { frame, generation }`.
    /// Ignores stale generations that no longer match `node`'s latest issued
    /// generation.
    pub(crate) fn did_exit_local(
        &mut self,
        node: FrameTreeNodeId,
        generation: u64,
    ) -> FullscreenTransition {
        if self.node_generations.get(&node) != Some(&generation) {
            return FullscreenTransition::default();
        }
        let Some(pos) = self.chain.iter().position(|&n| n == node) else {
            return FullscreenTransition::default();
        };
        self.unwind_from_index(pos, None, false)
    }

    /// Unwinds fullscreen when one or more frames in `gone` detached, committed
    /// a cross-document navigation, or crashed. Nodes in `gone` are not sent
    /// `ExitFullscreen`; surviving ancestors/descendants are synchronized.
    pub(crate) fn frames_gone(&mut self, gone: &[FrameTreeNodeId]) -> FullscreenTransition {
        if self.stack.is_empty() || gone.is_empty() {
            return FullscreenTransition::default();
        }
        let Some(pos) = self.chain.iter().position(|n| gone.contains(n)) else {
            return FullscreenTransition::default();
        };
        let mut transition = self.unwind_from_index(pos, None, false);
        transition.actions.retain(|action| match *action {
            FullscreenAction::Exit { node, .. }
            | FullscreenAction::EnterTarget { node, .. }
            | FullscreenAction::EnterAncestor { node, .. } => !gone.contains(&node),
        });
        transition
    }

    /// Exits fullscreen across the entire active chain (browser `Escape`,
    /// tab hidden, or OS fullscreen exit).
    pub(crate) fn exit_all(&mut self) -> FullscreenTransition {
        if self.stack.is_empty() {
            return FullscreenTransition::default();
        }
        let generation = self.generations.get_next();
        let old_chain = std::mem::take(&mut self.chain);
        self.stack.clear();
        self.node_generations.clear();
        let actions = old_chain
            .into_iter()
            .rev()
            .map(|node| FullscreenAction::Exit {
                node,
                request_id: None,
                generation,
                clear_all: true,
            })
            .collect();
        FullscreenTransition {
            actions,
            tab_fullscreen_changed: Some(false),
        }
    }

    /// Resets fullscreen state without emitting renderer IPC (main renderer
    /// replaced or crashed). Returns `true` if the tab had been fullscreen.
    pub(crate) fn clear_without_ipc(&mut self) -> bool {
        let was_fullscreen = !self.stack.is_empty();
        self.stack.clear();
        self.chain.clear();
        self.node_generations.clear();
        was_fullscreen
    }

    fn push_enter_actions(
        &mut self,
        chain: &[FrameTreeNodeId],
        start_idx: usize,
        target: FrameTreeNodeId,
        request_id: u64,
        generation: u64,
        actions: &mut Vec<FullscreenAction>,
    ) {
        if let Some(tail) = chain.get(start_idx..) {
            for pair in tail.windows(2) {
                if let [anc, child] = *pair {
                    self.node_generations.insert(anc, generation);
                    actions.push(FullscreenAction::EnterAncestor {
                        node: anc,
                        child,
                        generation,
                    });
                }
            }
        }
        self.node_generations.insert(target, generation);
        actions.push(FullscreenAction::EnterTarget {
            node: target,
            request_id,
            generation,
        });
    }

    fn unwind_from_index(
        &mut self,
        cut_idx: usize,
        reply_to: Option<(FrameTreeNodeId, u64)>,
        send_to_cut_node: bool,
    ) -> FullscreenTransition {
        let generation = self.generations.get_next();
        let mut actions = Vec::new();
        let cut_node = self.chain.get(cut_idx).copied();

        for node in self.chain.iter().skip(cut_idx).copied().rev() {
            self.node_generations.remove(&node);
            if Some(node) == cut_node && !send_to_cut_node {
                continue;
            }
            let request_id = reply_to
                .filter(|&(reply_node, _)| reply_node == node)
                .map(|(_, id)| id);
            actions.push(FullscreenAction::Exit {
                node,
                request_id,
                generation,
                clear_all: true,
            });
        }

        let prefix: Vec<FrameTreeNodeId> = self.chain.iter().take(cut_idx).copied().collect();
        self.stack.retain(|node| prefix.contains(node));

        let Some(prev_target) = self.stack.last().copied() else {
            for anc in prefix.into_iter().rev() {
                self.node_generations.remove(&anc);
                actions.push(FullscreenAction::Exit {
                    node: anc,
                    request_id: None,
                    generation,
                    clear_all: true,
                });
            }
            self.chain.clear();
            self.node_generations.clear();
            return FullscreenTransition {
                actions,
                tab_fullscreen_changed: Some(false),
            };
        };

        let prev_pos = prefix.iter().position(|&n| n == prev_target).unwrap_or(0);
        for mid in prefix
            .iter()
            .skip(prev_pos.saturating_add(1))
            .copied()
            .rev()
        {
            self.node_generations.remove(&mid);
            actions.push(FullscreenAction::Exit {
                node: mid,
                request_id: None,
                generation,
                clear_all: true,
            });
        }
        self.node_generations.insert(prev_target, generation);
        actions.push(FullscreenAction::Exit {
            node: prev_target,
            request_id: None,
            generation,
            clear_all: false,
        });
        self.chain = prefix
            .into_iter()
            .take(prev_pos.saturating_add(1))
            .collect();

        FullscreenTransition {
            actions,
            tab_fullscreen_changed: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FullscreenAction, FullscreenCoordinator};
    use crate::frame_tree::FrameTreeNodeId;

    #[test]
    fn enter_nested_sibling_replacement_and_stale_local_exit() {
        let top = FrameTreeNodeId::new();
        let child_b = FrameTreeNodeId::new();
        let child_c = FrameTreeNodeId::new();
        let mut coord = FullscreenCoordinator::new();

        // 1. Top enters fullscreen.
        let t1 = coord.enter(vec![top], 10);
        assert_eq!(t1.tab_fullscreen_changed, Some(true));
        assert_eq!(
            t1.actions,
            vec![FullscreenAction::EnterTarget {
                node: top,
                request_id: 10,
                generation: 1,
            }]
        );
        assert!(coord.is_fullscreen());

        // 2. Descendant B enters while top already has a fullscreen element.
        let t2 = coord.enter(vec![top, child_b], 11);
        assert_eq!(t2.tab_fullscreen_changed, None);
        assert_eq!(
            t2.actions,
            vec![
                FullscreenAction::EnterAncestor {
                    node: top,
                    child: child_b,
                    generation: 2,
                },
                FullscreenAction::EnterTarget {
                    node: child_b,
                    request_id: 11,
                    generation: 2,
                },
            ]
        );
        assert_eq!(coord.target(), Some(child_b));

        // 3. Same-frame nested entry in B keeps generation 2 and doesn't re-enter top.
        let t3 = coord.enter(vec![top, child_b], 12);
        assert_eq!(t3.tab_fullscreen_changed, None);
        assert_eq!(
            t3.actions,
            vec![FullscreenAction::EnterTarget {
                node: child_b,
                request_id: 12,
                generation: 2,
            }]
        );

        // 4. Sibling C replaces B while preserving top's underlying fullscreen element.
        let t4 = coord.enter(vec![top, child_c], 13);
        assert_eq!(t4.tab_fullscreen_changed, None);
        assert_eq!(
            t4.actions,
            vec![
                FullscreenAction::Exit {
                    node: child_b,
                    request_id: None,
                    generation: 2,
                    clear_all: true,
                },
                FullscreenAction::Exit {
                    node: top,
                    request_id: None,
                    generation: 2,
                    clear_all: false,
                },
                FullscreenAction::EnterAncestor {
                    node: top,
                    child: child_c,
                    generation: 3,
                },
                FullscreenAction::EnterTarget {
                    node: child_c,
                    request_id: 13,
                    generation: 3,
                },
            ]
        );

        // 5. Stale local exit from old generation 2 on B or top is ignored!
        assert_eq!(coord.did_exit_local(child_b, 2).actions, vec![]);
        assert_eq!(coord.did_exit_local(top, 2).actions, vec![]);
        assert_eq!(coord.target(), Some(child_c));

        // 6. C exits document -> restores top with clear_all: false (tab stays fullscreen).
        let t6 = coord.exit_from_renderer(child_c, 14, true);
        assert_eq!(t6.tab_fullscreen_changed, None);
        assert_eq!(
            t6.actions,
            vec![
                FullscreenAction::Exit {
                    node: child_c,
                    request_id: Some(14),
                    generation: 4,
                    clear_all: true,
                },
                FullscreenAction::Exit {
                    node: top,
                    request_id: None,
                    generation: 4,
                    clear_all: false,
                },
            ]
        );
        assert_eq!(coord.target(), Some(top));

        // 7. If top discovered its underlying element was gone, local exit at gen 4 ends tab fullscreen.
        let t7 = coord.did_exit_local(top, 4);
        assert_eq!(t7.tab_fullscreen_changed, Some(false));
        assert!(t7.actions.is_empty());
        assert!(!coord.is_fullscreen());
    }

    #[test]
    fn ancestor_exit_and_frame_gone_unwind_descendants() {
        let top = FrameTreeNodeId::new();
        let mid = FrameTreeNodeId::new();
        let leaf = FrameTreeNodeId::new();
        let mut coord = FullscreenCoordinator::new();

        let _ = coord.enter(vec![top, mid, leaf], 1);
        assert_eq!(coord.target(), Some(leaf));

        // Mid navigates -> leaf gets Exit(clear_all), top gets Exit(clear_all), mid skipped.
        let gone = coord.frames_gone(&[mid]);
        assert_eq!(gone.tab_fullscreen_changed, Some(false));
        assert_eq!(
            gone.actions,
            vec![
                FullscreenAction::Exit {
                    node: leaf,
                    request_id: None,
                    generation: 2,
                    clear_all: true,
                },
                FullscreenAction::Exit {
                    node: top,
                    request_id: None,
                    generation: 2,
                    clear_all: true,
                },
            ]
        );
        assert!(!coord.is_fullscreen());

        // Subtree detach where both mid and leaf are gone -> only surviving top gets Exit.
        let _ = coord.enter(vec![top, mid, leaf], 10);
        let subtree_gone = coord.frames_gone(&[mid, leaf]);
        assert_eq!(subtree_gone.tab_fullscreen_changed, Some(false));
        assert_eq!(
            subtree_gone.actions,
            vec![FullscreenAction::Exit {
                node: top,
                request_id: None,
                generation: 4,
                clear_all: true,
            }]
        );
        assert!(!coord.is_fullscreen());

        // Re-enter leaf, then top calls exitFullscreen(exits_document: true).
        let _ = coord.enter(vec![top, mid, leaf], 2);
        let exit = coord.exit_from_renderer(top, 3, true);
        assert_eq!(exit.tab_fullscreen_changed, Some(false));
        assert_eq!(
            exit.actions,
            vec![
                FullscreenAction::Exit {
                    node: leaf,
                    request_id: None,
                    generation: 6,
                    clear_all: true,
                },
                FullscreenAction::Exit {
                    node: mid,
                    request_id: None,
                    generation: 6,
                    clear_all: true,
                },
                FullscreenAction::Exit {
                    node: top,
                    request_id: Some(3),
                    generation: 6,
                    clear_all: true,
                },
            ]
        );
        assert!(!coord.is_fullscreen());
    }
}
