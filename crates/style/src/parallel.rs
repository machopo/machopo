//! On-demand SoA `FlatTree` and `rayon` parallel style engine (100% pure safe
//! Rust): flattens large light-DOM subtrees into a reusable arena, runs
//! Stylo-style DFS-preorder `split_at_mut` + sibling-batched matching/cascade/
//! hints on `StylePool` with lock-free read-only L2 + per-worker private L1
//! caches, and writes computed styles and atomic dependency flags back on the
//! main thread.

use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU16, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use computed_style::{ComputedStyle, Content, ContentItem, Display, PseudoId, PseudoStyles};
use css::CssPropertyValueSet;
use css::properties::LonghandId;
use css::rule_set::CascadeLayerMap;
use css::selector::{LangRange, PseudoClass, name_hash};
use css::stylesheet::Origin;
use dom::{Cx, LocalToken, NameId, NodeKind, NodeRef, QualifiedName, StyleFlags, names};
use rayon::prelude::*;
use selectors::attr::{AttrSelectorOperator, CaseSensitivity};
use selectors::matching::ElementSelectorFlags;
use smallvec::SmallVec;
use style_resolver::animation_style;
use style_resolver::cascade::{
    Block, BlockSource, Blocks, CascadePriority, Environment, MatchedPropertiesCache, Position,
    all_longhands, cascade_blocks_l1_l2, push_block, push_presentational_hints,
    try_cascade_highlight,
};

use crate::bloom::StyleBloom;
use crate::hints::{
    self, FlatHintAttr, HtmlHintNames, SvgHintTable, WholeElementPresentationCache,
};
use crate::matcher::{
    MatchCaches, MatchContext, MatchElement, MatchMode, MatchSink, match_compiled,
};
use crate::rule_index::{
    BucketProbe, ElementKeys, HotEntry, RuleIndex, attr_bloom_bits, attr_key_bit,
};
use crate::scope::{ImplicitScopeRoot, ScopeFrame};
use crate::{Mode, ScopedIndex, TARGETS, Target, form_control, target_index};

/// Default minimum dirty-element count under a light-DOM container required to
/// switch from single-threaded `Walk` to parallel `FlatTree` execution.
pub(crate) const DEFAULT_PARALLEL_THRESHOLD: usize = 384;

/// Target sibling-batch size dispatched as one rayon work unit (balances
/// work-stealing granularity against `StyleBloom` sync and L1 locality).
const WORK_UNIT: usize = 32;

/// Minimum remaining subtree size worth splitting further across threads.
const PARALLEL_SPLIT_MIN: usize = 64;

/// Maximum total shallow sibling context nodes materialized for ancestors above
/// `scope_parent` when rules use ancestor sibling/`:*-of-type` selectors.
const MAX_ANCESTOR_SIBLINGS: usize = 512;

/// Compact set counts for thread-private L1 worker caches (6 KiB L1 MPC stays
/// L1d-resident per core with per-way reuse tracking; SVG caches allocate
/// lazily only on SVG misses).
const L1_MPC_SETS: usize = 64;
const L1_PRES_SETS: usize = 64;
const L1_WHOLE_SETS: usize = 64;

/// Retention caps for [`FlatTreeArena`] between recalcs so steady-state batches
/// perform zero reallocations without pinning unbounded memory after a huge page.
const MAX_RETAINED_NODES: usize = 16_384;
const MAX_RETAINED_CLASSES: usize = 32_768;
const MAX_RETAINED_ATTRS: usize = 32_768;
const MAX_RETAINED_STR_BYTES: usize = 256 * 1024;
const MAX_RETAINED_MATCHED_MULTI: usize = 256;

const NONE_IDX: u32 = u32::MAX;

// Per-node static snapshot flags (`FlatTree::node_flags`).
const NODE_IS_ROOT: u16 = 1 << 0;
const NODE_IS_EMPTY: u16 = 1 << 1;
const NODE_NEEDS_HINTS: u16 = 1 << 2;
const NODE_IS_DIR_AUTO: u16 = 1 << 3;
const NODE_EDITABLE_WRAP: u16 = 1 << 4;
const NODE_BLOCKING_WHEEL: u16 = 1 << 5;
const NODE_CHILD_HAS_EXPLICIT_INHERITANCE: u16 = 1 << 6;
pub(crate) const NODE_CAN_CACHE_PRESENTATION: u16 = 1 << 7;
const NODE_IN_TOP_LAYER: u16 = 1 << 8;
const NODE_INERT_FORCE_TRUE: u16 = 1 << 9;
const NODE_INERT_FORCE_FALSE: u16 = 1 << 10;

// Packed pseudo-class snapshot bits (`FlatTree::pseudo_bits`).
const PSEUDO_IS_LINK: u32 = 1 << 0;
const PSEUDO_HOVER: u32 = 1 << 1;
const PSEUDO_ACTIVE: u32 = 1 << 2;
const PSEUDO_FOCUS: u32 = 1 << 3;
const PSEUDO_FOCUS_VISIBLE: u32 = 1 << 4;
const PSEUDO_FOCUS_WITHIN: u32 = 1 << 5;
const PSEUDO_CHECKED: u32 = 1 << 6;
const PSEUDO_INDETERMINATE: u32 = 1 << 7;
const PSEUDO_DISABLED: u32 = 1 << 8;
const PSEUDO_ENABLED: u32 = 1 << 9;
const PSEUDO_DEFAULT: u32 = 1 << 10;
const PSEUDO_PLACEHOLDER_SHOWN: u32 = 1 << 11;
const PSEUDO_READ_ONLY: u32 = 1 << 12;
const PSEUDO_READ_WRITE: u32 = 1 << 13;
const PSEUDO_REQUIRED: u32 = 1 << 14;
const PSEUDO_OPTIONAL: u32 = 1 << 15;
const PSEUDO_DEFINED: u32 = 1 << 16;
const PSEUDO_TARGET: u32 = 1 << 17;
const PSEUDO_OPEN: u32 = 1 << 18;
const PSEUDO_INTERNAL_LIST_BOX: u32 = 1 << 19;
const PSEUDO_INTERNAL_MULTI_SELECT_FOCUS: u32 = 1 << 20;
const PSEUDO_DIR_RTL: u32 = 1 << 21;
const PSEUDO_VALID: u32 = 1 << 22;
const PSEUDO_INVALID: u32 = 1 << 23;
const PSEUDO_IN_RANGE: u32 = 1 << 24;
const PSEUDO_OUT_OF_RANGE: u32 = 1 << 25;
const PSEUDO_USER_VALID: u32 = 1 << 26;
const PSEUDO_USER_INVALID: u32 = 1 << 27;
const PSEUDO_MODAL: u32 = 1 << 28;
const PSEUDO_POPOVER_OPEN: u32 = 1 << 29;
const PSEUDO_FULLSCREEN: u32 = 1 << 30;

// Per-node output flags written by workers (`StyleOutput::Styled::out_flags`).
pub(crate) const OUT_STYLE_CHANGED: u16 = 1 << 0;
pub(crate) const OUT_RENDERED: u16 = 1 << 1;
pub(crate) const OUT_NEEDS_CONTENT_ATTR: u16 = 1 << 2;
pub(crate) const OUT_VIEWPORT_USED: u16 = 1 << 3;
pub(crate) const OUT_DELEGATE_CHILDREN_ELEMENT: u16 = 1 << 4;
pub(crate) const OUT_DELEGATE_CHILDREN_SUBTREE: u16 = 1 << 5;
pub(crate) const OUT_DELEGATE_CHILDREN_ANIMATED: u16 = 1 << 6;
pub(crate) const OUT_CLEAR_EXPLICIT_INHERITANCE: u16 = 1 << 7;
pub(crate) const OUT_FONT_METRIC_USED: u16 = 1 << 8;
pub(crate) const OUT_ROOT_FONT_METRIC_USED: u16 = 1 << 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum WorkMode {
    /// Read-only ancestor / ancestor-sibling context node (`idx < work_start`).
    Context = 0,
    /// Clean sibling (`subtree_size == 1`); delegates if parent changes mode.
    Skip = 1,
    /// Shadow host, `<slot>`, UA shadow control, animated, or moved subtree
    /// (`subtree_size == 1`); delegated to single-threaded `Walk` in Phase 3.
    DelegateSubtree = 2,
    /// Clean wrapper element with dirty flattened children.
    CleanContainer = 3,
    /// `LOCAL_STYLE_RECALC` with no element children (`subtree_size == 1`).
    LocalLeaf = 4,
    /// `LOCAL_STYLE_RECALC` with unflattened clean element children (`subtree_size == 1`).
    LocalOnly = 5,
    /// `LOCAL_STYLE_RECALC` + `CHILD_NEEDS_STYLE_RECALC` with flattened children.
    LocalWithChildren = 6,
    /// `Mode::Subtree` / `NEEDS_STYLE_RECALC` with all light-DOM descendants flattened.
    Subtree = 7,
}

#[derive(Clone, Copy, Default)]
struct SliceRange {
    start: u32,
    len: u32,
}

#[derive(Clone, Copy)]
struct FlatAttr {
    qname: QualifiedName,
    ns: NameId,
    local: NameId,
    val_addr: usize,
    val_start: u32,
    val_len: u32,
}

/// Output produced by parallel style workers for each node in `work_start..len`.
pub(crate) enum StyleOutput {
    Skipped,
    CleanContainer,
    Delegate {
        parent_style: Arc<ComputedStyle>,
        layout_parent: Arc<ComputedStyle>,
        rendered: bool,
        parent_changed: bool,
        mode: Mode,
    },
    Styled {
        style: Arc<ComputedStyle>,
        pseudo: Option<Box<PseudoStyles>>,
        presentation: Option<(Arc<CssPropertyValueSet>, Option<NonZeroU64>)>,
        out_flags: u16,
    },
}

/// Reusable per-worker scratch state held inside [`FlatTreeArena`].
///
/// Locked strictly around leaf sequential work units (never held across
/// `rayon::join` or `par_iter_mut`), indexed by `rayon::current_thread_index()`
/// so locks are uncontended and deadlock-free in 100% safe Rust.
struct WorkerScratch {
    bloom: StyleBloom,
    bloom_path: Vec<u32>,
    mpc_l1: MatchedPropertiesCache,
    pres_l1: style_resolver::PresentationAttributeCache<NameId>,
    whole_l1: WholeElementPresentationCache,
    matched_multi: Vec<(u8, u32, u32, u16)>,
    match_caches: MatchCaches<u32>,
    scope_frame: ScopeFrame<u32>,
    matched: usize,
    touched: bool,
}

impl WorkerScratch {
    fn new() -> Self {
        Self {
            bloom: StyleBloom::new(),
            bloom_path: Vec::new(),
            mpc_l1: MatchedPropertiesCache::with_sets(L1_MPC_SETS),
            pres_l1: style_resolver::PresentationAttributeCache::with_sets(L1_PRES_SETS),
            whole_l1: WholeElementPresentationCache::with_sets(L1_WHOLE_SETS),
            matched_multi: Vec::new(),
            match_caches: MatchCaches::default(),
            scope_frame: ScopeFrame::default(),
            matched: 0,
            touched: false,
        }
    }

    /// Synchronizes `self.bloom` to contain the exact ancestor chain from the
    /// document root down to and including `parent_idx`, using an LCA diff so
    /// consecutive sibling chunks under the same parent are an O(1) no-op.
    fn sync_bloom_to(&mut self, tree: &FlatTree, parent_idx: u32) {
        if self.bloom_path.last() == Some(&parent_idx) {
            return;
        }
        let mut target: SmallVec<[u32; 32]> = SmallVec::new();
        let mut at = parent_idx;
        while at != NONE_IDX {
            target.push(at);
            at = tree.parent[at as usize];
        }
        target.reverse();
        let lca = self
            .bloom_path
            .iter()
            .zip(&target)
            .take_while(|(a, b)| a == b)
            .count();
        let pops = self.bloom_path.len().saturating_sub(lca);
        for _ in 0..pops {
            self.bloom.pop();
        }
        self.bloom_path.truncate(lca);
        for &node_idx in &target[lca..] {
            push_flat_bloom(&mut self.bloom, tree, node_idx);
            self.bloom_path.push(node_idx);
        }
    }

    fn reset_after_merge(&mut self) {
        if self.touched {
            self.bloom.clear();
            self.bloom_path.clear();
            self.mpc_l1.reset_entries();
            self.pres_l1.reset_entries();
            self.whole_l1.reset_entries();
            self.matched_multi.clear();
            if self.matched_multi.capacity() > MAX_RETAINED_MATCHED_MULTI {
                self.matched_multi.shrink_to(MAX_RETAINED_MATCHED_MULTI);
            }
            self.match_caches.clear();
            self.scope_frame.clear();
            self.scope_frame.shrink_if_large();
            self.matched = 0;
            self.touched = false;
        }
    }
}

/// Pure `Send + Sync` SoA snapshot of a light-DOM subtree plus its context
/// ancestor prefix (no `'gc` lifetime, zero thread-local references).
pub(crate) struct FlatTree {
    pub(crate) work_start: u32,
    pub(crate) scope_parent_idx: u32,
    parent: Vec<u32>,
    pub(crate) subtree_size: Vec<u32>,
    first_child: Vec<u32>,
    prev_sibling: Vec<u32>,
    next_sibling: Vec<u32>,
    sibling_index: Vec<(i32, i32)>,
    work_mode: Vec<WorkMode>,
    qname: Vec<QualifiedName>,
    local: Vec<NameId>,
    namespace: Vec<NameId>,
    local_hash: Vec<u32>,
    ns_hash: Vec<u32>,
    id_addr: Vec<usize>,
    id_hash: Vec<u32>,
    id_str: Vec<SliceRange>,
    attr_bloom: Vec<u64>,
    attr_bits: Vec<u64>,
    class_range: Vec<SliceRange>,
    attr_range: Vec<SliceRange>,
    pub(crate) node_flags: Vec<u16>,
    pseudo_bits: Vec<u32>,
    control: Vec<Option<style_resolver::FormControl>>,
    pub(crate) inline_style: Vec<Option<Arc<CssPropertyValueSet>>>,
    old_style: Vec<Option<Arc<ComputedStyle>>>,
    cached_presentation: Vec<Option<(Arc<CssPropertyValueSet>, Option<NonZeroU64>)>>,
    pub(crate) selector_flags: Vec<AtomicU16>,
    pub(crate) state_deps: Vec<AtomicU32>,
    pub(crate) doc_selector_flags: AtomicU16,
    classes: Vec<dom::ClassName>,
    attrs: Vec<FlatAttr>,
    strings: String,
    window_inactive: bool,
    document_content_language: String,
    has_any_lang_attr: bool,
    seen_dir: bool,
    hint_names: HtmlHintNames,
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<FlatTree>();
    assert_send_sync::<StyleOutput>();
    assert_send_sync::<FlatTreeArena>();
};

impl Default for FlatTree {
    fn default() -> Self {
        Self {
            work_start: 0,
            scope_parent_idx: NONE_IDX,
            parent: Vec::new(),
            subtree_size: Vec::new(),
            first_child: Vec::new(),
            prev_sibling: Vec::new(),
            next_sibling: Vec::new(),
            sibling_index: Vec::new(),
            work_mode: Vec::new(),
            qname: Vec::new(),
            local: Vec::new(),
            namespace: Vec::new(),
            local_hash: Vec::new(),
            ns_hash: Vec::new(),
            id_addr: Vec::new(),
            id_hash: Vec::new(),
            id_str: Vec::new(),
            attr_bloom: Vec::new(),
            attr_bits: Vec::new(),
            class_range: Vec::new(),
            attr_range: Vec::new(),
            node_flags: Vec::new(),
            pseudo_bits: Vec::new(),
            control: Vec::new(),
            inline_style: Vec::new(),
            old_style: Vec::new(),
            cached_presentation: Vec::new(),
            selector_flags: Vec::new(),
            state_deps: Vec::new(),
            doc_selector_flags: AtomicU16::new(0),
            classes: Vec::new(),
            attrs: Vec::new(),
            strings: String::new(),
            window_inactive: false,
            document_content_language: String::new(),
            has_any_lang_attr: false,
            seen_dir: false,
            hint_names: HtmlHintNames::capture(),
        }
    }
}

