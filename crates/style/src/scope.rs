//! CSS `@scope` activation evaluation and lazy ancestor-chain caching
//! (CSS Cascade 6 § 2.5; Blink's `StyleScopeFrame` / `StyleScopeActivations`).
//!
//! Generic over `E: MatchElement` so both the single-threaded DOM `Walk`
//! (`E::Id = usize`) and multi-threaded `StylePool` (`E::Id = u32`) execute
//! the exact same iterative outer→inner scope evaluation, shadow-tree boundary
//! checks, and proximity calculation with zero overhead on sheets without
//! `@scope`.

use std::hash::Hash;

use css::selector::Impl;
use rustc_hash::FxHashMap;
use selectors::SelectorList;
use smallvec::SmallVec;

use crate::matcher::{MatchContext, MatchElement, MatchMode, MatchSink, match_compiled_list};
use crate::rule_index::RuleIndex;

/// Implicit `@scope` scoping root for a single stylesheet (CSS Cascade 6
/// § 2.5.1), stored externally to the shared [`RuleIndex`] so identical
/// `<style>` sheets across different parents or shadow roots share one
/// compiled index.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ImplicitScopeRoot<Id: Copy + Eq> {
    /// Specific element (`<style>`/`<link>` parent element, or shadow host for
    /// a sheet directly under a `ShadowRoot` or in `shadowRoot.adoptedStyleSheets`).
    Node(Id),
    /// Document root element (`documentElement`) for sheets directly under
    /// `Document` or in `document.adoptedStyleSheets`.
    DocumentRoot,
    /// Unresolvable / out-of-tree implicit root: matches nothing.
    None,
}

/// Compiled `<scope-start>` and `<scope-end>` bytecode ranges for one
/// [`css::rule_set::ScopeNode`] inside [`RuleIndex::bytecode`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct CompiledScope {
    /// `(sub_start, sub_len)` into `BytecodeStore::sub_selectors` for
    /// `<scope-start>`, or `None` when implicit or on bytecode fallback.
    pub(crate) start: Option<(u32, u16)>,
    /// `(sub_start, sub_len)` into `BytecodeStore::sub_selectors` for
    /// `<scope-end>`, or `None` when omitted or on bytecode fallback.
    pub(crate) end: Option<(u32, u16)>,
    /// True if `<scope-start>` or `<scope-end>` exceeded `u16` bytecode length
    /// and must fall back to `selectors::matching`.
    pub(crate) fallback: bool,
}

/// One active scoping root for an element: `(root, hops)` where `hops == 0`
/// means the element itself is the scoping root (`:scope`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ScopeActivation<Id: Copy + Eq> {
    pub(crate) root: Id,
    pub(crate) hops: u32,
}

/// Cache key for `<scope-end>` prelude evaluations within one recalc.
type EndCacheKey<Id> = (Id, Id, usize, Option<Id>, u32, bool);

/// Lazy per-recalc `@scope` activation cache generic over `Id = E::Id`.
/// Empty maps/vectors allocate nothing on pages without `@scope`.
#[derive(Default)]
pub(crate) struct ScopeFrame<Id: Copy + Eq + Hash> {
    /// Current element/index context cached in `slots`:
    /// `(start_elem_id, index_addr, implicit_key, current_host, initial_hops, initial_featureless)`.
    cached_key: Option<(Id, usize, usize, Option<Id>, u32, bool)>,
    /// Per-`scope_id` (`scope_id - 1`) cached activations for `cached_key`,
    /// ordered by ascending `hops` (closest root first).
    slots: Vec<Option<SmallVec<[ScopeActivation<Id>; 4]>>>,
    /// Per-recalc cache for outermost (`parent == 0`) explicit `<scope-start>`
    /// results: `(elem_id, index_addr, current_host, scope_id, featureless) -> matched`.
    /// Populated only when `S::NEEDS_FLAGS` so `NoopSink` queries never mask
    /// DOM selector-flag writes.
    start_cache: FxHashMap<(Id, usize, Option<Id>, u32, bool), bool>,
    /// Per-recalc cache for `<scope-end>` results:
    /// `(elem_id, root_id, index_addr, current_host, scope_id, featureless) -> matched`.
    end_cache: FxHashMap<EndCacheKey<Id>, bool>,
}