impl FlatTree {
    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.parent.len()
    }

    #[inline]
    pub(crate) fn work_len(&self) -> usize {
        self.len().saturating_sub(self.work_start as usize)
    }

    #[inline]
    pub(crate) fn parent_of(&self, idx: u32) -> Option<u32> {
        let p = self.parent[idx as usize];
        (p != NONE_IDX).then_some(p)
    }

    fn clear(&mut self) {
        self.work_start = 0;
        self.scope_parent_idx = NONE_IDX;
        self.parent.clear();
        self.subtree_size.clear();
        self.first_child.clear();
        self.prev_sibling.clear();
        self.next_sibling.clear();
        self.sibling_index.clear();
        self.work_mode.clear();
        self.qname.clear();
        self.local.clear();
        self.namespace.clear();
        self.local_hash.clear();
        self.ns_hash.clear();
        self.id_addr.clear();
        self.id_hash.clear();
        self.id_str.clear();
        self.attr_bloom.clear();
        self.attr_bits.clear();
        self.class_range.clear();
        self.attr_range.clear();
        self.node_flags.clear();
        self.pseudo_bits.clear();
        self.control.clear();
        self.inline_style.clear();
        self.old_style.clear();
        self.cached_presentation.clear();
        self.selector_flags.clear();
        self.state_deps.clear();
        *self.doc_selector_flags.get_mut() = 0;
        self.classes.clear();
        self.attrs.clear();
        self.strings.clear();
        self.window_inactive = false;
        self.document_content_language.clear();
        self.has_any_lang_attr = false;
        self.seen_dir = false;
    }

    fn shrink_if_large(&mut self) {
        macro_rules! cap_vec {
            ($v:expr, $max:expr) => {
                if $v.capacity() > $max {
                    $v.shrink_to($max);
                }
            };
        }
        cap_vec!(self.parent, MAX_RETAINED_NODES);
        cap_vec!(self.subtree_size, MAX_RETAINED_NODES);
        cap_vec!(self.first_child, MAX_RETAINED_NODES);
        cap_vec!(self.prev_sibling, MAX_RETAINED_NODES);
        cap_vec!(self.next_sibling, MAX_RETAINED_NODES);
        cap_vec!(self.sibling_index, MAX_RETAINED_NODES);
        cap_vec!(self.work_mode, MAX_RETAINED_NODES);
        cap_vec!(self.qname, MAX_RETAINED_NODES);
        cap_vec!(self.local, MAX_RETAINED_NODES);
        cap_vec!(self.namespace, MAX_RETAINED_NODES);
        cap_vec!(self.local_hash, MAX_RETAINED_NODES);
        cap_vec!(self.ns_hash, MAX_RETAINED_NODES);
        cap_vec!(self.id_addr, MAX_RETAINED_NODES);
        cap_vec!(self.id_hash, MAX_RETAINED_NODES);
        cap_vec!(self.id_str, MAX_RETAINED_NODES);
        cap_vec!(self.attr_bloom, MAX_RETAINED_NODES);
        cap_vec!(self.attr_bits, MAX_RETAINED_NODES);
        cap_vec!(self.class_range, MAX_RETAINED_NODES);
        cap_vec!(self.attr_range, MAX_RETAINED_NODES);
        cap_vec!(self.node_flags, MAX_RETAINED_NODES);
        cap_vec!(self.pseudo_bits, MAX_RETAINED_NODES);
        cap_vec!(self.control, MAX_RETAINED_NODES);
        cap_vec!(self.inline_style, MAX_RETAINED_NODES);
        cap_vec!(self.old_style, MAX_RETAINED_NODES);
        cap_vec!(self.cached_presentation, MAX_RETAINED_NODES);
        cap_vec!(self.selector_flags, MAX_RETAINED_NODES);
        cap_vec!(self.state_deps, MAX_RETAINED_NODES);
        cap_vec!(self.classes, MAX_RETAINED_CLASSES);
        cap_vec!(self.attrs, MAX_RETAINED_ATTRS);
        cap_vec!(self.strings, MAX_RETAINED_STR_BYTES);
    }

    #[inline(always)]
    fn classes_of(&self, idx: u32) -> &[dom::ClassName] {
        let range = self.class_range[idx as usize];
        let start = range.start as usize;
        let end = start.saturating_add(range.len as usize);
        &self.classes[start..end]
    }

    #[inline(always)]
    fn attrs_of(&self, idx: u32) -> &[FlatAttr] {
        let range = self.attr_range[idx as usize];
        let start = range.start as usize;
        let end = start.saturating_add(range.len as usize);
        &self.attrs[start..end]
    }

    #[inline(always)]
    fn str_slice(&self, start: u32, len: u32) -> &str {
        let s = start as usize;
        let e = s.saturating_add(len as usize);
        &self.strings[s..e]
    }

    #[inline(always)]
    fn id_str(&self, idx: u32) -> Option<&str> {
        if self.id_addr[idx as usize] == 0 {
            return None;
        }
        let range = self.id_str[idx as usize];
        Some(self.str_slice(range.start, range.len))
    }

    fn push_str(&mut self, text: &str) -> (u32, u32) {
        let start = u32::try_from(self.strings.len()).expect("FlatTree string arena under 4 GiB");
        let len = u32::try_from(text.len()).expect("attribute value under 4 GiB");
        self.strings.push_str(text);
        (start, len)
    }

    /// Finds the ancestor HTML `<table>` for an HTML `<td>`/`<th>` cell, if any
    /// (`cell -> tr -> [thead|tbody|tfoot] -> table`), returning its `FlatTree`
    /// node index.
    fn cell_table_idx(&self, idx: u32) -> Option<u32> {
        use names::local;
        let is_html = |node: u32, locals: &[NameId]| {
            self.namespace[node as usize] == names::HTML_NAMESPACE
                && locals.contains(&self.local[node as usize])
        };
        let row = self.parent_of(idx).filter(|&r| is_html(r, &[local::TR]))?;
        let mut parent = self.parent_of(row)?;
        if is_html(parent, &[local::THEAD, local::TBODY, local::TFOOT]) {
            parent = self.parent_of(parent)?;
        }
        is_html(parent, &[local::TABLE]).then_some(parent)
    }
}

/// Reusable arena owned by `StyleEngine` across recalcs: retains `FlatTree`
/// SoA buffers, output slots, and per-worker `WorkerScratch` caches.
#[derive(Default)]
pub(crate) struct FlatTreeArena {
    pub(crate) tree: FlatTree,
    pub(crate) outputs: Vec<StyleOutput>,
    scratches: Vec<Mutex<WorkerScratch>>,
}

impl FlatTreeArena {
    pub(crate) fn prepare_scratches(&mut self, num_threads: usize, env: &Environment) {
        if self.scratches.len() < num_threads {
            let needed = num_threads.saturating_sub(self.scratches.len());
            for _ in 0..needed {
                self.scratches.push(Mutex::new(WorkerScratch::new()));
            }
        }
        for slot in &mut self.scratches[..num_threads] {
            let scratch = slot.get_mut().unwrap_or_else(|e| e.into_inner());
            scratch.mpc_l1.sync_environment(env);
        }
    }

    pub(crate) fn clear_and_shrink(&mut self) {
        self.tree.clear();
        self.tree.shrink_if_large();
        self.outputs.clear();
        if self.outputs.capacity() > MAX_RETAINED_NODES {
            self.outputs.shrink_to(MAX_RETAINED_NODES);
        }
    }

    /// Merges all touched worker L1 caches and matched-selector counts back
    /// into the main-thread L2 caches in deterministic worker index order, then
    /// resets worker scratch state for the next parallel recalc.
    pub(crate) fn merge_and_reset_scratches(
        &mut self,
        num_threads: usize,
        l2_mpc: &mut MatchedPropertiesCache,
        l2_pres: &mut style_resolver::PresentationAttributeCache<NameId>,
        l2_whole: &mut WholeElementPresentationCache,
        matched_out: &mut usize,
    ) {
        let count = num_threads.min(self.scratches.len());
        for slot in &mut self.scratches[..count] {
            let scratch = slot.get_mut().unwrap_or_else(|e| e.into_inner());
            if !scratch.touched {
                continue;
            }
            l2_mpc.merge_hot_from(&scratch.mpc_l1);
            l2_pres.merge_from(&scratch.pres_l1);
            l2_whole.merge_from(&scratch.whole_l1);
            *matched_out = matched_out.wrapping_add(scratch.matched);
            scratch.reset_after_merge();
        }
    }
}

/// Read-only `MatchElement` handle over a `FlatTree` node (16 bytes, `Copy`).
#[derive(Clone, Copy)]
struct FlatMatchElement<'t> {
    tree: &'t FlatTree,
    idx: u32,
}

impl PartialEq for FlatMatchElement<'_> {
    #[inline(always)]
    fn eq(&self, other: &Self) -> bool {
        self.idx == other.idx
    }
}

impl Eq for FlatMatchElement<'_> {}

impl<'t> FlatMatchElement<'t> {
    #[inline(always)]
    fn new(tree: &'t FlatTree, idx: u32) -> Self {
        Self { tree, idx }
    }

    #[inline(always)]
    fn with(self, idx: u32) -> Self {
        Self {
            tree: self.tree,
            idx,
        }
    }

    fn language(self) -> &'t str {
        if self.tree.has_any_lang_attr {
            let mut at = self.idx;
            while at != NONE_IDX {
                for attr in self.tree.attrs_of(at) {
                    if attr.ns == names::NONE && attr.local == names::local::LANG {
                        return self.tree.str_slice(attr.val_start, attr.val_len);
                    }
                }
                at = self.tree.parent[at as usize];
            }
        }
        &self.tree.document_content_language
    }
}

impl MatchElement for FlatMatchElement<'_> {
    type Id = u32;

    #[inline(always)]
    fn id(self) -> u32 {
        self.idx
    }

    #[inline(always)]
    fn local_name(self) -> NameId {
        self.tree.local[self.idx as usize]
    }

    #[inline(always)]
    fn namespace(self) -> NameId {
        self.tree.namespace[self.idx as usize]
    }

    #[inline]
    fn matches_id(self, addr: usize, text: &str, ascii_ci: bool) -> bool {
        let id_addr = self.tree.id_addr[self.idx as usize];
        if id_addr == 0 {
            return false;
        }
        if !ascii_ci && addr != 0 {
            return id_addr == addr;
        }
        let Some(actual) = self.tree.id_str(self.idx) else {
            return false;
        };
        if ascii_ci {
            actual.eq_ignore_ascii_case(text)
        } else {
            actual == text
        }
    }

    #[inline]
    fn has_class(self, exact: NameId, lower: NameId, ascii_ci: bool) -> bool {
        let classes = self.tree.classes_of(self.idx);
        if ascii_ci {
            classes.iter().any(|c| c.lower == lower)
        } else {
            classes.iter().any(|c| c.name == exact)
        }
    }

    #[inline]
    fn has_attr(self, ns: Option<NameId>, local: NameId) -> bool {
        self.tree
            .attrs_of(self.idx)
            .iter()
            .any(|attr| attr.local == local && ns.is_none_or(|want| attr.ns == want))
    }

    #[inline]
    fn attr_matches(
        self,
        ns: Option<NameId>,
        local: NameId,
        op: AttrSelectorOperator,
        val: &str,
        val_addr: usize,
        case: CaseSensitivity,
    ) -> bool {
        let fast_eq = op == AttrSelectorOperator::Equal
            && case == CaseSensitivity::CaseSensitive
            && val_addr != 0;
        self.tree.attrs_of(self.idx).iter().any(|attr| {
            if attr.local != local || ns.is_some_and(|want| attr.ns != want) {
                return false;
            }
            if fast_eq {
                return attr.val_addr == val_addr;
            }
            op.eval_str(self.tree.str_slice(attr.val_start, attr.val_len), val, case)
        })
    }

    #[inline(always)]
    fn parent_element(self) -> Option<Self> {
        self.tree.parent_of(self.idx).map(|p| self.with(p))
    }

    #[inline(always)]
    fn prev_sibling_element(self) -> Option<Self> {
        let prev = self.tree.prev_sibling[self.idx as usize];
        (prev != NONE_IDX).then(|| self.with(prev))
    }

    #[inline(always)]
    fn next_sibling_element(self) -> Option<Self> {
        let next = self.tree.next_sibling[self.idx as usize];
        (next != NONE_IDX).then(|| self.with(next))
    }

    #[inline(always)]
    fn first_element_child(self) -> Option<Self> {
        let first = self.tree.first_child[self.idx as usize];
        (first != NONE_IDX).then(|| self.with(first))
    }

    #[inline(always)]
    fn is_root(self) -> bool {
        self.tree.node_flags[self.idx as usize] & NODE_IS_ROOT != 0
    }

    #[inline(always)]
    fn is_empty(self) -> bool {
        self.tree.node_flags[self.idx as usize] & NODE_IS_EMPTY != 0
    }

    #[inline(always)]
    fn parent_node_is_shadow_root(self) -> bool {
        false
    }

    #[inline(always)]
    fn containing_shadow_host(self) -> Option<Self> {
        None
    }

    #[inline(always)]
    fn is_html_slot_element(self) -> bool {
        false
    }

    #[inline(always)]
    fn assigned_slot(self) -> Option<Self> {
        None
    }

    #[inline(always)]
    fn matches_shadow_pseudo_id(self, _: &str) -> bool {
        false
    }

    #[inline(always)]
    fn is_link(self) -> bool {
        self.tree.pseudo_bits[self.idx as usize] & PSEUDO_IS_LINK != 0
    }

    #[inline(always)]
    fn matches_simple_pseudo_class(self, pc: crate::matcher::SimplePseudoClass) -> bool {
        use crate::matcher::SimplePseudoClass as P;
        let bits = self.tree.pseudo_bits[self.idx as usize];
        let mask = match pc {
            P::Link | P::AnyLink => PSEUDO_IS_LINK,
            P::Visited => return false,
            P::Hover => PSEUDO_HOVER,
            P::Active => PSEUDO_ACTIVE,
            P::Focus => PSEUDO_FOCUS,
            P::FocusVisible => PSEUDO_FOCUS_VISIBLE,
            P::FocusWithin => PSEUDO_FOCUS_WITHIN,
            P::Checked => PSEUDO_CHECKED,
            P::Indeterminate => PSEUDO_INDETERMINATE,
            P::Disabled => PSEUDO_DISABLED,
            P::Enabled => PSEUDO_ENABLED,
            P::Default => PSEUDO_DEFAULT,
            P::PlaceholderShown => PSEUDO_PLACEHOLDER_SHOWN,
            P::ReadOnly => PSEUDO_READ_ONLY,
            P::ReadWrite => PSEUDO_READ_WRITE,
            P::Required => PSEUDO_REQUIRED,
            P::Optional => PSEUDO_OPTIONAL,
            P::Valid => PSEUDO_VALID,
            P::Invalid => PSEUDO_INVALID,
            P::UserValid => PSEUDO_USER_VALID,
            P::UserInvalid => PSEUDO_USER_INVALID,
            P::InRange => PSEUDO_IN_RANGE,
            P::OutOfRange => PSEUDO_OUT_OF_RANGE,
            P::Defined => PSEUDO_DEFINED,
            P::Target => PSEUDO_TARGET,
            P::Open => PSEUDO_OPEN,
            P::Modal => PSEUDO_MODAL,
            P::PopoverOpen => PSEUDO_POPOVER_OPEN,
            P::Fullscreen => PSEUDO_FULLSCREEN,
            P::WindowInactive => return self.tree.window_inactive,
            // No element is a part of a scrollbar.
            P::Scrollbar(_) => return false,
            P::InternalListBox => PSEUDO_INTERNAL_LIST_BOX,
            P::InternalMultiSelectFocus => PSEUDO_INTERNAL_MULTI_SELECT_FOCUS,
            // A `<details>` is a shadow host: its summary is styled with it on
            // the main thread, and the UA's rules, the only ones to use this,
            // ask it of the element they style alone.
            P::InternalDetailsSummary => return false,
            // Nor is a part of a UA shadow tree styled here.
            P::InternalHostHasNativeLook | P::InternalImageIsSized | P::InternalImageIsBroken => {
                return false;
            }
        };
        bits & mask != 0
    }

    #[inline(always)]
    fn forced_pseudo_class(self, _: &PseudoClass) -> Option<bool> {
        None
    }

    #[inline]
    fn matches_lang(self, ranges: &[LangRange]) -> bool {
        let language = self.language();
        ranges.iter().any(|range| range.matches(language))
    }

    #[inline(always)]
    fn matches_dir(self, rtl: bool) -> bool {
        (self.tree.pseudo_bits[self.idx as usize] & PSEUDO_DIR_RTL != 0) == rtl
    }

    #[inline(always)]
    fn sibling_element_index(self) -> Option<(i32, i32)> {
        let pair = self.tree.sibling_index[self.idx as usize];
        (pair.0 > 0).then_some(pair)
    }
}

#[inline(always)]
fn atomic_or_u16(slot: &AtomicU16, bits: u16) {
    if bits != 0 && slot.load(Ordering::Relaxed) & bits != bits {
        slot.fetch_or(bits, Ordering::Relaxed);
    }
}

#[inline(always)]
fn atomic_or_u32(slot: &AtomicU32, bits: u32) {
    if bits != 0 && slot.load(Ordering::Relaxed) & bits != bits {
        slot.fetch_or(bits, Ordering::Relaxed);
    }
}

/// Lock-free atomic side-effect sink for parallel `FlatTree` matching:
/// accumulates subject `state_deps` locally and uses check-before-`fetch_or`
/// on shared `AtomicU32` arrays to eliminate steady-state cache-line bouncing.
struct FlatSink<'t> {
    tree: &'t FlatTree,
    subject: u32,
    subject_states: u32,
}

impl<'t> FlatSink<'t> {
    #[inline(always)]
    fn new(tree: &'t FlatTree, subject: u32) -> Self {
        Self {
            tree,
            subject,
            subject_states: 0,
        }
    }

    #[inline(always)]
    fn flush(self) {
        if self.subject_states != 0 {
            atomic_or_u32(
                &self.tree.state_deps[self.subject as usize],
                self.subject_states,
            );
        }
    }
}

impl<'t> MatchSink<FlatMatchElement<'t>> for FlatSink<'t> {
    const NEEDS_FLAGS: bool = true;
    const NEEDS_STATE_DEPS: bool = true;

    #[inline]
    fn apply_selector_flags(&mut self, element: FlatMatchElement<'t>, flags: ElementSelectorFlags) {
        let bits = |flags: ElementSelectorFlags| {
            u16::try_from(flags.bits()).expect("the flags kept fit in 16 bits")
        };
        let own = flags.for_self();
        if !own.is_empty() {
            atomic_or_u16(&self.tree.selector_flags[element.idx as usize], bits(own));
        }
        let parent = flags.for_parent();
        if !parent.is_empty() {
            if let Some(parent_idx) = self.tree.parent_of(element.idx) {
                atomic_or_u16(&self.tree.selector_flags[parent_idx as usize], bits(parent));
            } else if self.tree.node_flags[element.idx as usize] & NODE_IS_ROOT != 0 {
                atomic_or_u16(&self.tree.doc_selector_flags, bits(parent));
            }
        }
    }

    #[inline(always)]
    fn record_state_dep(&mut self, element: FlatMatchElement<'t>, state_bits: u32) {
        if element.idx == self.subject {
            self.subject_states |= state_bits;
        } else {
            atomic_or_u32(&self.tree.state_deps[element.idx as usize], state_bits);
        }
    }
}

#[inline]
fn push_flat_bloom(bloom: &mut StyleBloom, tree: &FlatTree, idx: u32) {
    let i = idx as usize;
    let id_hash = (tree.id_addr[i] != 0).then_some(tree.id_hash[i]);
    bloom.push_precomputed(
        tree.local_hash[i],
        tree.ns_hash[i],
        id_hash,
        tree.classes_of(idx),
    );
}

/// Result of probing whether a light-DOM container holds enough non-delegated
/// dirty elements to justify parallel `FlatTree` execution.
#[derive(Clone, Copy)]
pub(crate) struct ThresholdProbe {
    pub(crate) reached: bool,
    /// Whether the probe skipped at least one animated/removed light-DOM
    /// wrapper that has light-DOM children (so callers keep probing deeper
    /// along the dirty path to parallelize its non-animated subtree).
    pub(crate) skipped_light_delegate: bool,
}

#[inline]
fn is_animated_or_removed_delegate<'gc>(
    cx: &Cx<'_, 'gc>,
    element: NodeRef<'gc>,
    has_seen_animations: bool,
) -> bool {
    has_seen_animations
        && (cx.element_has_animations(element)
            || cx.element_has_pseudo_animations(element)
            || cx.animations_moved_on(element)
            || cx.removed_since_styled(element))
}

/// Fast bounded probe counting non-delegated dirty elements under `parent`'s
/// light-DOM children up to `threshold`. Stops immediately once
/// `count >= threshold`, so small subtrees return in `O(dirty_count)` and
/// callers disable probing for descendants once a subtree falls below
/// `threshold` (unless a delegated light-DOM wrapper was skipped).
pub(crate) fn reaches_parallel_threshold<'gc>(
    cx: &Cx<'_, 'gc>,
    parent: NodeRef<'gc>,
    mode: Mode,
    threshold: usize,
) -> ThresholdProbe {
    if threshold == 0 {
        return ThresholdProbe {
            reached: true,
            skipped_light_delegate: false,
        };
    }
    let has_seen_animations = cx.has_seen_animations();
    let mut count = 0usize;
    let mut skipped_light_delegate = false;
    let mut stack: SmallVec<[(NodeRef<'gc>, Mode); 32]> = SmallVec::new();
    let mut child = cx.first_child(parent);
    while let Some(node) = child {
        child = cx.next_sibling(node);
        if cx.kind(node) == NodeKind::Element {
            stack.push((node, mode));
        }
    }
    while let Some((node, cur_mode)) = stack.pop() {
        if cx.is_shadow_host(node) || cx.is_slot(node) || cx.user_agent_shadow_root(node).is_some()
        {
            continue;
        }
        if is_animated_or_removed_delegate(cx, node, has_seen_animations) {
            if cx.first_child(node).is_some() {
                skipped_light_delegate = true;
            }
            continue;
        }
        let flags = cx.style_flags(node);
        let subtree = cur_mode == Mode::Subtree || flags.contains(StyleFlags::NEEDS_STYLE_RECALC);
        let own =
            subtree || cur_mode == Mode::Element || flags.contains(StyleFlags::LOCAL_STYLE_RECALC);
        if own {
            count = count.saturating_add(1);
            if count >= threshold {
                return ThresholdProbe {
                    reached: true,
                    skipped_light_delegate,
                };
            }
        }
        if subtree || flags.contains(StyleFlags::CHILD_NEEDS_STYLE_RECALC) {
            let child_mode = if subtree { Mode::Subtree } else { Mode::Clean };
            let mut at = cx.first_child(node);
            while let Some(c) = at {
                at = cx.next_sibling(c);
                if cx.kind(c) == NodeKind::Element {
                    stack.push((c, child_mode));
                }
            }
        }
    }
    ThresholdProbe {
        reached: false,
        skipped_light_delegate,
    }
}

/// Immutable main-thread configuration passed into flattening.
pub(crate) struct FlattenConfig<'s> {
    pub(crate) ua: &'s RuleIndex,
    pub(crate) author: &'s [ScopedIndex],
    pub(crate) svg_table: Option<&'s SvgHintTable>,
    pub(crate) has_seen_animations: bool,
    pub(crate) has_containers: bool,
    pub(crate) moved: bool,
}

struct FlattenInfo<'s, 'gc> {
    ua: &'s RuleIndex,
    author: &'s [ScopedIndex],
    svg_table: Option<&'s SvgHintTable>,
    any_author_attr: bool,
    uses_style_attr: bool,
    uses_class_attr: bool,
    uses_id_attr: bool,
    uses_validity_state: bool,
    uses_user_validity_state: bool,
    uses_range_state: bool,
    seen_dir: bool,
    seen_editing: bool,
    has_seen_animations: bool,
    has_containers: bool,
    moved: bool,
    modal_dialog: Option<NodeRef<'gc>>,
}

impl FlattenInfo<'_, '_> {
    #[inline]
    fn selector_reads_attr(&self, local: NameId) -> bool {
        self.ua.names.attributes.contains(&local)
            || self
                .author
                .iter()
                .any(|entry| entry.index.names.attributes.contains(&local))
    }
}

/// Flattens `scope_parent`'s ancestor context prefix and light-DOM work
/// children into `arena.tree` in DFS preorder, returning the parallel-indexed
/// `Vec<NodeRef<'gc>>` kept strictly on the main thread (or `None` if an
/// ancestor exceeded `MAX_ANCESTOR_SIBLINGS` under ancestor sibling selectors).
pub(crate) fn flatten_for_parallel<'gc>(
    cx: &Cx<'_, 'gc>,
    token: &LocalToken,
    document: NodeRef<'gc>,
    scope_parent: NodeRef<'gc>,
    mode: Mode,
    cfg: FlattenConfig<'_>,
    arena: &mut FlatTreeArena,
) -> Option<Vec<NodeRef<'gc>>> {
    let any_author_attr = cfg
        .author
        .iter()
        .any(|entry| entry.index.has_attr_selectors);
    let uses_attr = |id: NameId| {
        cfg.ua.names.attributes.contains(&id)
            || cfg
                .author
                .iter()
                .any(|entry| entry.index.names.attributes.contains(&id))
    };
    let ancestor_positional = cfg.ua.features.ancestor_positional
        || cfg
            .author
            .iter()
            .any(|entry| entry.index.features.ancestor_positional);
    let ancestor_sibling_or_type = cfg.ua.features.ancestor_sibling_or_type
        || cfg
            .author
            .iter()
            .any(|entry| entry.index.features.ancestor_sibling_or_type);

    let uses_state = |bit: u32| {
        cfg.ua.names.states & bit != 0
            || cfg
                .author
                .iter()
                .any(|entry| entry.index.names.states & bit != 0)
    };
    let info = FlattenInfo {
        ua: cfg.ua,
        author: cfg.author,
        svg_table: cfg.svg_table,
        any_author_attr,
        uses_style_attr: uses_attr(names::local::STYLE),
        uses_class_attr: uses_attr(names::CLASS),
        uses_id_attr: uses_attr(names::ID),
        uses_validity_state: uses_state(dom::AttributeChanges::VALIDITY),
        uses_user_validity_state: uses_state(dom::AttributeChanges::USER_VALIDITY),
        uses_range_state: uses_state(dom::AttributeChanges::RANGE),
        seen_dir: cx.has_seen_dir(),
        seen_editing: cx.has_seen_content_editable(),
        has_seen_animations: cfg.has_seen_animations,
        has_containers: cfg.has_containers,
        moved: cfg.moved,
        modal_dialog: cx.topmost_modal_dialog(document),
    };

    let tree = &mut arena.tree;
    tree.clear();
    tree.window_inactive = !cx
        .window_of(document)
        .is_some_and(|window| cx.page_focused(window));
    if let Some(lang) = cx.content_language(document) {
        tree.document_content_language = lang;
    }
    tree.seen_dir = info.seen_dir;
    tree.hint_names = HtmlHintNames::capture();

    // Collect ancestor chain `[<html>, ..., scope_parent]` (outermost first).
    let mut chain: SmallVec<[NodeRef<'gc>; 16]> = SmallVec::new();
    let mut at = Some(scope_parent);
    while let Some(node) = at {
        if cx.kind(node) != NodeKind::Element {
            break;
        }
        chain.push(node);
        at = cx.parent(node);
    }
    chain.reverse();
    debug_assert!(!chain.is_empty(), "scope_parent must be an element");

    let mut nodes: Vec<NodeRef<'gc>> = Vec::with_capacity(256);

    // Build read-only context prefix `[0..work_start]`.
    let mut parent_idx = NONE_IDX;
    let mut ancestor_sibling_count = 0usize;
    for &ancestor in &chain {
        if ancestor_sibling_or_type && parent_idx != NONE_IDX {
            // Materialize all light-DOM element siblings of `ancestor` so
            // ancestor `+`/`~`/`:*-of-type`/`of S` selectors match identically.
            let dom_parent = cx.parent(ancestor).expect("element has parent");
            let mut elem_siblings: SmallVec<[NodeRef<'gc>; 16]> = SmallVec::new();
            let mut s = cx.first_child(dom_parent);
            while let Some(node) = s {
                s = cx.next_sibling(node);
                if cx.kind(node) == NodeKind::Element {
                    elem_siblings.push(node);
                }
            }
            ancestor_sibling_count = ancestor_sibling_count.saturating_add(elem_siblings.len());
            if ancestor_sibling_count > MAX_ANCESTOR_SIBLINGS {
                tree.clear();
                return None;
            }
            let total = i32::try_from(elem_siblings.len()).unwrap_or(i32::MAX);
            let mut prev_idx = NONE_IDX;
            let mut next_parent_idx = NONE_IDX;
            for (pos, &sib) in elem_siblings.iter().enumerate() {
                let from_start = i32::try_from(pos.saturating_add(1)).unwrap_or(i32::MAX);
                let from_end = total
                    .saturating_sub(i32::try_from(pos).unwrap_or(i32::MAX))
                    .max(1);
                let idx = push_context_node(
                    cx,
                    tree,
                    &mut nodes,
                    sib,
                    parent_idx,
                    (from_start, from_end),
                    &info,
                );
                if prev_idx != NONE_IDX {
                    tree.prev_sibling[idx as usize] = prev_idx;
                    tree.next_sibling[prev_idx as usize] = idx;
                }
                prev_idx = idx;
                if ::elise::Gc::ptr_eq(sib, ancestor) {
                    next_parent_idx = idx;
                }
            }
            parent_idx = next_parent_idx;
        } else {
            let sib_pair = if ancestor_positional {
                compute_sibling_index(cx, ancestor)
            } else {
                (0, 0)
            };
            let idx =
                push_context_node(cx, tree, &mut nodes, ancestor, parent_idx, sib_pair, &info);
            parent_idx = idx;
        }
    }

    let scope_parent_idx = parent_idx;
    tree.scope_parent_idx = scope_parent_idx;
    tree.work_start = u32::try_from(tree.len()).expect("FlatTree under 2^32 nodes");

    // Flatten `scope_parent`'s direct children recursively in DFS preorder.
    flatten_children(
        cx,
        token,
        tree,
        &mut nodes,
        scope_parent,
        scope_parent_idx,
        mode,
        &info,
    );

    let work_len = tree.work_len();
    arena.outputs.clear();
    arena.outputs.resize_with(work_len, || StyleOutput::Skipped);
    Some(nodes)
}

fn compute_sibling_index<'gc>(cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> (i32, i32) {
    let mut before = 0i32;
    let mut at = cx.previous_sibling(element);
    while let Some(node) = at {
        if cx.kind(node) == NodeKind::Element {
            before = before.saturating_add(1);
        }
        at = cx.previous_sibling(node);
    }
    let mut after = 0i32;
    let mut at = cx.next_sibling(element);
    while let Some(node) = at {
        if cx.kind(node) == NodeKind::Element {
            after = after.saturating_add(1);
        }
        at = cx.next_sibling(node);
    }
    (before.saturating_add(1), after.saturating_add(1))
}

fn node_is_empty<'gc>(cx: &Cx<'_, 'gc>, element: NodeRef<'gc>) -> bool {
    let mut child = cx.first_child(element);
    while let Some(node) = child {
        match cx.kind(node) {
            NodeKind::Element => return false,
            NodeKind::Text
                if cx
                    .text_data(node)
                    .is_some_and(|data| !data.borrow().to_str().is_empty()) =>
            {
                return false;
            }
            _ => {}
        }
        child = cx.next_sibling(node);
    }
    true
}