impl<Id: Copy + Eq + Hash> ScopeFrame<Id> {
    /// Clears all per-recalc caches without deallocating backing storage.
    pub(crate) fn clear(&mut self) {
        self.cached_key = None;
        for slot in &mut self.slots {
            *slot = None;
        }
        if !self.start_cache.is_empty() {
            self.start_cache.clear();
        }
        if !self.end_cache.is_empty() {
            self.end_cache.clear();
        }
    }

    /// Shrinks retained buffers between recalcs if a huge page grew them.
    pub(crate) fn shrink_if_large(&mut self) {
        const MAX_SLOTS: usize = 128;
        const MAX_MAP: usize = 1024;
        if self.slots.capacity() > MAX_SLOTS {
            self.slots = Vec::new();
        }
        if self.start_cache.capacity() > MAX_MAP {
            self.start_cache = FxHashMap::default();
        }
        if self.end_cache.capacity() > MAX_MAP {
            self.end_cache = FxHashMap::default();
        }
    }

    /// Returns the active scoping roots for 1-based `scope_id` in `index` on
    /// `start_elem`, sorted by ascending `hops` (closest scoping root first).
    ///
    /// Evaluates nested `@scope` chains iteratively from outermost to innermost
    /// so arbitrarily deep nesting (e.g. 90+ levels) uses O(1) Rust stack.
    #[expect(
        clippy::too_many_arguments,
        reason = "generic scope activation helper threads element, index, implicit resolver, context, sink, and fallback"
    )]
    pub(crate) fn activations<E, S>(
        &mut self,
        start_elem: E,
        initial_hops: u32,
        initial_featureless: bool,
        index: &RuleIndex,
        scope_id: u32,
        implicit_key: usize,
        resolve_implicit: impl Fn(u32) -> ImplicitScopeRoot<Id>,
        ctx: &mut MatchContext<'_, '_, Id>,
        sink: &mut S,
        mut fallback_match: impl FnMut(&SelectorList<Impl>, E, Option<Id>, bool) -> bool,
    ) -> &[ScopeActivation<Id>]
    where
        E: MatchElement<Id = Id>,
        S: MatchSink<E>,
    {
        debug_assert!(scope_id > 0, "scope_id is 1-based");
        let index_addr = std::ptr::from_ref(index).addr();
        let current_host = ctx.current_host;
        let key = (
            start_elem.id(),
            index_addr,
            implicit_key,
            current_host,
            initial_hops,
            initial_featureless,
        );
        let scope_count = index.set.scopes().len();
        if self.cached_key != Some(key) {
            self.cached_key = Some(key);
            for slot in &mut self.slots {
                *slot = None;
            }
            if self.slots.len() < scope_count {
                self.slots.resize_with(scope_count, || None);
            }
        }
        let slot_idx = scope_id.saturating_sub(1) as usize;
        if self.slots[slot_idx].is_some() {
            return self.slots[slot_idx].as_deref().unwrap_or(&[]);
        }

        // Build the DOM TreeScope ancestor chain closest-first:
        // `(element, hops_from_subject, featureless)`. Stops at ShadowRoot's
        // host (`featureless = true`) and never crosses into an outer tree.
        let mut chain: SmallVec<[(E, u32, bool); 16]> = SmallVec::new();
        {
            let mut cur = start_elem;
            let mut hops = initial_hops;
            let feat = initial_featureless;
            chain.push((cur, hops, feat));
            if !feat {
                loop {
                    if let Some(parent) = cur.parent_element() {
                        cur = parent;
                        hops = hops.saturating_add(1);
                        chain.push((cur, hops, false));
                    } else if cur.parent_node_is_shadow_root() {
                        if let Some(host) = cur.containing_shadow_host() {
                            hops = hops.saturating_add(1);
                            chain.push((host, hops, true));
                        }
                        break;
                    } else {
                        break;
                    }
                }
            }
        }

        // Collect enclosing `@scope` chain from outermost (`parent == 0`) down
        // to `scope_id`, stopping early at any already-cached ancestor scope.
        let mut to_eval: SmallVec<[u32; 8]> = SmallVec::new();
        let mut cursor = scope_id;
        while cursor != 0 {
            let idx = cursor.saturating_sub(1) as usize;
            if self.slots[idx].is_some() {
                break;
            }
            to_eval.push(cursor);
            cursor = index.set.scope_node(cursor).parent;
        }
        to_eval.reverse();

        // Save caller `MatchContext` fields and evaluate scope preludes with
        // clean `Normal` mode, `in_scope_prelude = true`, and cleared subject
        // fast-path keys (since prelude matching tests ancestor elements too).
        let saved_mode = ctx.mode;
        let saved_featureless = ctx.featureless;
        let saved_scope = ctx.scope_element;
        let saved_prelude = ctx.in_scope_prelude;
        let saved_subject_id = ctx.subject_id;
        let saved_subject_keys = ctx.subject_keys;
        ctx.mode = MatchMode::Normal;
        ctx.in_scope_prelude = true;
        ctx.subject_id = None;
        ctx.subject_keys = None;

        // Reconstruct `(chain_idx, ScopeActivation)` for the cached parent if
        // `to_eval[0]` has a parent whose activations were already computed.
        let mut parent_acts: SmallVec<[(usize, ScopeActivation<Id>); 4]> = SmallVec::new();
        if let Some(&first_sid) = to_eval.first() {
            let parent_sid = index.set.scope_node(first_sid).parent;
            if parent_sid != 0
                && let Some(cached) = self.slots[parent_sid.saturating_sub(1) as usize].as_ref()
            {
                for &act in cached {
                    if let Some(ci) = chain.iter().position(|(e, _, _)| e.id() == act.root) {
                        parent_acts.push((ci, act));
                    }
                }
            }
        }

        let allow_recalc_cache = S::NEEDS_FLAGS;

        for &sid in &to_eval {
            let node = index.set.scope_node(sid);
            let compiled = index.scopes[sid.saturating_sub(1) as usize];
            let mut next_acts: SmallVec<[(usize, ScopeActivation<Id>); 4]> = SmallVec::new();

            if node.parent != 0 && parent_acts.is_empty() {
                self.slots[sid.saturating_sub(1) as usize] = Some(SmallVec::new());
                continue;
            }

            let max_candidate_idx = if node.parent == 0 {
                chain.len().saturating_sub(1)
            } else {
                parent_acts.iter().map(|&(ci, _)| ci).max().unwrap_or(0)
            };

            match node.start.as_deref() {
                None => {
                    // Implicit `@scope` root (CSS Cascade 6 § 2.5.1).
                    let target = resolve_implicit(node.sheet);
                    let found_idx = match target {
                        ImplicitScopeRoot::Node(root_id) => chain[..=max_candidate_idx]
                            .iter()
                            .position(|(e, _, _)| e.id() == root_id),
                        ImplicitScopeRoot::DocumentRoot => chain[..=max_candidate_idx]
                            .iter()
                            .position(|(e, _, _)| e.is_root()),
                        ImplicitScopeRoot::None => None,
                    };
                    if let Some(ci) = found_idx {
                        let root_id = chain[ci].0.id();
                        let limited = self.is_limited(
                            &chain[..=ci],
                            root_id,
                            index,
                            index_addr,
                            sid,
                            node.end.as_deref(),
                            compiled,
                            allow_recalc_cache,
                            ctx,
                            sink,
                            &mut fallback_match,
                        );
                        if !limited {
                            next_acts.push((
                                ci,
                                ScopeActivation {
                                    root: root_id,
                                    hops: chain[ci].1,
                                },
                            ));
                        }
                    }
                }
                Some(start_list) => {
                    for ci in 0..=max_candidate_idx {
                        let (cand_elem, cand_hops, cand_feat) = chain[ci];
                        let matched_start = if node.parent == 0 {
                            let cache_key =
                                (cand_elem.id(), index_addr, current_host, sid, cand_feat);
                            if allow_recalc_cache
                                && let Some(&cached) = self.start_cache.get(&cache_key)
                            {
                                cached
                            } else {
                                let matched = match_prelude(
                                    index,
                                    compiled.start,
                                    compiled.fallback,
                                    start_list,
                                    cand_elem,
                                    None,
                                    cand_feat,
                                    ctx,
                                    sink,
                                    &mut fallback_match,
                                );
                                if allow_recalc_cache {
                                    self.start_cache.insert(cache_key, matched);
                                }
                                matched
                            }
                        } else {
                            // Inner explicit `@scope`: candidate must be inside
                            // an active outer scope (`ci <= outer_ci`), and
                            // `:scope` inside inner `<scope-start>` refers to
                            // that outer scoping root.
                            parent_acts.iter().any(|&(outer_ci, outer_act)| {
                                ci <= outer_ci
                                    && match_prelude(
                                        index,
                                        compiled.start,
                                        compiled.fallback,
                                        start_list,
                                        cand_elem,
                                        Some(outer_act.root),
                                        cand_feat,
                                        ctx,
                                        sink,
                                        &mut fallback_match,
                                    )
                            })
                        };
                        if !matched_start {
                            continue;
                        }
                        let root_id = cand_elem.id();
                        let limited = self.is_limited(
                            &chain[..=ci],
                            root_id,
                            index,
                            index_addr,
                            sid,
                            node.end.as_deref(),
                            compiled,
                            allow_recalc_cache,
                            ctx,
                            sink,
                            &mut fallback_match,
                        );
                        if !limited {
                            next_acts.push((
                                ci,
                                ScopeActivation {
                                    root: root_id,
                                    hops: cand_hops,
                                },
                            ));
                        }
                    }
                }
            }

            let stored: SmallVec<[ScopeActivation<Id>; 4]> =
                next_acts.iter().map(|&(_, act)| act).collect();
            self.slots[sid.saturating_sub(1) as usize] = Some(stored);
            parent_acts = next_acts;
        }

        ctx.mode = saved_mode;
        ctx.featureless = saved_featureless;
        ctx.scope_element = saved_scope;
        ctx.in_scope_prelude = saved_prelude;
        ctx.subject_id = saved_subject_id;
        ctx.subject_keys = saved_subject_keys;

        self.slots[slot_idx].as_deref().unwrap_or(&[])
    }

    /// Whether any node along `path` (from `start_elem` up to and including the
    /// candidate scoping root `root_id`) matches `<scope-end>`, terminating
    /// this activation (inclusive of the limit element itself).
    #[expect(
        clippy::too_many_arguments,
        reason = "internal helper checks compiled or fallback <scope-end> along candidate path"
    )]
    fn is_limited<E, S>(
        &mut self,
        path: &[(E, u32, bool)],
        root_id: Id,
        index: &RuleIndex,
        index_addr: usize,
        scope_id: u32,
        end_list: Option<&SelectorList<Impl>>,
        compiled: CompiledScope,
        allow_recalc_cache: bool,
        ctx: &mut MatchContext<'_, '_, Id>,
        sink: &mut S,
        fallback_match: &mut impl FnMut(&SelectorList<Impl>, E, Option<Id>, bool) -> bool,
    ) -> bool
    where
        E: MatchElement<Id = Id>,
        S: MatchSink<E>,
    {
        let Some(end_list) = end_list else {
            return false;
        };
        // Check top-down from the candidate root down to `start_elem` so the
        // highest scoping limit along the path terminates early.
        let current_host = ctx.current_host;
        for &(elem, _, feat) in path.iter().rev() {
            let cache_key = (elem.id(), root_id, index_addr, current_host, scope_id, feat);
            let matched =
                if allow_recalc_cache && let Some(&cached) = self.end_cache.get(&cache_key) {
                    cached
                } else {
                    let matched = match_prelude(
                        index,
                        compiled.end,
                        compiled.fallback,
                        end_list,
                        elem,
                        Some(root_id),
                        feat,
                        ctx,
                        sink,
                        fallback_match,
                    );
                    if allow_recalc_cache {
                        self.end_cache.insert(cache_key, matched);
                    }
                    matched
                };
            if matched {
                return true;
            }
        }
        false
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "evaluates one compiled or fallback @scope prelude selector list"
)]
#[inline]
fn match_prelude<E, S>(
    index: &RuleIndex,
    compiled_range: Option<(u32, u16)>,
    fallback: bool,
    list: &SelectorList<Impl>,
    elem: E,
    scope_element: Option<E::Id>,
    featureless: bool,
    ctx: &mut MatchContext<'_, '_, E::Id>,
    sink: &mut S,
    fallback_match: &mut impl FnMut(&SelectorList<Impl>, E, Option<E::Id>, bool) -> bool,
) -> bool
where
    E: MatchElement,
    S: MatchSink<E>,
{
    if !fallback && let Some((sub_start, sub_len)) = compiled_range {
        ctx.scope_element = scope_element;
        ctx.featureless = featureless;
        match_compiled_list(&index.bytecode, sub_start, sub_len, elem, ctx, sink)
    } else {
        fallback_match(list, elem, scope_element, featureless)
    }
}