fn push_context_node<'gc>(
    cx: &Cx<'_, 'gc>,
    tree: &mut FlatTree,
    nodes: &mut Vec<NodeRef<'gc>>,
    element: NodeRef<'gc>,
    parent_idx: u32,
    sib_index: (i32, i32),
    info: &FlattenInfo<'_, 'gc>,
) -> u32 {
    let is_empty = node_is_empty(cx, element);
    push_node_record(
        cx,
        None,
        tree,
        nodes,
        element,
        parent_idx,
        sib_index,
        WorkMode::Context,
        is_empty,
        false,
        info,
    )
}

fn collect_direct_element_children<'gc>(
    cx: &Cx<'_, 'gc>,
    parent: NodeRef<'gc>,
) -> SmallVec<[NodeRef<'gc>; 16]> {
    // Collect direct element children first while clearing non-element style
    // flags (`Text`, `Comment`, etc.) so `assert_tree_style_clean` holds.
    let mut direct: SmallVec<[NodeRef<'gc>; 16]> = SmallVec::new();
    let mut child = cx.first_child(parent);
    while let Some(node) = child {
        child = cx.next_sibling(node);
        if cx.kind(node) != NodeKind::Element {
            cx.clear_style_flags(node);
            continue;
        }
        direct.push(node);
    }
    direct
}

#[expect(
    clippy::too_many_arguments,
    reason = "iterative DFS preorder flattener threads arena, DOM context, and mode"
)]
fn flatten_children<'gc>(
    cx: &Cx<'_, 'gc>,
    token: &LocalToken,
    tree: &mut FlatTree,
    nodes: &mut Vec<NodeRef<'gc>>,
    parent: NodeRef<'gc>,
    parent_idx: u32,
    mode: Mode,
    info: &FlattenInfo<'_, 'gc>,
) {
    struct FlattenFrame<'gc> {
        parent_idx: u32,
        mode: Mode,
        children: SmallVec<[NodeRef<'gc>; 16]>,
        pos: usize,
        first_child_idx: u32,
        prev_child_idx: u32,
        write_subtree_size: bool,
    }

    let root_children = collect_direct_element_children(cx, parent);
    if root_children.is_empty() {
        return;
    }
    let mut stack: SmallVec<[FlattenFrame<'gc>; 32]> = smallvec::smallvec![FlattenFrame {
        parent_idx,
        mode,
        children: root_children,
        pos: 0,
        first_child_idx: NONE_IDX,
        prev_child_idx: NONE_IDX,
        write_subtree_size: false,
    }];

    while let Some(frame) = stack.last_mut() {
        if frame.pos == frame.children.len() {
            let finished = stack.pop().expect("non-empty flatten stack");
            tree.first_child[finished.parent_idx as usize] = finished.first_child_idx;
            if finished.write_subtree_size {
                let end = u32::try_from(tree.len()).expect("FlatTree under 2^32 nodes");
                tree.subtree_size[finished.parent_idx as usize] =
                    end.saturating_sub(finished.parent_idx);
            }
            continue;
        }
        let pos = frame.pos;
        let total = i32::try_from(frame.children.len()).unwrap_or(i32::MAX);
        let el = frame.children[pos];
        let frame_parent_idx = frame.parent_idx;
        let frame_mode = frame.mode;
        frame.pos = pos.saturating_add(1);

        let from_start = i32::try_from(pos.saturating_add(1)).unwrap_or(i32::MAX);
        let from_end = total
            .saturating_sub(i32::try_from(pos).unwrap_or(i32::MAX))
            .max(1);
        let (idx, descend_mode) = flatten_element_record(
            cx,
            token,
            tree,
            nodes,
            el,
            frame_parent_idx,
            (from_start, from_end),
            frame_mode,
            info,
        );
        if frame.first_child_idx == NONE_IDX {
            frame.first_child_idx = idx;
        }
        if frame.prev_child_idx != NONE_IDX {
            tree.prev_sibling[idx as usize] = frame.prev_child_idx;
            tree.next_sibling[frame.prev_child_idx as usize] = idx;
        }
        frame.prev_child_idx = idx;

        if let Some(child_mode) = descend_mode {
            let direct = collect_direct_element_children(cx, el);
            if !direct.is_empty() {
                stack.push(FlattenFrame {
                    parent_idx: idx,
                    mode: child_mode,
                    children: direct,
                    pos: 0,
                    first_child_idx: NONE_IDX,
                    prev_child_idx: NONE_IDX,
                    write_subtree_size: true,
                });
            }
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "single-element FlatTree record builder threads arena, DOM context, and mode"
)]
fn flatten_element_record<'gc>(
    cx: &Cx<'_, 'gc>,
    token: &LocalToken,
    tree: &mut FlatTree,
    nodes: &mut Vec<NodeRef<'gc>>,
    element: NodeRef<'gc>,
    parent_idx: u32,
    sib_index: (i32, i32),
    mode: Mode,
    info: &FlattenInfo<'_, 'gc>,
) -> (u32, Option<Mode>) {
    let flags = cx.style_flags(element);
    let existing_style = cx.computed_style(element, token);
    let has_existing_style = existing_style.is_some();

    // Shadow hosts, `<slot>` elements, UA shadow controls, query containers,
    // moved subtrees, and elements with existing animations delegate cleanly
    // to single-threaded `Walk` in Phase 3 while still occupying a shallow
    // node for sibling links.
    let must_delegate = cx.is_shadow_host(element)
        || cx.is_slot(element)
        || cx.user_agent_shadow_root(element).is_some()
        || (info.has_containers
            && existing_style.is_some_and(|s| crate::container::is_container_style(s)))
        || info.moved
        || (info.has_seen_animations
            && (cx.element_has_animations(element)
                || cx.element_has_pseudo_animations(element)
                || cx.animations_moved_on(element)
                || cx.removed_since_styled(element)));

    if must_delegate {
        let is_empty = node_is_empty(cx, element);
        let idx = push_node_record(
            cx,
            None,
            tree,
            nodes,
            element,
            parent_idx,
            sib_index,
            WorkMode::DelegateSubtree,
            is_empty,
            false,
            info,
        );
        return (idx, None);
    }

    // O(1) clean sibling check (mirrors `Walk::restyle_element`).
    if flags.is_clean() && mode == Mode::Clean && has_existing_style {
        let is_empty = node_is_empty(cx, element);
        let idx = push_node_record(
            cx,
            None,
            tree,
            nodes,
            element,
            parent_idx,
            sib_index,
            WorkMode::Skip,
            is_empty,
            false,
            info,
        );
        return (idx, None);
    }

    let subtree = mode == Mode::Subtree || flags.contains(StyleFlags::NEEDS_STYLE_RECALC);
    let own = subtree
        || mode == Mode::Element
        || flags.contains(StyleFlags::LOCAL_STYLE_RECALC)
        || !has_existing_style;
    let has_dirty_children = flags.contains(StyleFlags::CHILD_NEEDS_STYLE_RECALC);

    // Inspect children in one scan to determine `is_empty` and whether any
    // element child exists (without descending for `LocalOnly` / leaf nodes).
    let mut is_empty = true;
    let mut has_element_child = false;
    let mut child = cx.first_child(element);
    while let Some(c) = child {
        match cx.kind(c) {
            NodeKind::Element => {
                is_empty = false;
                has_element_child = true;
                break;
            }
            NodeKind::Text
                if cx
                    .text_data(c)
                    .is_some_and(|data| !data.borrow().to_str().is_empty()) =>
            {
                is_empty = false;
            }
            _ => {}
        }
        child = cx.next_sibling(c);
    }

    let (work_mode, descend, child_mode) = if subtree {
        (WorkMode::Subtree, has_element_child, Mode::Subtree)
    } else if !own {
        (
            WorkMode::CleanContainer,
            has_element_child && has_dirty_children,
            Mode::Clean,
        )
    } else if !has_element_child {
        (WorkMode::LocalLeaf, false, Mode::Clean)
    } else if has_dirty_children {
        (WorkMode::LocalWithChildren, true, Mode::Clean)
    } else {
        (WorkMode::LocalOnly, false, Mode::Clean)
    };

    // If we are not descending into `element`'s children but it has non-element
    // children (e.g. a lone `Text` child), clear their style flags here so
    // `assert_tree_style_clean` holds.
    if !descend && !has_element_child {
        let mut c = cx.first_child(element);
        while let Some(node) = c {
            c = cx.next_sibling(node);
            cx.clear_style_flags(node);
        }
    }

    let idx = push_node_record(
        cx,
        Some(token),
        tree,
        nodes,
        element,
        parent_idx,
        sib_index,
        work_mode,
        is_empty,
        own,
        info,
    );

    (idx, descend.then_some(child_mode))
}

#[expect(
    clippy::too_many_arguments,
    reason = "single-pass element snapshot populates all FlatTree SoA columns"
)]
fn push_node_record<'gc>(
    cx: &Cx<'_, 'gc>,
    token: Option<&LocalToken>,
    tree: &mut FlatTree,
    nodes: &mut Vec<NodeRef<'gc>>,
    element: NodeRef<'gc>,
    parent_idx: u32,
    sib_index: (i32, i32),
    work_mode: WorkMode,
    is_empty: bool,
    will_restyle: bool,
    info: &FlattenInfo<'_, 'gc>,
) -> u32 {
    let idx = u32::try_from(tree.len()).expect("FlatTree under 2^32 nodes");
    nodes.push(element);

    let qname = cx.qualified_name(element).expect("an element");
    let qids = qname.ids();
    let local = qids.local;
    let namespace = qids.namespace;
    let local_hash = names::lower_hash(local);
    let ns_hash = names::lower_hash(namespace);

    let is_html_ns = namespace == names::HTML_NAMESPACE;
    let is_svg_ns = namespace == names::SVG_NAMESPACE;

    let mut node_flags = 0u16;
    if cx
        .parent(element)
        .is_some_and(|p| cx.kind(p) == NodeKind::Document)
    {
        node_flags |= NODE_IS_ROOT;
    }
    if is_empty {
        node_flags |= NODE_IS_EMPTY;
    }
    if hints::can_cache_on_element_parts(namespace, local) {
        node_flags |= NODE_CAN_CACHE_PRESENTATION;
    }
    if cx.child_has_explicit_inheritance(element) {
        node_flags |= NODE_CHILD_HAS_EXPLICIT_INHERITANCE;
    }

    // Read existing `ElementStyle` and cached presentation only for work nodes.
    let (old_style, inline_style, cached_presentation, has_cached_pres) = match token {
        Some(tok) => {
            let existing = cx.element_style(element, tok);
            let old = existing.and_then(|s| s.computed.clone());
            if will_restyle {
                let inline = cx.inline_style(element);
                let cached_pres = cx.has_valid_presentation(element);
                let pres = if cached_pres {
                    existing.and_then(|s| s.presentation.clone())
                } else {
                    None
                };
                (old, inline, pres, cached_pres)
            } else {
                (old, None, None, true)
            }
        }
        None => (None, None, None, true),
    };

    let has_any_attr = cx.has_any_attribute_fast(element);

    // Determine whether this node needs hint calculation on a worker.
    let mut needs_html_hints = false;
    let mut needs_svg_hints = false;
    if will_restyle && !has_cached_pres {
        if is_html_ns {
            let kind = hints::hint_element_local(local);
            let run_html = kind.is_some_and(|k| {
                has_any_attr
                    || matches!(
                        k,
                        style_resolver::HintElement::Td | style_resolver::HintElement::Th
                    )
            });
            let has_editing = info.seen_editing && has_any_attr;
            let has_dir = info.seen_dir && (has_any_attr || local == names::local::BDI);
            let has_lang = has_any_attr
                && cx
                    .attribute_value_by_id(element, names::local::LANG)
                    .is_some();
            if run_html || has_editing || has_dir || has_lang {
                needs_html_hints = true;
                node_flags |= NODE_NEEDS_HINTS;
                if has_editing
                    && matches!(
                        cx.content_editable(element),
                        Some(dom::ContentEditable::True | dom::ContentEditable::PlaintextOnly)
                    )
                {
                    node_flags |= NODE_EDITABLE_WRAP;
                }
                if has_dir && cx.is_dir_auto(element) {
                    node_flags |= NODE_IS_DIR_AUTO;
                }
            }
        } else if is_svg_ns && has_any_attr {
            needs_svg_hints = true;
            node_flags |= NODE_NEEDS_HINTS;
        }
    }

    if will_restyle && cx.has_own_blocking_wheel_listener(element) {
        node_flags |= NODE_BLOCKING_WHEEL;
    }
    if will_restyle {
        if cx.is_in_top_layer(element) {
            node_flags |= NODE_IN_TOP_LAYER;
        }
        match crate::inert_override(
            cx,
            element,
            node_flags & NODE_IS_ROOT != 0,
            info.modal_dialog,
        ) {
            Some(true) => node_flags |= NODE_INERT_FORCE_TRUE,
            Some(false) => node_flags |= NODE_INERT_FORCE_FALSE,
            None => {}
        }
    }

    // Single-pass raw attribute extraction: simultaneously computes `id`,
    // `attr_bloom`/`attr_bits`, `class` presence, `:link` href presence, and
    // filtered `FlatAttr`s.
    let attr_start = u32::try_from(tree.attrs.len()).expect("attrs under 2^32");
    let mut id_addr = 0usize;
    let mut id_hash = 0u32;
    let mut id_str = SliceRange::default();
    let mut attr_bloom = 0u64;
    let mut attr_bits = 0u64;
    let mut has_class_attr = false;
    let mut has_href = false;
    let mut has_open_attr = false;

    if has_any_attr {
        let svg_tag_mask = if needs_svg_hints {
            info.svg_table.map_or(0, |table| table.tag_mask(local))
        } else {
            0
        };
        // Any HTML `<table>` anywhere in `FlatTree` (context, clean container, or
        // dirty) may supply `cellpadding`/`border`/`bordercolor` to descendant
        // `<td>`/`<th>` cells.
        let copy_all_html_hint_attrs =
            needs_html_hints || (is_html_ns && local == names::local::TABLE);
        let is_link_tag = is_html_ns && matches!(local, names::local::A | names::local::AREA);
        let is_open_tag =
            is_html_ns && matches!(local, names::local::DETAILS | names::local::DIALOG);

        cx.for_each_attribute_raw(element, info.uses_style_attr, |attr_qname, value| {
            let attr_ids = attr_qname.ids();
            let attr_ns = attr_ids.namespace;
            let attr_local = attr_ids.local;

            if info.any_author_attr || crate::rule_index::is_ua_subject_attribute(attr_local) {
                let hash = names::lower_hash(attr_local);
                attr_bloom |= attr_bloom_bits(hash);
                attr_bits |= attr_key_bit(hash);
            }

            let is_plain = attr_ns == names::NONE;
            if is_plain {
                if attr_local == names::CLASS {
                    has_class_attr = true;
                } else if attr_local == names::ID {
                    let borrowed = value.borrow();
                    let text = borrowed.to_str();
                    id_addr = borrowed.addr();
                    id_hash = name_hash(&text);
                    let (s, l) = tree.push_str(&text);
                    id_str = SliceRange { start: s, len: l };
                } else if attr_local == names::local::HREF && is_link_tag {
                    has_href = true;
                } else if attr_local == names::local::OPEN && is_open_tag {
                    has_open_attr = true;
                } else if attr_local == names::local::LANG {
                    tree.has_any_lang_attr = true;
                }
            }

            let keep_attr = if is_plain && attr_local == names::local::STYLE {
                info.uses_style_attr
            } else if is_plain && attr_local == names::CLASS {
                info.uses_class_attr
            } else if is_plain && attr_local == names::ID {
                info.uses_id_attr
            } else {
                (is_plain && attr_local == names::local::LANG)
                    || copy_all_html_hint_attrs
                    || (needs_svg_hints
                        && is_plain
                        && info
                            .svg_table
                            .is_some_and(|t| t.is_presentation_attr(svg_tag_mask, attr_local)))
                    || info.selector_reads_attr(attr_local)
            };

            if keep_attr {
                let borrowed = value.borrow();
                let val_addr = borrowed.addr();
                let text = borrowed.to_str();
                let (val_start, val_len) = tree.push_str(&text);
                tree.attrs.push(FlatAttr {
                    qname: attr_qname,
                    ns: attr_ns,
                    local: attr_local,
                    val_addr,
                    val_start,
                    val_len,
                });
            }
        });
    }
    let attr_len = u32::try_from(tree.attrs.len().saturating_sub(attr_start as usize))
        .expect("element attrs under 2^32");

    // Classes snapshot (only queries `ElementData` when a `class` attribute is present).
    let class_start = u32::try_from(tree.classes.len()).expect("classes under 2^32");
    let class_len = if has_class_attr {
        let dom_classes = cx.class_names(element);
        if !dom_classes.is_empty() {
            tree.classes.extend_from_slice(dom_classes);
        }
        u32::try_from(dom_classes.len()).expect("class list under 2^32")
    } else {
        0
    };

    // Snapshot pseudo-class states into one `u32` (fast path skips all 13 form
    // queries for non-form HTML/SVG tags).
    let mut pseudo_bits = 0u32;
    if has_href {
        pseudo_bits |= PSEUDO_IS_LINK;
    }
    if cx.is_hovered(element) {
        pseudo_bits |= PSEUDO_HOVER;
    }
    if cx.is_active(element) {
        pseudo_bits |= PSEUDO_ACTIVE;
    }
    if cx.is_focused(element) {
        pseudo_bits |= PSEUDO_FOCUS;
    }
    if cx.is_focus_visible(element) {
        pseudo_bits |= PSEUDO_FOCUS_VISIBLE;
    }
    if cx.has_focus_within(element) {
        pseudo_bits |= PSEUDO_FOCUS_WITHIN;
    }
    if cx.is_defined_element(element) {
        pseudo_bits |= PSEUDO_DEFINED;
    }
    if cx.is_target(element) {
        pseudo_bits |= PSEUDO_TARGET;
    }
    if info.seen_dir && matches!(cx.directionality(element), computed_style::Direction::Rtl) {
        pseudo_bits |= PSEUDO_DIR_RTL;
    }
    if cx.has_seen_top_layer() {
        if cx.is_modal_dialog(element) {
            pseudo_bits |= PSEUDO_MODAL;
        }
        if cx.is_popover_open(element) {
            pseudo_bits |= PSEUDO_POPOVER_OPEN | PSEUDO_OPEN;
        }
        if cx.is_fullscreen(element) {
            pseudo_bits |= PSEUDO_FULLSCREEN | PSEUDO_MODAL;
        }
    }

    let is_form_or_disclosure = is_html_ns
        && matches!(
            local,
            names::local::INPUT
                | names::local::TEXTAREA
                | names::local::SELECT
                | names::local::OPTION
                | names::local::OPTGROUP
                | names::local::BUTTON
                | names::local::FORM
                | names::local::FIELDSET
                | names::local::PROGRESS
                | names::local::DETAILS
                | names::local::DIALOG
        );

    if is_form_or_disclosure {
        if cx.matches_checked(element) {
            pseudo_bits |= PSEUDO_CHECKED;
        }
        if cx.matches_indeterminate(element) {
            pseudo_bits |= PSEUDO_INDETERMINATE;
        }
        if cx.matches_disabled(element) {
            pseudo_bits |= PSEUDO_DISABLED;
        }
        if cx.matches_enabled(element) {
            pseudo_bits |= PSEUDO_ENABLED;
        }
        if cx.matches_default(element) {
            pseudo_bits |= PSEUDO_DEFAULT;
        }
        if cx.matches_placeholder_shown(element) {
            pseudo_bits |= PSEUDO_PLACEHOLDER_SHOWN;
        }
        if cx.matches_read_write(element) {
            pseudo_bits |= PSEUDO_READ_WRITE;
        } else {
            pseudo_bits |= PSEUDO_READ_ONLY;
        }
        match cx.matches_required(element) {
            Some(true) => pseudo_bits |= PSEUDO_REQUIRED,
            Some(false) => pseudo_bits |= PSEUDO_OPTIONAL,
            None => {}
        }
        if info.uses_validity_state {
            match cx.matches_valid(element) {
                Some(true) => pseudo_bits |= PSEUDO_VALID,
                Some(false) => pseudo_bits |= PSEUDO_INVALID,
                None => {}
            }
        }
        if info.uses_user_validity_state {
            match cx.matches_user_valid(element) {
                Some(true) => pseudo_bits |= PSEUDO_USER_VALID,
                Some(false) => pseudo_bits |= PSEUDO_USER_INVALID,
                None => {}
            }
        }
        if info.uses_range_state {
            match cx.matches_in_range(element) {
                Some(true) => pseudo_bits |= PSEUDO_IN_RANGE,
                Some(false) => pseudo_bits |= PSEUDO_OUT_OF_RANGE,
                None => {}
            }
        }
        let is_open = if matches!(local, names::local::DETAILS | names::local::DIALOG) {
            has_open_attr
        } else {
            cx.select_popup_open(element)
        };
        if is_open {
            pseudo_bits |= PSEUDO_OPEN;
        }
        if local == names::local::SELECT && !cx.select_uses_menu_list(element) {
            pseudo_bits |= PSEUDO_INTERNAL_LIST_BOX;
        }
        if cx.matches_multi_select_focus(element) {
            pseudo_bits |= PSEUDO_INTERNAL_MULTI_SELECT_FOCUS;
        }
    } else if info.seen_editing && cx.matches_read_write(element) {
        pseudo_bits |= PSEUDO_READ_WRITE;
    } else {
        pseudo_bits |= PSEUDO_READ_ONLY;
    }

    let control = if will_restyle && is_html_ns {
        form_control(cx, element)
    } else {
        None
    };

    tree.parent.push(parent_idx);
    tree.subtree_size.push(1);
    tree.first_child.push(NONE_IDX);
    tree.prev_sibling.push(NONE_IDX);
    tree.next_sibling.push(NONE_IDX);
    tree.sibling_index.push(sib_index);
    tree.work_mode.push(work_mode);
    tree.qname.push(qname);
    tree.local.push(local);
    tree.namespace.push(namespace);
    tree.local_hash.push(local_hash);
    tree.ns_hash.push(ns_hash);
    tree.id_addr.push(id_addr);
    tree.id_hash.push(id_hash);
    tree.id_str.push(id_str);
    tree.attr_bloom.push(attr_bloom);
    tree.attr_bits.push(attr_bits);
    tree.class_range.push(SliceRange {
        start: class_start,
        len: class_len,
    });
    tree.attr_range.push(SliceRange {
        start: attr_start,
        len: attr_len,
    });
    tree.node_flags.push(node_flags);
    tree.pseudo_bits.push(pseudo_bits);
    tree.control.push(control);
    tree.inline_style.push(inline_style);
    tree.old_style.push(old_style);
    tree.cached_presentation.push(cached_presentation);
    tree.selector_flags.push(AtomicU16::new(0));
    tree.state_deps.push(AtomicU32::new(0));

    idx
}

/// One borrowed author rule index passed to rayon workers: its immutable
/// `RuleIndex`, first rule cascade order offset, optional TreeScope cascade
/// layer map (`None` when the index declares no `@layer` rules), and optional
/// per-sheet implicit `@scope` root indices mapped into `FlatTree` space.
pub(crate) type ParallelAuthorIndex<'s> = (
    &'s RuleIndex,
    usize,
    Option<&'s [u16]>,
    Option<&'s [ImplicitScopeRoot<u32>]>,
);

/// Immutable shared inputs read concurrently by all rayon style workers.
pub(crate) struct ParallelShared<'s> {
    pub(crate) ua: &'s RuleIndex,
    pub(crate) author: &'s [ParallelAuthorIndex<'s>],
    pub(crate) env: &'s Environment,
    pub(crate) initial: &'s ComputedStyle,
    pub(crate) is_html_document: bool,
    pub(crate) quirks: bool,
    pub(crate) has_seen_animations: bool,
    pub(crate) has_animated_elements: bool,
    pub(crate) url_context: Option<&'s css::UrlContext>,
    pub(crate) name_snapshot: &'s names::NameSnapshot,
    pub(crate) svg_table: Option<&'s SvgHintTable>,
    pub(crate) l2_mpc: &'s MatchedPropertiesCache,
    pub(crate) l2_pres: &'s style_resolver::PresentationAttributeCache<NameId>,
    pub(crate) l2_whole: &'s WholeElementPresentationCache,
    pub(crate) property_registry: &'s css::PropertyRegistry,
    pub(crate) registry_changed: bool,
}

const _: () = {
    const fn assert_sync<T: Sync>() {}
    assert_sync::<ParallelShared<'_>>();
};

#[derive(Clone)]
struct ParallelParents {
    style: Arc<ComputedStyle>,
    layout: Arc<ComputedStyle>,
    rendered: bool,
    changed: bool,
}

/// Runs parallel DFS-preorder styling over `arena.tree`'s work slice using
/// `ThreadPool::in_place_scope` so `CrRendererMain` participates directly on
/// chunk 0 (zero wakeup latency, zero idle `LockLatch` parking) while the
/// `num_threads - 1` background `StyleWorker` threads dynamically steal
/// remaining sibling chunks.
#[expect(
    clippy::too_many_arguments,
    reason = "parallel entry point accepts pool, shared inputs, arena, and scope parent state"
)]
pub(crate) fn run_parallel_style(
    pool: &rayon::ThreadPool,
    num_threads: usize,
    shared: &ParallelShared<'_>,
    arena: &mut FlatTreeArena,
    parent_style: Arc<ComputedStyle>,
    layout_parent: Arc<ComputedStyle>,
    rendered: bool,
    parent_changed: bool,
    mode: Mode,
) {
    let tree = &arena.tree;
    let outputs = &mut arena.outputs;
    let scratches = &arena.scratches[..num_threads];
    let parents = ParallelParents {
        style: parent_style,
        layout: layout_parent,
        rendered,
        changed: parent_changed,
    };
    parallel_restyle_children_on_main(
        pool,
        num_threads,
        tree,
        shared,
        scratches,
        tree.scope_parent_idx,
        parents,
        mode,
        tree.work_start,
        outputs,
        0,
    );
}

/// Cap on nested multi-chunk rayon fan-out levels so pathological deep comb
/// trees (`chunks.len() > 1` at every depth) fall back to the iterative
/// sequential walker before threatening worker stack limits.
const MAX_PARALLEL_FANOUT_DEPTH: u32 = 32;

/// Represents one contiguous slice of `outputs` covering either a batch of
/// consecutive small sibling subtrees or one large child subtree.
struct SiblingChunk<'o> {
    first_child: u32,
    count: usize,
    total_nodes: usize,
    slice_start_node: u32,
    outputs: &'o mut [StyleOutput],
}

fn partition_sibling_chunks<'o>(
    tree: &FlatTree,
    first_child: u32,
    slice_start_node: u32,
    outputs: &'o mut [StyleOutput],
) -> Vec<SiblingChunk<'o>> {
    let mut chunks: Vec<SiblingChunk<'o>> = Vec::with_capacity(16);
    let mut rest = outputs;
    let mut rest_start = slice_start_node;
    let mut child = first_child;

    while child != NONE_IDX {
        let size = tree.subtree_size[child as usize] as usize;
        if size >= PARALLEL_SPLIT_MIN {
            let (head, tail) = rest.split_at_mut(size);
            chunks.push(SiblingChunk {
                first_child: child,
                count: 1,
                total_nodes: size,
                slice_start_node: rest_start,
                outputs: head,
            });
            rest = tail;
            rest_start = rest_start.saturating_add(tree.subtree_size[child as usize]);
            child = tree.next_sibling[child as usize];
            continue;
        }
        let batch_first = child;
        let mut batch_count = 0usize;
        let mut batch_nodes = 0usize;
        while child != NONE_IDX {
            let s = tree.subtree_size[child as usize] as usize;
            if batch_count > 0
                && (s >= PARALLEL_SPLIT_MIN || batch_nodes.saturating_add(s) > WORK_UNIT)
            {
                break;
            }
            batch_count = batch_count.saturating_add(1);
            batch_nodes = batch_nodes.saturating_add(s);
            child = tree.next_sibling[child as usize];
            if batch_nodes >= WORK_UNIT {
                break;
            }
        }
        let (head, tail) = rest.split_at_mut(batch_nodes);
        chunks.push(SiblingChunk {
            first_child: batch_first,
            count: batch_count,
            total_nodes: batch_nodes,
            slice_start_node: rest_start,
            outputs: head,
        });
        rest = tail;
        rest_start =
            rest_start.saturating_add(u32::try_from(batch_nodes).expect("chunk nodes under 2^32"));
    }
    chunks
}

/// Main-thread entry and spine descent: handles small slices and single large
/// child spines iteratively inline without waking workers, and fans out
/// multi-chunk levels via `pool.in_place_scope` + shared work-stealing queue
/// so `CrRendererMain` and `StyleWorker1..N-1` dynamically share all chunks.
#[expect(
    clippy::too_many_arguments,
    reason = "main-thread parallel dispatcher threads pool, tree, shared state, and output slice"
)]
fn parallel_restyle_children_on_main(
    pool: &rayon::ThreadPool,
    num_threads: usize,
    tree: &FlatTree,
    shared: &ParallelShared<'_>,
    scratches: &[Mutex<WorkerScratch>],
    mut parent_idx: u32,
    mut parents: ParallelParents,
    mut mode: Mode,
    mut slice_start_node: u32,
    mut outputs: &mut [StyleOutput],
    depth: u32,
) {
    let mut matched_rules = [
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    ];
    loop {
        let first_child = tree.first_child[parent_idx as usize];
        if first_child == NONE_IDX || outputs.is_empty() {
            return;
        }

        if outputs.len() < PARALLEL_SPLIT_MIN || depth >= MAX_PARALLEL_FANOUT_DEPTH {
            let mut guard = acquire_scratch(scratches);
            guard.touched = true;
            guard.sync_bloom_to(tree, parent_idx);
            restyle_siblings_sequential(
                tree,
                shared,
                &mut guard,
                &mut matched_rules,
                first_child,
                usize::MAX,
                &parents,
                mode,
                slice_start_node,
                outputs,
            );
            return;
        }

        let mut chunks = partition_sibling_chunks(tree, first_child, slice_start_node, outputs);

        // Single large child spine (e.g. `<body>` -> `<div id="app">` -> `<ul>`,
        // or a 10,000-deep chain): descend iteratively on `CrRendererMain`
        // without waking background workers or growing the call stack.
        if chunks.len() == 1 && chunks[0].count == 1 && chunks[0].total_nodes >= PARALLEL_SPLIT_MIN
        {
            let chunk = chunks.pop().expect("chunks has length 1");
            let idx = chunk.first_child;
            debug_assert_eq!(idx, chunk.slice_start_node);
            let (head, child_outputs) = chunk.outputs.split_at_mut(1);
            let descend = {
                let mut guard = acquire_scratch(scratches);
                guard.touched = true;
                guard.sync_bloom_to(tree, parent_idx);
                style_single_node(
                    tree,
                    shared,
                    &mut guard,
                    &mut matched_rules,
                    idx,
                    &parents,
                    mode,
                    &mut head[0],
                )
            };
            if let Some((child_parents, below_mode)) = descend {
                parent_idx = idx;
                parents = child_parents;
                mode = below_mode;
                slice_start_node = idx.saturating_add(1);
                outputs = child_outputs;
                continue;
            }
            return;
        }

        let next_depth = depth.saturating_add(1);
        let spawn_count = num_threads
            .saturating_sub(1)
            .min(chunks.len().saturating_sub(1));
        // Reverse so `Vec::pop()` serves chunks in DFS left-to-right order.
        chunks.reverse();
        let queue = Mutex::new(chunks);

        pool.in_place_scope(|scope| {
            for _ in 0..spawn_count {
                scope.spawn(|_| {
                    drain_chunk_queue_worker(
                        &queue, tree, shared, scratches, parent_idx, &parents, mode, next_depth,
                    );
                });
            }
            drain_chunk_queue_main(
                pool,
                num_threads,
                &queue,
                tree,
                shared,
                scratches,
                parent_idx,
                &parents,
                mode,
                next_depth,
            );
        });
        return;
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "main-thread spine step hands off child slice to main-thread parallel dispatcher"
)]
fn parallel_restyle_single_large_on_main(
    pool: &rayon::ThreadPool,
    num_threads: usize,
    tree: &FlatTree,
    shared: &ParallelShared<'_>,
    scratches: &[Mutex<WorkerScratch>],
    parent_idx: u32,
    idx: u32,
    parents: &ParallelParents,
    mode: Mode,
    slice_start_node: u32,
    outputs: &mut [StyleOutput],
    depth: u32,
) {
    debug_assert_eq!(idx, slice_start_node);
    let (head, child_outputs) = outputs.split_at_mut(1);
    let descend = {
        let mut guard = acquire_scratch(scratches);
        guard.touched = true;
        guard.sync_bloom_to(tree, parent_idx);
        let mut matched_rules = [
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ];
        style_single_node(
            tree,
            shared,
            &mut guard,
            &mut matched_rules,
            idx,
            parents,
            mode,
            &mut head[0],
        )
    };
    if let Some((child_parents, below_mode)) = descend {
        parallel_restyle_children_on_main(
            pool,
            num_threads,
            tree,
            shared,
            scratches,
            idx,
            child_parents,
            below_mode,
            idx.saturating_add(1),
            child_outputs,
            depth,
        );
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "main-thread work-stealing drain loop reuses matched_rules buffers across chunks"
)]
fn drain_chunk_queue_main<'o>(
    pool: &rayon::ThreadPool,
    num_threads: usize,
    queue: &Mutex<Vec<SiblingChunk<'o>>>,
    tree: &FlatTree,
    shared: &ParallelShared<'_>,
    scratches: &[Mutex<WorkerScratch>],
    parent_idx: u32,
    parents: &ParallelParents,
    mode: Mode,
    depth: u32,
) {
    let mut matched_rules = [
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    ];
    loop {
        let Some(chunk) = queue.lock().unwrap_or_else(|e| e.into_inner()).pop() else {
            break;
        };
        if chunk.count == 1 && chunk.total_nodes >= PARALLEL_SPLIT_MIN {
            parallel_restyle_single_large_on_main(
                pool,
                num_threads,
                tree,
                shared,
                scratches,
                parent_idx,
                chunk.first_child,
                parents,
                mode,
                chunk.slice_start_node,
                chunk.outputs,
                depth,
            );
        } else {
            let mut guard = acquire_scratch(scratches);
            guard.touched = true;
            guard.sync_bloom_to(tree, parent_idx);
            restyle_siblings_sequential(
                tree,
                shared,
                &mut guard,
                &mut matched_rules,
                chunk.first_child,
                chunk.count,
                parents,
                mode,
                chunk.slice_start_node,
                chunk.outputs,
            );
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "worker work-stealing drain loop reuses matched_rules buffers across chunks"
)]
fn drain_chunk_queue_worker<'o>(
    queue: &Mutex<Vec<SiblingChunk<'o>>>,
    tree: &FlatTree,
    shared: &ParallelShared<'_>,
    scratches: &[Mutex<WorkerScratch>],
    parent_idx: u32,
    parents: &ParallelParents,
    mode: Mode,
    depth: u32,
) {
    let mut matched_rules = [
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    ];
    loop {
        let Some(chunk) = queue.lock().unwrap_or_else(|e| e.into_inner()).pop() else {
            break;
        };
        if chunk.count == 1 && chunk.total_nodes >= PARALLEL_SPLIT_MIN {
            parallel_restyle_single_large(
                tree,
                shared,
                scratches,
                parent_idx,
                chunk.first_child,
                parents,
                mode,
                chunk.slice_start_node,
                chunk.outputs,
                depth,
            );
        } else {
            let mut guard = acquire_scratch(scratches);
            guard.touched = true;
            guard.sync_bloom_to(tree, parent_idx);
            restyle_siblings_sequential(
                tree,
                shared,
                &mut guard,
                &mut matched_rules,
                chunk.first_child,
                chunk.count,
                parents,
                mode,
                chunk.slice_start_node,
                chunk.outputs,
            );
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "worker parallel dispatcher passes immutable tree/shared state and disjoint output slice"
)]
fn parallel_restyle_children(
    tree: &FlatTree,
    shared: &ParallelShared<'_>,
    scratches: &[Mutex<WorkerScratch>],
    mut parent_idx: u32,
    mut parents: ParallelParents,
    mut mode: Mode,
    mut slice_start_node: u32,
    mut outputs: &mut [StyleOutput],
    depth: u32,
) {
    let mut matched_rules = [
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    ];
    loop {
        let first_child = tree.first_child[parent_idx as usize];
        if first_child == NONE_IDX || outputs.is_empty() {
            return;
        }

        if outputs.len() < PARALLEL_SPLIT_MIN || depth >= MAX_PARALLEL_FANOUT_DEPTH {
            let mut guard = acquire_scratch(scratches);
            guard.touched = true;
            guard.sync_bloom_to(tree, parent_idx);
            restyle_siblings_sequential(
                tree,
                shared,
                &mut guard,
                &mut matched_rules,
                first_child,
                usize::MAX,
                &parents,
                mode,
                slice_start_node,
                outputs,
            );
            return;
        }

        let mut chunks = partition_sibling_chunks(tree, first_child, slice_start_node, outputs);

        if chunks.len() == 1 && chunks[0].count == 1 && chunks[0].total_nodes >= PARALLEL_SPLIT_MIN
        {
            let chunk = chunks.pop().expect("chunks has length 1");
            let idx = chunk.first_child;
            debug_assert_eq!(idx, chunk.slice_start_node);
            let (head, child_outputs) = chunk.outputs.split_at_mut(1);
            let descend = {
                let mut guard = acquire_scratch(scratches);
                guard.touched = true;
                guard.sync_bloom_to(tree, parent_idx);
                style_single_node(
                    tree,
                    shared,
                    &mut guard,
                    &mut matched_rules,
                    idx,
                    &parents,
                    mode,
                    &mut head[0],
                )
            };
            if let Some((child_parents, below_mode)) = descend {
                parent_idx = idx;
                parents = child_parents;
                mode = below_mode;
                slice_start_node = idx.saturating_add(1);
                outputs = child_outputs;
                continue;
            }
            return;
        }

        let next_depth = depth.saturating_add(1);
        chunks.par_iter_mut().for_each(|chunk| {
            if chunk.count == 1 && chunk.total_nodes >= PARALLEL_SPLIT_MIN {
                parallel_restyle_single_large(
                    tree,
                    shared,
                    scratches,
                    parent_idx,
                    chunk.first_child,
                    &parents,
                    mode,
                    chunk.slice_start_node,
                    chunk.outputs,
                    next_depth,
                );
            } else {
                let mut guard = acquire_scratch(scratches);
                guard.touched = true;
                guard.sync_bloom_to(tree, parent_idx);
                let mut matched_rules = [
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                ];
                restyle_siblings_sequential(
                    tree,
                    shared,
                    &mut guard,
                    &mut matched_rules,
                    chunk.first_child,
                    chunk.count,
                    &parents,
                    mode,
                    chunk.slice_start_node,
                    chunk.outputs,
                );
            }
        });
        return;
    }
}

/// Styles one large node `idx` under a short scratch lock (dropped BEFORE
/// descending), then dispatches `idx`'s children in parallel if it descended.
#[expect(
    clippy::too_many_arguments,
    reason = "single-node spine step hands off child slice to parallel dispatcher"
)]
fn parallel_restyle_single_large(
    tree: &FlatTree,
    shared: &ParallelShared<'_>,
    scratches: &[Mutex<WorkerScratch>],
    parent_idx: u32,
    idx: u32,
    parents: &ParallelParents,
    mode: Mode,
    slice_start_node: u32,
    outputs: &mut [StyleOutput],
    depth: u32,
) {
    debug_assert_eq!(idx, slice_start_node);
    let (head, child_outputs) = outputs.split_at_mut(1);
    let descend = {
        let mut guard = acquire_scratch(scratches);
        guard.touched = true;
        guard.sync_bloom_to(tree, parent_idx);
        let mut matched_rules = [
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        ];
        style_single_node(
            tree,
            shared,
            &mut guard,
            &mut matched_rules,
            idx,
            parents,
            mode,
            &mut head[0],
        )
    };
    if let Some((child_parents, below_mode)) = descend {
        parallel_restyle_children(
            tree,
            shared,
            scratches,
            idx,
            child_parents,
            below_mode,
            idx.saturating_add(1),
            child_outputs,
            depth,
        );
    }
}

#[inline]
fn acquire_scratch(scratches: &[Mutex<WorkerScratch>]) -> std::sync::MutexGuard<'_, WorkerScratch> {
    let idx = match rayon::current_thread_index() {
        // `CrRendererMain` participates directly via `ThreadPool::in_place_scope`
        // and owns slot `0` exclusively.
        None => 0,
        Some(tid) => {
            let workers = scratches.len().saturating_sub(1);
            if workers == 0 {
                0
            } else {
                1usize.saturating_add(tid.checked_rem(workers).expect("workers > 0 checked above"))
            }
        }
    };
    let slot = &scratches[idx];
    slot.lock().unwrap_or_else(|e| e.into_inner())
}

#[expect(
    clippy::too_many_arguments,
    reason = "iterative sequential DFS preorder walk reuses worker scratch, bloom stack, and matched_rules buffers"
)]
fn restyle_siblings_sequential<'s>(
    tree: &FlatTree,
    shared: &ParallelShared<'s>,
    scratch: &mut WorkerScratch,
    matched_rules: &mut [Vec<Block<'s>>; 6],
    first_child: u32,
    max_siblings: usize,
    parents: &ParallelParents,
    mode: Mode,
    slice_start_node: u32,
    outputs: &mut [StyleOutput],
) {
    struct SeqFrame {
        next_child: u32,
        remaining: usize,
        parents: ParallelParents,
        mode: Mode,
        pushed_bloom: bool,
    }

    if first_child == NONE_IDX || max_siblings == 0 || outputs.is_empty() {
        return;
    }
    #[cfg(debug_assertions)]
    let initial_bloom_depth = scratch.bloom_path.len();
    let mut stack: SmallVec<[SeqFrame; 32]> = smallvec::smallvec![SeqFrame {
        next_child: first_child,
        remaining: max_siblings,
        parents: parents.clone(),
        mode,
        pushed_bloom: false,
    }];

    while let Some(frame) = stack.last_mut() {
        if frame.next_child == NONE_IDX || frame.remaining == 0 {
            let finished = stack.pop().expect("non-empty sequential restyle stack");
            if finished.pushed_bloom {
                scratch.bloom.pop();
                scratch.bloom_path.pop();
            }
            continue;
        }
        let idx = frame.next_child;
        frame.next_child = tree.next_sibling[idx as usize];
        frame.remaining = frame.remaining.saturating_sub(1);

        let out_idx = idx.saturating_sub(slice_start_node) as usize;
        let descend = style_single_node(
            tree,
            shared,
            scratch,
            matched_rules,
            idx,
            &frame.parents,
            frame.mode,
            &mut outputs[out_idx],
        );
        if let Some((child_parents, below_mode)) = descend {
            let child_first = tree.first_child[idx as usize];
            if child_first != NONE_IDX && tree.subtree_size[idx as usize] > 1 {
                push_flat_bloom(&mut scratch.bloom, tree, idx);
                scratch.bloom_path.push(idx);
                stack.push(SeqFrame {
                    next_child: child_first,
                    remaining: usize::MAX,
                    parents: child_parents,
                    mode: below_mode,
                    pushed_bloom: true,
                });
            }
        }
    }
    #[cfg(debug_assertions)]
    {
        debug_assert_eq!(scratch.bloom_path.len(), initial_bloom_depth);
        debug_assert_eq!(scratch.bloom.depth(), initial_bloom_depth);
    }
}

/// Evaluates one `FlatTree` node into `out_slot`, returning `Some((child_parents,
/// below_mode))` when its flattened children should be visited next.
#[expect(
    clippy::too_many_arguments,
    reason = "per-node style worker function borrows tree, shared caches, and output slot"
)]
fn style_single_node<'s>(
    tree: &FlatTree,
    shared: &ParallelShared<'s>,
    scratch: &mut WorkerScratch,
    matched_rules: &mut [Vec<Block<'s>>; 6],
    idx: u32,
    parents: &ParallelParents,
    mode: Mode,
    out_slot: &mut StyleOutput,
) -> Option<(ParallelParents, Mode)> {
    let i = idx as usize;
    let wm = tree.work_mode[i];
    match wm {
        WorkMode::Context => return None,
        WorkMode::Skip => {
            if mode == Mode::Clean {
                *out_slot = StyleOutput::Skipped;
            } else {
                *out_slot = StyleOutput::Delegate {
                    parent_style: parents.style.clone(),
                    layout_parent: parents.layout.clone(),
                    rendered: parents.rendered,
                    parent_changed: parents.changed,
                    mode,
                };
            }
            return None;
        }
        WorkMode::DelegateSubtree => {
            *out_slot = StyleOutput::Delegate {
                parent_style: parents.style.clone(),
                layout_parent: parents.layout.clone(),
                rendered: parents.rendered,
                parent_changed: parents.changed,
                mode,
            };
            return None;
        }
        WorkMode::CleanContainer => {
            if mode != Mode::Clean {
                // `CleanContainer` was snapshotted without `inline_style`,
                // hints, or form-control info; delegate its subtree to
                // single-threaded `Walk` in Phase 3 if an ancestor changed.
                *out_slot = StyleOutput::Delegate {
                    parent_style: parents.style.clone(),
                    layout_parent: parents.layout.clone(),
                    rendered: parents.rendered,
                    parent_changed: parents.changed,
                    mode,
                };
                return None;
            }
            *out_slot = StyleOutput::CleanContainer;
            let style = tree.old_style[i]
                .as_ref()
                .expect("CleanContainer has existing computed style");
            let layout = if style.display == Display::Contents {
                parents.layout.clone()
            } else {
                style.clone()
            };
            return Some((
                ParallelParents {
                    style: style.clone(),
                    layout,
                    rendered: parents.rendered && style.display != Display::None,
                    changed: false,
                },
                Mode::Clean,
            ));
        }
        WorkMode::LocalLeaf
        | WorkMode::LocalOnly
        | WorkMode::LocalWithChildren
        | WorkMode::Subtree => {}
    }

    let old = tree.old_style[i].as_ref();
    let inline = tree.inline_style[i].as_ref();
    let node_flags = tree.node_flags[i];

    // 1. Presentation hints (cached or computed lock-free with L1/L2 caches).
    let presentation = if node_flags & NODE_NEEDS_HINTS != 0 {
        compute_flat_hints(tree, shared, scratch, idx)
    } else {
        tree.cached_presentation[i].clone()
    };

    // 2. Selector matching (UA + author `RuleIndex`es via unified bytecode).
    let keys = collect_flat_rule_blocks(tree, shared, scratch, idx, matched_rules);

    // 3. Build own cascade blocks (splicing presentation + inline into sorted
    // `matched_rules[0]`) and cascade own style in an inner scope so borrows
    // of `presentation` end before moving it into `StyleOutput::Styled`.
    let blocking_wheel = node_flags & NODE_BLOCKING_WHEEL != 0;
    let in_top_layer = node_flags & NODE_IN_TOP_LAYER != 0;
    let inert = if node_flags & NODE_INERT_FORCE_TRUE != 0 {
        Some(true)
    } else if node_flags & NODE_INERT_FORCE_FALSE != 0 {
        Some(false)
    } else {
        None
    };
    let position = Position {
        is_root: false,
        in_flex_or_grid: parents.layout.display.blockifies_children(),
        in_webkit_box: parents.layout.display.is_webkit_box(),
        control: tree.control[i],
        blocking_wheel,
        inert,
        in_top_layer,
        pseudo: None,
    };
    let delegate_node = |out_slot: &mut StyleOutput| {
        *out_slot = StyleOutput::Delegate {
            parent_style: parents.style.clone(),
            layout_parent: parents.layout.clone(),
            rendered: parents.rendered,
            parent_changed: parents.changed,
            mode,
        };
    };
    let mut style = {
        let mut merged_own: Blocks<'_>;
        let own_blocks: &[Block<'_>] = if inline.is_some() || presentation.is_some() {
            let mut extra: SmallVec<[Block<'_>; 3]> = SmallVec::new();
            if let Some((hints_set, digest)) = presentation.as_ref() {
                let source = match digest {
                    Some(digest) => BlockSource::Hints(hints_set, digest.get()),
                    None => BlockSource::Own,
                };
                push_presentational_hints(|block| extra.push(block), hints_set, source);
            }
            if let Some(inline_set) = inline {
                push_block(
                    |block| extra.push(block),
                    Origin::Author,
                    0,
                    true,
                    CascadePriority::UNLAYERED_LAYER,
                    0,
                    CascadePriority::UNSCOPED_PROXIMITY,
                    0,
                    inline_set,
                    BlockSource::Own,
                );
            }
            let base = &matched_rules[0];
            merged_own = Blocks::with_capacity(base.len().saturating_add(extra.len()));
            let mut cursor = 0usize;
            for block in extra {
                let offset = base[cursor..].partition_point(|(priority, ..)| *priority < block.0);
                let next = cursor.saturating_add(offset);
                merged_own.extend_from_slice(&base[cursor..next]);
                merged_own.push(block);
                cursor = next;
            }
            merged_own.extend_from_slice(&base[cursor..]);
            &merged_own
        } else {
            &matched_rules[0]
        };
        let active_registry =
            (!shared.property_registry.is_empty()).then_some(shared.property_registry);
        let Some(style) = cascade_blocks_l1_l2(
            own_blocks,
            &parents.style,
            &parents.layout,
            position,
            shared.env,
            all_longhands,
            Some(&parents.style),
            &mut scratch.mpc_l1,
            shared.l2_mpc,
            active_registry,
        ) else {
            delegate_node(out_slot);
            return None;
        };
        style
    };

    let element_rendered = parents.rendered && style.display != Display::None;
    // If this element establishes a query container or would start a new CSS
    // animation/transition, delegate it (and its subtree) cleanly to
    // single-threaded `Walk` in Phase 3.
    if crate::container::is_container_style(&style)
        || animation_style::may_start_change(
            old,
            &style,
            element_rendered,
            false,
            shared.registry_changed,
            !shared.property_registry.is_empty(),
        )
    {
        delegate_node(out_slot);
        return None;
    }

    // `::selection` highlight cascade.
    if !matched_rules[5].is_empty() {
        let inherited = style.rare_inherited.highlight.clone();
        let active_registry =
            (!shared.property_registry.is_empty()).then_some(shared.property_registry);
        let Some((highlight, variables)) = try_cascade_highlight(
            &matched_rules[5],
            &style,
            inherited.as_deref(),
            shared.env,
            active_registry,
        ) else {
            delegate_node(out_slot);
            return None;
        };
        let style_mut = Arc::make_mut(&mut style);
        style_mut.rare_inherited_mut().highlight = Some(Arc::new(highlight));
        if variables.is_some() {
            style_mut.rare_mut().highlight_variables = variables;
        }
    }

    // Deferred `::marker` matching for `display: list-item`.
    let list_item = style.display == Display::ListItem;
    if list_item {
        collect_flat_marker_blocks(tree, shared, scratch, idx, &keys, &mut matched_rules[3]);
    }

    let mut out_flags = 0u16;
    let mut pseudo_styles = PseudoStyles::default();
    let pseudo_layout_parent: &ComputedStyle = if style.display == Display::Contents {
        &parents.layout
    } else {
        &style
    };
    let mut unit_flags = style.unit_flags;

    for (pseudo, blocks) in [
        (PseudoId::Before, matched_rules[1].as_slice()),
        (PseudoId::After, matched_rules[2].as_slice()),
        (PseudoId::Marker, matched_rules[3].as_slice()),
        (PseudoId::Backdrop, matched_rules[4].as_slice()),
    ] {
        let marker = pseudo == PseudoId::Marker;
        let backdrop = pseudo == PseudoId::Backdrop;
        if if marker {
            !list_item
        } else if backdrop {
            !in_top_layer
        } else {
            blocks.is_empty()
        } {
            continue;
        }
        let applies: fn(LonghandId) -> bool = if marker {
            LonghandId::applies_to_marker
        } else {
            all_longhands
        };
        let this_layout_parent = if backdrop {
            shared.initial
        } else {
            pseudo_layout_parent
        };
        let pseudo_pos = Position {
            is_root: false,
            in_flex_or_grid: this_layout_parent.display.blockifies_children(),
            in_webkit_box: this_layout_parent.display.is_webkit_box(),
            control: None,
            blocking_wheel,
            inert: None,
            in_top_layer: backdrop,
            pseudo: Some(pseudo),
        };
        let active_registry =
            (!shared.property_registry.is_empty()).then_some(shared.property_registry);
        let Some(pseudo_style) = cascade_blocks_l1_l2(
            blocks,
            &style,
            this_layout_parent,
            pseudo_pos,
            shared.env,
            applies,
            None,
            &mut scratch.mpc_l1,
            shared.l2_mpc,
            active_registry,
        ) else {
            delegate_node(out_slot);
            return None;
        };
        let pseudo_rendered = element_rendered
            && pseudo_style.display != Display::None
            && (marker || backdrop || pseudo_style.rare.content != Content::None);
        if pseudo_rendered && animation_style::may_start(&pseudo_style) {
            delegate_node(out_slot);
            return None;
        }
        if let Content::Items { items, .. } = &pseudo_style.rare.content
            && items
                .iter()
                .any(|item| matches!(item, ContentItem::Attr { .. }))
        {
            out_flags |= OUT_NEEDS_CONTENT_ATTR;
        }
        unit_flags = unit_flags.union(pseudo_style.unit_flags);
        let slot = match pseudo {
            PseudoId::Before => &mut pseudo_styles.before,
            PseudoId::After => &mut pseudo_styles.after,
            PseudoId::Marker => &mut pseudo_styles.marker,
            PseudoId::Backdrop => &mut pseudo_styles.backdrop,
        };
        *slot = Some(pseudo_style);
    }

    // What its `::-webkit-scrollbar` rules come to is worked out on the main
    // thread, with this style (`Walk::webkit_scrollbars`): until then what it
    // was, or each scroller that has some would count as changed.
    if let Some(old) = old
        && let Some(scrollbars) = &old.rare.webkit_scrollbars
    {
        let rare = Arc::make_mut(&mut style).rare_mut();
        rare.webkit_scrollbars = Some(scrollbars.clone());
        rare.webkit_scrollbar_units = old.rare.webkit_scrollbar_units;
    }

    // Keep old `Arc` when computed style is unchanged (exact match with `Walk::restyle`).
    let style_changed;
    let final_style = match old {
        Some(old_arc) if Arc::ptr_eq(old_arc, &style) || **old_arc == *style => {
            style_changed = false;
            old_arc.clone()
        }
        _ => {
            style_changed = true;
            style
        }
    };
    if style_changed {
        out_flags |= OUT_STYLE_CHANGED;
    }
    if element_rendered {
        out_flags |= OUT_RENDERED;
    }
    if unit_flags.has_viewport() {
        out_flags |= OUT_VIEWPORT_USED;
    }
    if unit_flags.has_font_metric() {
        out_flags |= OUT_FONT_METRIC_USED;
    }
    if unit_flags.has_root_font_metric() {
        out_flags |= OUT_ROOT_FONT_METRIC_USED;
    }

    // Propagate inherited / display / explicit-inheritance / animation changes.
    let mut subtree = mode == Mode::Subtree || wm == WorkMode::Subtree;
    if shared.has_seen_animations
        && old.is_some_and(|old_arc| {
            (old_arc.display == Display::None) != (final_style.display == Display::None)
        })
    {
        subtree = true;
    }

    let differs = if !style_changed {
        final_style.display == Display::Contents && mode != Mode::Clean
    } else {
        old.is_none_or(|old_arc| {
            !old_arc.same_inherited(&final_style)
                || old_arc.display != final_style.display
                || (node_flags & NODE_CHILD_HAS_EXPLICIT_INHERITANCE != 0
                    && check_flat_explicit_inheritance(tree, idx, &mut out_flags))
        }) || (final_style.display == Display::Contents && mode != Mode::Clean)
    };

    let below_mode = if subtree {
        Mode::Subtree
    } else if differs {
        Mode::Element
    } else {
        Mode::Clean
    };

    let animated_children = style_changed && shared.has_animated_elements;
    let has_flattened_children = tree.first_child[i] != NONE_IDX;

    // If `wm == WorkMode::LocalOnly`, this node has clean element children that
    // were NOT flattened; if `below_mode != Clean` or `animated_children`, ask
    // Phase 3 to walk its children on the main thread.
    if wm == WorkMode::LocalOnly && (below_mode != Mode::Clean || animated_children) {
        match below_mode {
            Mode::Subtree => out_flags |= OUT_DELEGATE_CHILDREN_SUBTREE,
            Mode::Element | Mode::Place => out_flags |= OUT_DELEGATE_CHILDREN_ELEMENT,
            Mode::Clean => out_flags |= OUT_DELEGATE_CHILDREN_ANIMATED,
        }
    }

    let descend = if has_flattened_children {
        let child_layout = if final_style.display == Display::Contents {
            parents.layout.clone()
        } else {
            final_style.clone()
        };
        Some((
            ParallelParents {
                style: final_style.clone(),
                layout: child_layout,
                rendered: element_rendered,
                changed: style_changed,
            },
            below_mode,
        ))
    } else {
        None
    };

    let pseudo = (pseudo_styles != PseudoStyles::default()).then(|| Box::new(pseudo_styles));
    *out_slot = StyleOutput::Styled {
        style: final_style,
        pseudo,
        presentation,
        out_flags,
    };
    descend
}

/// Checks whether any flattened child of `idx` had `explicit_inheritance` in
/// its previous style (for `LocalOnly` with unflattened children, returns `true`
/// conservatively so Phase 3 handles child propagation and lazy bit clearing).
fn check_flat_explicit_inheritance(tree: &FlatTree, idx: u32, out_flags: &mut u16) -> bool {
    let first = tree.first_child[idx as usize];
    if first == NONE_IDX {
        // `LocalOnly` has unflattened element children; be conservative.
        return tree.work_mode[idx as usize] == WorkMode::LocalOnly;
    }
    let mut child = first;
    while child != NONE_IDX {
        let c = child as usize;
        if matches!(
            tree.work_mode[c],
            WorkMode::Skip | WorkMode::DelegateSubtree
        ) {
            // `Skip`/`DelegateSubtree` didn't clone `old_style`; be conservative.
            return true;
        }
        if tree.old_style[c]
            .as_ref()
            .is_some_and(|s| s.explicit_inheritance)
        {
            return true;
        }
        child = tree.next_sibling[c];
    }
    *out_flags |= OUT_CLEAR_EXPLICIT_INHERITANCE;
    false
}

fn compute_flat_hints(
    tree: &FlatTree,
    shared: &ParallelShared<'_>,
    scratch: &mut WorkerScratch,
    idx: u32,
) -> Option<(Arc<CssPropertyValueSet>, Option<NonZeroU64>)> {
    let i = idx as usize;
    let ns = tree.namespace[i];
    let local = tree.local[i];
    let raw_attrs = tree.attrs_of(idx);
    let mut attr_views: SmallVec<[FlatHintAttr<'_>; 8]> = SmallVec::with_capacity(raw_attrs.len());
    for a in raw_attrs {
        attr_views.push(FlatHintAttr {
            qname: a.qname,
            ns: a.ns,
            local: a.local,
            value: tree.str_slice(a.val_start, a.val_len),
        });
    }
    match ns {
        names::HTML_NAMESPACE => {
            let mut table_views: SmallVec<[FlatHintAttr<'_>; 8]> = SmallVec::new();
            let table_slice = if matches!(local, names::local::TD | names::local::TH)
                && let Some(table_idx) = tree.cell_table_idx(idx)
            {
                for a in tree.attrs_of(table_idx) {
                    table_views.push(FlatHintAttr {
                        qname: a.qname,
                        ns: a.ns,
                        local: a.local,
                        value: tree.str_slice(a.val_start, a.val_len),
                    });
                }
                Some(table_views.as_slice())
            } else {
                None
            };
            let flags = tree.node_flags[i];
            let directionality = if tree.pseudo_bits[i] & PSEUDO_DIR_RTL != 0 {
                computed_style::Direction::Rtl
            } else {
                computed_style::Direction::Ltr
            };
            hints::flat_html_declarations(
                tree.qname[i],
                local,
                &attr_views,
                table_slice,
                tree.hint_names,
                flags & NODE_EDITABLE_WRAP != 0,
                tree.seen_dir,
                flags & NODE_IS_DIR_AUTO != 0,
                directionality,
                shared.url_context,
            )
        }
        names::SVG_NAMESPACE => {
            let svg_table = shared
                .svg_table
                .expect("SvgHintTable prebuilt before parallel SVG style");
            hints::flat_svg_declarations(
                local,
                &attr_views,
                svg_table,
                shared.name_snapshot,
                shared.url_context,
                &mut scratch.pres_l1,
                shared.l2_pres,
                &mut scratch.whole_l1,
                shared.l2_whole,
            )
        }
        _ => None,
    }
}

fn collect_flat_rule_blocks<'t, 's>(
    tree: &'t FlatTree,
    shared: &ParallelShared<'s>,
    scratch: &mut WorkerScratch,
    idx: u32,
    matched_rules: &mut [Vec<Block<'s>>; 6],
) -> ElementKeys<'t> {
    for target in matched_rules.iter_mut() {
        target.clear();
    }
    let i = idx as usize;
    let id = (tree.id_addr[i] != 0).then_some((tree.id_addr[i], tree.id_hash[i]));
    let keys = ElementKeys::new_with_hash(
        tree.local[i],
        tree.local_hash[i],
        tree.namespace[i],
        shared.is_html_document,
        id,
        tree.classes_of(idx),
        tree.attr_bloom[i],
        tree.attr_bits[i],
    );
    let ua_rules = shared.ua.set.rules().len();
    let mut sink = FlatSink::new(tree, idx);

    let include_backdrop = tree.node_flags[i] & NODE_IN_TOP_LAYER != 0;
    match_flat_index(
        tree,
        shared,
        scratch,
        idx,
        &keys,
        shared.ua,
        Origin::UserAgent,
        0,
        None,
        None,
        false,
        include_backdrop,
        &mut sink,
        matched_rules,
    );
    for (index, first, layer_map, implicit_roots) in shared.author {
        match_flat_index(
            tree,
            shared,
            scratch,
            idx,
            &keys,
            index,
            Origin::Author,
            ua_rules.saturating_add(*first),
            *layer_map,
            *implicit_roots,
            false,
            include_backdrop,
            &mut sink,
            matched_rules,
        );
    }
    sink.flush();

    for target in matched_rules.iter_mut() {
        if target.len() > 1 {
            target.sort_by_key(|(priority, ..)| *priority);
        }
    }
    keys
}

fn collect_flat_marker_blocks<'t, 's>(
    tree: &'t FlatTree,
    shared: &ParallelShared<'s>,
    scratch: &mut WorkerScratch,
    idx: u32,
    keys: &ElementKeys<'t>,
    marker_blocks: &mut Vec<Block<'s>>,
) {
    let ua_rules = shared.ua.set.rules().len();
    let mut sink = FlatSink::new(tree, idx);
    if !shared.ua.marker.is_empty() {
        match_flat_marker_index(
            tree,
            shared,
            scratch,
            idx,
            keys,
            shared.ua,
            Origin::UserAgent,
            0,
            None,
            None,
            &mut sink,
            marker_blocks,
        );
    }
    for (index, first, layer_map, implicit_roots) in shared.author {
        if !index.marker.is_empty() {
            match_flat_marker_index(
                tree,
                shared,
                scratch,
                idx,
                keys,
                index,
                Origin::Author,
                ua_rules.saturating_add(*first),
                *layer_map,
                *implicit_roots,
                &mut sink,
                marker_blocks,
            );
        }
    }
    sink.flush();
    if marker_blocks.len() > 1 {
        marker_blocks.sort_by_key(|(priority, ..)| *priority);
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "parallel bucket matching threads index, keys, scope roots, sink, and matched_rules buffers"
)]
fn match_flat_index<'t, 's>(
    tree: &'t FlatTree,
    shared: &ParallelShared<'s>,
    scratch: &mut WorkerScratch,
    idx: u32,
    keys: &ElementKeys<'t>,
    index: &'s RuleIndex,
    origin: Origin,
    first: usize,
    layer_map: Option<&'s [u16]>,
    implicit_roots: Option<&'s [ImplicitScopeRoot<u32>]>,
    include_marker: bool,
    include_backdrop: bool,
    sink: &mut FlatSink<'t>,
    matched_rules: &mut [Vec<Block<'s>>; 6],
) {
    let rules = index.set.rules();
    let is_quirks = shared.quirks;
    let flat_elem = FlatMatchElement::new(tree, idx);
    let implicit_key = implicit_roots.map_or(0, |r| r.as_ptr().addr());
    let resolve_implicit = |sheet_idx: u32| -> ImplicitScopeRoot<u32> {
        implicit_roots
            .and_then(|roots| roots.get(sheet_idx as usize).copied())
            .unwrap_or(ImplicitScopeRoot::None)
    };
    let mut match_ctx = MatchContext {
        is_html_document: shared.is_html_document,
        is_quirks,
        has_forced_pseudo_classes: false,
        mode: MatchMode::Normal,
        current_host: None,
        featureless: false,
        scope_element: None,
        in_scope_prelude: false,
        relative_anchor: None,
        nesting_level: 0,
        subject_id: Some(idx),
        subject_keys: Some(keys),
        caches: &mut scratch.match_caches,
    };

    let scope_frame = &mut scratch.scope_frame;
    if let Some(outer_scope_id) = index.set.single_outer_scope() {
        let active = !scope_frame
            .activations(
                flat_elem,
                0,
                false,
                index,
                outer_scope_id,
                implicit_key,
                &resolve_implicit,
                &mut match_ctx,
                sink,
                |_, _, _, _| unreachable!("parallel FlatTree requires compiled scope preludes"),
            )
            .is_empty();
        if !active {
            return;
        }
    }

    let bloom = &scratch.bloom;
    let matched_multi = &mut scratch.matched_multi;
    matched_multi.clear();
    let mut needs_merge = false;
    let mut matched_count = scratch.matched;
    let missing_bloom = !keys.element_bloom;

    let mut offer_bucket = |entries: &[HotEntry], probe: BucketProbe| {
        for &hot in entries {
            if hot.subject_bloom & missing_bloom != 0 {
                continue;
            }
            if !hot.matches_namespace(keys) {
                continue;
            }
            if !bloom.might_contain_all(hot.ancestor_hashes) {
                continue;
            }
            let cold = index.cold(hot);
            let target = TARGETS[usize::from(cold.target)];
            let scope_id = index.set.rule_scope_id(cold.rule as usize);
            let matched_proximity: Option<u16> = if scope_id == 0 {
                let did_match = if let Some(covered_match) =
                    cold.eval_covered(keys, is_quirks, probe, |str_idx| {
                        let expected = &index.bytecode.strings[str_idx as usize].text;
                        tree.id_str(idx)
                            .is_some_and(|actual| actual.eq_ignore_ascii_case(expected))
                    }) {
                    covered_match
                } else {
                    debug_assert!(
                        cold.has_bytecode(),
                        "parallel FlatTree requires all selectors compiled to bytecode"
                    );
                    let (start, end) = cold.bytecode_range();
                    let skip_first = cold.can_skip_first_op(probe, is_quirks);
                    match_ctx.mode = match target {
                        Target::Element => MatchMode::Normal,
                        Target::Selection => MatchMode::Selection,
                        Target::Pseudo(_) => MatchMode::ForStatelessPseudoElement,
                    };
                    match_ctx.scope_element = None;
                    matched_count = matched_count.wrapping_add(1);
                    match_compiled(
                        &index.bytecode,
                        start,
                        end,
                        skip_first,
                        flat_elem,
                        &mut match_ctx,
                        sink,
                    )
                };
                did_match.then_some(CascadePriority::UNSCOPED_PROXIMITY)
            } else {
                let acts = scope_frame.activations(
                    flat_elem,
                    0,
                    false,
                    index,
                    scope_id,
                    implicit_key,
                    &resolve_implicit,
                    &mut match_ctx,
                    sink,
                    |_, _, _, _| unreachable!("parallel FlatTree requires compiled scope preludes"),
                );
                if acts.is_empty() {
                    continue;
                }
                debug_assert!(
                    cold.has_bytecode(),
                    "parallel FlatTree requires all scoped selectors compiled to bytecode"
                );
                let (start, end) = cold.bytecode_range();
                let skip_first = cold.can_skip_first_op(probe, is_quirks);
                match_ctx.mode = match target {
                    Target::Element => MatchMode::Normal,
                    Target::Selection => MatchMode::Selection,
                    Target::Pseudo(_) => MatchMode::ForStatelessPseudoElement,
                };
                let mut found_prox = None;
                for act in acts {
                    match_ctx.scope_element = Some(act.root);
                    matched_count = matched_count.wrapping_add(1);
                    if match_compiled(
                        &index.bytecode,
                        start,
                        end,
                        skip_first,
                        flat_elem,
                        &mut match_ctx,
                        sink,
                    ) {
                        found_prox = Some(CascadePriority::proximity(act.hops));
                        break;
                    }
                }
                match_ctx.scope_element = None;
                found_prox
            };
            if let Some(proximity) = matched_proximity
                && rules[cold.rule as usize].container_query == 0
            {
                if !cold.is_multi_selector() {
                    let active = &rules[cold.rule as usize];
                    let layer_order = CascadeLayerMap::map_layer(layer_map, active.local_layer);
                    let target_blocks = &mut matched_rules[target_index(target)];
                    push_block(
                        |block| target_blocks.push(block),
                        origin,
                        0,
                        false,
                        layer_order,
                        cold.specificity,
                        proximity,
                        first.saturating_add(cold.rule as usize),
                        &active.block,
                        BlockSource::Rule(&active.block),
                    );
                } else if !needs_merge {
                    if let Some(existing) = matched_multi
                        .iter_mut()
                        .find(|(t, r, _, _)| *t == cold.target && *r == cold.rule)
                    {
                        if (cold.specificity, proximity) > (existing.2, existing.3) {
                            existing.2 = cold.specificity;
                            existing.3 = proximity;
                        }
                    } else {
                        matched_multi.push((cold.target, cold.rule, cold.specificity, proximity));
                        if matched_multi.len() > 16 {
                            needs_merge = true;
                        }
                    }
                } else {
                    matched_multi.push((cold.target, cold.rule, cold.specificity, proximity));
                }
            }
        }
    };

    let attrs = tree.attrs_of(idx);
    index.for_each_tree_bucket(
        keys,
        is_quirks,
        |visit_attr| {
            for attr in attrs {
                visit_attr(attr.local);
            }
        },
        &mut offer_bucket,
    );
    if !index.selection.is_empty() {
        offer_bucket(&index.selection, BucketProbe::Other);
    }
    if include_marker && !index.marker.is_empty() {
        offer_bucket(&index.marker, BucketProbe::Other);
    }
    if include_backdrop && !index.backdrop.is_empty() {
        offer_bucket(&index.backdrop, BucketProbe::Other);
    }
    if !index.fullscreen.is_empty() && tree.pseudo_bits[idx as usize] & PSEUDO_FULLSCREEN != 0 {
        offer_bucket(&index.fullscreen, BucketProbe::Other);
    }

    if !matched_multi.is_empty() {
        if needs_merge {
            matched_multi.sort_unstable_by_key(|&(t, r, _, _)| (r, t));
            let mut write = 0usize;
            for read in 0..matched_multi.len() {
                let item = matched_multi[read];
                if let Some(prev_idx) = write.checked_sub(1)
                    && matched_multi[prev_idx].0 == item.0
                    && matched_multi[prev_idx].1 == item.1
                {
                    if (item.2, item.3) > (matched_multi[prev_idx].2, matched_multi[prev_idx].3) {
                        matched_multi[prev_idx].2 = item.2;
                        matched_multi[prev_idx].3 = item.3;
                    }
                } else {
                    matched_multi[write] = item;
                    write = write.saturating_add(1);
                }
            }
            matched_multi.truncate(write);
        }
        for &(target_idx, rule_idx, specificity, proximity) in matched_multi.iter() {
            let target = TARGETS[usize::from(target_idx)];
            let active = &rules[rule_idx as usize];
            let layer_order = CascadeLayerMap::map_layer(layer_map, active.local_layer);
            let target_blocks = &mut matched_rules[target_index(target)];
            push_block(
                |block| target_blocks.push(block),
                origin,
                0,
                false,
                layer_order,
                specificity,
                proximity,
                first.saturating_add(rule_idx as usize),
                &active.block,
                BlockSource::Rule(&active.block),
            );
        }
    }
    scratch.matched = matched_count;
}

#[expect(
    clippy::too_many_arguments,
    reason = "deferred ::marker matcher mirrors match_flat_index for list-item elements"
)]
fn match_flat_marker_index<'t, 's>(
    tree: &'t FlatTree,
    shared: &ParallelShared<'s>,
    scratch: &mut WorkerScratch,
    idx: u32,
    keys: &ElementKeys<'t>,
    index: &'s RuleIndex,
    origin: Origin,
    first: usize,
    layer_map: Option<&'s [u16]>,
    implicit_roots: Option<&'s [ImplicitScopeRoot<u32>]>,
    sink: &mut FlatSink<'t>,
    marker_blocks: &mut Vec<Block<'s>>,
) {
    let rules = index.set.rules();
    let is_quirks = shared.quirks;
    let flat_elem = FlatMatchElement::new(tree, idx);
    let implicit_key = implicit_roots.map_or(0, |r| r.as_ptr().addr());
    let resolve_implicit = |sheet_idx: u32| -> ImplicitScopeRoot<u32> {
        implicit_roots
            .and_then(|roots| roots.get(sheet_idx as usize).copied())
            .unwrap_or(ImplicitScopeRoot::None)
    };
    let mut match_ctx = MatchContext {
        is_html_document: shared.is_html_document,
        is_quirks,
        has_forced_pseudo_classes: false,
        mode: MatchMode::ForStatelessPseudoElement,
        current_host: None,
        featureless: false,
        scope_element: None,
        in_scope_prelude: false,
        relative_anchor: None,
        nesting_level: 0,
        subject_id: Some(idx),
        subject_keys: Some(keys),
        caches: &mut scratch.match_caches,
    };

    let scope_frame = &mut scratch.scope_frame;
    if let Some(outer_scope_id) = index.set.single_outer_scope() {
        let active = !scope_frame
            .activations(
                flat_elem,
                0,
                false,
                index,
                outer_scope_id,
                implicit_key,
                &resolve_implicit,
                &mut match_ctx,
                sink,
                |_, _, _, _| unreachable!("parallel FlatTree requires compiled scope preludes"),
            )
            .is_empty();
        if !active {
            return;
        }
    }

    let bloom = &scratch.bloom;
    let matched_multi = &mut scratch.matched_multi;
    matched_multi.clear();
    let mut needs_merge = false;
    let mut matched_count = scratch.matched;
    let missing_bloom = !keys.element_bloom;

    for &hot in &index.marker {
        if hot.subject_bloom & missing_bloom != 0 {
            continue;
        }
        if !hot.matches_namespace(keys) {
            continue;
        }
        if !bloom.might_contain_all(hot.ancestor_hashes) {
            continue;
        }
        let cold = index.cold(hot);
        let scope_id = index.set.rule_scope_id(cold.rule as usize);
        let matched_proximity: Option<u16> = if scope_id == 0 {
            let did_match = if let Some(covered_match) =
                cold.eval_covered(keys, is_quirks, BucketProbe::Other, |str_idx| {
                    let expected = &index.bytecode.strings[str_idx as usize].text;
                    tree.id_str(idx)
                        .is_some_and(|actual| actual.eq_ignore_ascii_case(expected))
                }) {
                covered_match
            } else {
                debug_assert!(
                    cold.has_bytecode(),
                    "parallel FlatTree requires all marker selectors compiled to bytecode"
                );
                let (start, end) = cold.bytecode_range();
                match_ctx.scope_element = None;
                matched_count = matched_count.wrapping_add(1);
                match_compiled(
                    &index.bytecode,
                    start,
                    end,
                    false,
                    flat_elem,
                    &mut match_ctx,
                    sink,
                )
            };
            did_match.then_some(CascadePriority::UNSCOPED_PROXIMITY)
        } else {
            let acts = scope_frame.activations(
                flat_elem,
                0,
                false,
                index,
                scope_id,
                implicit_key,
                &resolve_implicit,
                &mut match_ctx,
                sink,
                |_, _, _, _| unreachable!("parallel FlatTree requires compiled scope preludes"),
            );
            if acts.is_empty() {
                continue;
            }
            debug_assert!(
                cold.has_bytecode(),
                "parallel FlatTree requires all scoped marker selectors compiled to bytecode"
            );
            let (start, end) = cold.bytecode_range();
            let mut found_prox = None;
            for act in acts {
                match_ctx.scope_element = Some(act.root);
                matched_count = matched_count.wrapping_add(1);
                if match_compiled(
                    &index.bytecode,
                    start,
                    end,
                    false,
                    flat_elem,
                    &mut match_ctx,
                    sink,
                ) {
                    found_prox = Some(CascadePriority::proximity(act.hops));
                    break;
                }
            }
            match_ctx.scope_element = None;
            found_prox
        };
        if let Some(proximity) = matched_proximity
            && rules[cold.rule as usize].container_query == 0
        {
            if !cold.is_multi_selector() {
                let active = &rules[cold.rule as usize];
                let layer_order = CascadeLayerMap::map_layer(layer_map, active.local_layer);
                push_block(
                    |block| marker_blocks.push(block),
                    origin,
                    0,
                    false,
                    layer_order,
                    cold.specificity,
                    proximity,
                    first.saturating_add(cold.rule as usize),
                    &active.block,
                    BlockSource::Rule(&active.block),
                );
            } else if !needs_merge {
                if let Some(existing) = matched_multi
                    .iter_mut()
                    .find(|(t, r, _, _)| *t == cold.target && *r == cold.rule)
                {
                    if (cold.specificity, proximity) > (existing.2, existing.3) {
                        existing.2 = cold.specificity;
                        existing.3 = proximity;
                    }
                } else {
                    matched_multi.push((cold.target, cold.rule, cold.specificity, proximity));
                    if matched_multi.len() > 16 {
                        needs_merge = true;
                    }
                }
            } else {
                matched_multi.push((cold.target, cold.rule, cold.specificity, proximity));
            }
        }
    }

    if !matched_multi.is_empty() {
        if needs_merge {
            matched_multi.sort_unstable_by_key(|&(t, r, _, _)| (r, t));
            let mut write = 0usize;
            for read in 0..matched_multi.len() {
                let item = matched_multi[read];
                if let Some(prev_idx) = write.checked_sub(1)
                    && matched_multi[prev_idx].0 == item.0
                    && matched_multi[prev_idx].1 == item.1
                {
                    if (item.2, item.3) > (matched_multi[prev_idx].2, matched_multi[prev_idx].3) {
                        matched_multi[prev_idx].2 = item.2;
                        matched_multi[prev_idx].3 = item.3;
                    }
                } else {
                    matched_multi[write] = item;
                    write = write.saturating_add(1);
                }
            }
            matched_multi.truncate(write);
        }
        for &(_, rule_idx, specificity, proximity) in matched_multi.iter() {
            let active = &rules[rule_idx as usize];
            let layer_order = CascadeLayerMap::map_layer(layer_map, active.local_layer);
            push_block(
                |block| marker_blocks.push(block),
                origin,
                0,
                false,
                layer_order,
                specificity,
                proximity,
                first.saturating_add(rule_idx as usize),
                &active.block,
                BlockSource::Rule(&active.block),
            );
        }
    }
    scratch.matched = matched_count;
}
