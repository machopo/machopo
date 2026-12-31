//! Evaluating an XPath expression (Blink's `LocationPath`, `Step`,
//! `Filter`, `EqTestOp`, `NodeSet` and `xpath_functions.cc`).
//!
//! Blink makes a list of nodes for each part of an expression that is nodes,
//! and reads it. Here a part is walked (`visit`), each node given as it is
//! met: what asks only whether there is one, or for the first, stops there,
//! as does a step whose predicate is a number once it is at that position.
//!
//! An expression is evaluated within one operation of the DOM, whose nodes
//! don't move or die in it, and which no script runs in.

use std::borrow::{Borrow, Cow};
use std::cell::Cell;
use std::cmp::Ordering;
use std::ops::Deref;

use dom::{Cx, DomString, NodeKind, NodeRef, XPathName, XPathNamespace, names};
use elise::Gc;
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use xpath::{
    Arithmetic, Axis, Comparison, Expr, ExprId, Expression, Function, NodeTest, Predicate,
    PredicateTest, Start, Step, Type,
};

thread_local! {
    /// How many nodes and attributes, on this thread, evaluations walked to.
    /// Counted in debug builds only.
    static NODES_WALKED: Cell<u64> = const { Cell::new(0) };
}

/// How many nodes and attributes, on this thread, XPath expressions walked
/// to: what tells one stopped early. `None` in release builds. For tests.
pub fn xpath_nodes_walked_for_testing() -> Option<u64> {
    cfg!(debug_assertions).then(|| NODES_WALKED.get())
}

/// Why an evaluation has no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Failure {
    /// Something that isn't nodes was where only nodes will do.
    NotNodes,
    /// A thorough evaluation walked to too many nodes (`Evaluator::
    /// thorough`).
    TooLong,
}

/// Why a walk ended before its last node.
enum Stop {
    /// Whoever walks needs no more nodes.
    Enough,
    Failed(Failure),
}

impl From<Failure> for Stop {
    fn from(failure: Failure) -> Self {
        Self::Failed(failure)
    }
}

type Walk = Result<(), Stop>;

/// What each node of a walk is given to. Dynamic: an expression's parts are
/// inside one another to any depth, and their closures' types would be too.
type Visitor<'v, 'gc> = &'v mut dyn FnMut(Place<'gc>) -> Walk;

/// A walk's end, if it was no failure.
fn ended(walk: Walk) -> Result<(), Failure> {
    match walk {
        Ok(()) | Err(Stop::Enough) => Ok(()),
        Err(Stop::Failed(failure)) => Err(failure),
    }
}

/// A node, or an attribute of an element: its `Attr` isn't made until it is
/// in a result.
#[derive(Clone, Copy)]
pub(super) struct Place<'gc> {
    /// The element, for an attribute that has one.
    pub(super) node: NodeRef<'gc>,
    /// Its place among the element's attributes.
    pub(super) attribute: Option<usize>,
}

impl<'gc> Place<'gc> {
    fn of(node: NodeRef<'gc>) -> Self {
        Self {
            node,
            attribute: None,
        }
    }

    /// The place of `node`, which may be an `Attr`.
    pub(super) fn of_context(cx: &Cx<'_, 'gc>, node: NodeRef<'gc>) -> Self {
        if cx.kind(node) == NodeKind::Attr
            && let Some(element) = cx.attr_owner(node)
        {
            let name = cx.attr_name(node);
            let attribute = (0..cx.attribute_count(element)).find(|&index| {
                cx.attribute_name_at(element, index)
                    .is_some_and(|other| other.ids() == name)
            });
            return Self {
                node: element,
                attribute,
            };
        }
        Self::of(node)
    }

    /// The node it is, an attribute's `Attr` made if it has none.
    pub(super) fn node(self, cx: &Cx<'_, 'gc>) -> NodeRef<'gc> {
        match self.attribute {
            None => self.node,
            Some(index) => cx
                .attr_node_at(self.node, index)
                .expect("no attribute goes away while an expression is evaluated"),
        }
    }

    /// What tells it from every other.
    pub(super) fn key(self) -> (usize, Option<usize>) {
        (address(self.node), self.attribute)
    }
}

/// A node's address, which is its own for as long as an operation lasts.
fn address(node: NodeRef<'_>) -> usize {
    std::ptr::from_ref(node.into_ref()).addr()
}

/// Where an expression is evaluated: XPath's context.
#[derive(Clone, Copy)]
struct Context<'gc> {
    place: Place<'gc>,
    position: usize,
    size: usize,
}

/// What order nodes are in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Order {
    Document,
    /// Document order from its end: what one reverse axis gives.
    Reverse,
    Unknown,
}

/// Nodes with no duplicates (Blink's `NodeSet`).
struct NodeSet<'gc> {
    places: Vec<Place<'gc>>,
    order: Order,
    /// Whether none of them is inside another.
    disjoint: bool,
}

/// What is known of a step's nodes before it is taken.
#[derive(Clone, Copy)]
struct Outlook {
    order: Order,
    disjoint: bool,
    /// Whether no node is met twice.
    distinct: bool,
}

/// A string on its way: the DOM's own ones are counted, not copied.
enum Text<'e> {
    Str(Cow<'e, str>),
    Dom(DomString),
    Name(names::Name),
}

impl Text<'_> {
    const EMPTY: Self = Self::Str(Cow::Borrowed(""));

    fn into_dom_string(self) -> DomString {
        match self {
            Self::Dom(string) | Self::Name(names::Name::Dynamic(string)) => string,
            text => DomString::new(&text),
        }
    }
}

impl Deref for Text<'_> {
    type Target = str;

    fn deref(&self) -> &str {
        match self {
            Self::Str(text) => text,
            Self::Dom(string) => string.borrow(),
            Self::Name(name) => name,
        }
    }
}

/// What a result is to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Wanted {
    /// The value as the expression's type has it, nodes as they are met.
    Natural,
    Number,
    String,
    Boolean,
    /// All nodes, in document order.
    InOrder,
    /// Any one node: the first that is met.
    Any,
    /// The first in document order.
    First,
}

/// What an expression evaluates to.
pub(super) enum Value<'gc> {
    Number(f64),
    String(DomString),
    Boolean(bool),
    Nodes(Vec<Place<'gc>>),
}

/// How many nodes a debug build's thorough evaluation may walk to.
const THOROUGH_WALK: usize = 4_096;

/// An expression being evaluated.
pub(super) struct Evaluator<'a, 'c, 'gc> {
    cx: &'a Cx<'c, 'gc>,
    expression: &'a Expression,
    names: &'a [XPathName],
    context: Place<'gc>,
    /// Whether the nodes are of an HTML document: names' matching differs.
    html: bool,
    /// Without what makes it fast: no walk ends early, every list is looked
    /// through for duplicates and sorted, and every pair of nodes is
    /// compared. What debug builds compare the usual evaluation with.
    thorough: bool,
    /// Whether a walk may end early. Not where that would hide a failure.
    early: bool,
    /// How many more nodes a thorough evaluation may walk to.
    budget: Cell<usize>,
}

impl<'a, 'c, 'gc> Evaluator<'a, 'c, 'gc> {
    pub(super) fn new(
        cx: &'a Cx<'c, 'gc>,
        expression: &'a Expression,
        names: &'a [XPathName],
        context: Place<'gc>,
    ) -> Self {
        Self {
            cx,
            expression,
            names,
            context,
            html: cx.is_html_document(cx.document_of(context.node)),
            thorough: false,
            early: !expression.may_fail(),
            budget: Cell::new(THOROUGH_WALK),
        }
    }

    pub(super) fn thorough(self) -> Self {
        Self {
            thorough: true,
            early: false,
            ..self
        }
    }

    /// The whole expression's value at its context, as `wanted`. Nodes
    /// wanted of an expression that isn't nodes are its value as it is, for
    /// the caller to refuse.
    pub(super) fn evaluate(&self, wanted: Wanted) -> Result<Value<'gc>, Failure> {
        let root = self.expression.root();
        let at = Context {
            place: self.context,
            position: 1,
            size: 1,
        };
        let ty = self.expression.type_of(root);
        Ok(match wanted {
            Wanted::Number => Value::Number(self.number(root, at)?),
            Wanted::String => Value::String(self.string(root, at)?.into_dom_string()),
            Wanted::Boolean => Value::Boolean(self.boolean(root, at)?),
            _ if ty != Type::Nodes => match ty {
                Type::Number => Value::Number(self.number(root, at)?),
                Type::String => Value::String(self.string(root, at)?.into_dom_string()),
                Type::Boolean | Type::Nodes => Value::Boolean(self.boolean(root, at)?),
            },
            Wanted::Natural => Value::Nodes(self.nodes(root, at)?.places),
            Wanted::InOrder => {
                let mut places = Vec::new();
                ended(self.visit_in_order(root, at, &mut |place| {
                    places.push(place);
                    Ok(())
                }))?;
                Value::Nodes(places)
            }
            Wanted::Any => {
                let mut any = None;
                ended(self.visit(root, at, &mut |place| {
                    any.get_or_insert(place);
                    self.enough()
                }))?;
                Value::Nodes(any.into_iter().collect())
            }
            Wanted::First => Value::Nodes(self.first(root, at)?.into_iter().collect()),
        })
    }

    /// The end of a walk that needs no more nodes, if it may end early.
    fn enough(&self) -> Walk {
        if self.early {
            Err(Stop::Enough)
        } else {
            Ok(())
        }
    }

    fn boolean(&self, id: ExprId, at: Context<'gc>) -> Result<bool, Failure> {
        match self.expression.get(id) {
            Expr::Or(operands) => {
                for &operand in operands {
                    if self.boolean(operand, at)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            Expr::And(operands) => {
                for &operand in operands {
                    if !self.boolean(operand, at)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            Expr::Compare(first, rest) => self.compare_all(*first, rest, at),
            _ => match self.expression.type_of(id) {
                Type::Nodes => self.any_node(id, at),
                // Not of a NaN.
                Type::Number => Ok(self.number(id, at)?.abs() > 0.0),
                Type::String => Ok(!self.string(id, at)?.is_empty()),
                Type::Boolean => self.call_boolean(id, at),
            },
        }
    }

    fn number(&self, id: ExprId, at: Context<'gc>) -> Result<f64, Failure> {
        match self.expression.get(id) {
            Expr::Number(number) => Ok(*number),
            Expr::Arithmetic(first, rest) => {
                let mut result = self.number(*first, at)?;
                for &(operator, operand) in rest {
                    result = Arithmetic::of(operator, result, self.number(operand, at)?);
                }
                Ok(result)
            }
            Expr::Negate { operand, twice } => {
                let number = self.number(*operand, at)?;
                Ok(if *twice { number } else { -number })
            }
            _ => match self.expression.type_of(id) {
                Type::Number => self.call_number(id, at),
                Type::Boolean => Ok(f64::from(u8::from(self.boolean(id, at)?))),
                Type::String | Type::Nodes => Ok(xpath::number_from_str(&self.string(id, at)?)),
            },
        }
    }

    fn string(&self, id: ExprId, at: Context<'gc>) -> Result<Text<'a>, Failure> {
        let expression = self.expression;
        if let Expr::Literal(text) = expression.get(id) {
            return Ok(Text::Str(Cow::Borrowed(text)));
        }
        Ok(match expression.type_of(id) {
            Type::String => self.call_string(id, at)?,
            Type::Number => Text::Str(xpath::number_to_string(self.number(id, at)?)),
            Type::Boolean => Text::Str(Cow::Borrowed(if self.boolean(id, at)? {
                "true"
            } else {
                "false"
            })),
            Type::Nodes => self
                .first(id, at)?
                .map_or(Text::EMPTY, |first| self.string_value(first)),
        })
    }

    /// Evaluates `id` for its failure alone.
    fn check(&self, id: ExprId, at: Context<'gc>) -> Result<(), Failure> {
        if self.expression.may_fail() {
            // Each type can be a boolean, which evaluates it whole if
            // nothing ends early.
            self.boolean(id, at)?;
        }
        Ok(())
    }

    /// All of `id`'s nodes.
    fn nodes(&self, id: ExprId, at: Context<'gc>) -> Result<NodeSet<'gc>, Failure> {
        if let Expr::Path { start, steps } = self.expression.get(id) {
            let Some((last, before)) = steps.split_last() else {
                return self.start(*start, at);
            };
            let from = self.steps(*start, before, at)?;
            return self.step(&from, last);
        }
        let mut places = Vec::new();
        ended(self.visit(id, at, &mut |place| {
            places.push(place);
            Ok(())
        }))?;
        Ok(NodeSet {
            places,
            order: match self.expression.get(id) {
                Expr::Filter { .. } if !self.thorough => Order::Document,
                _ => Order::Unknown,
            },
            disjoint: false,
        })
    }

    fn any_node(&self, id: ExprId, at: Context<'gc>) -> Result<bool, Failure> {
        let mut any = false;
        ended(self.visit(id, at, &mut |_| {
            any = true;
            self.enough()
        }))?;
        Ok(any)
    }

    /// The first of `id`'s nodes in document order.
    fn first(&self, id: ExprId, at: Context<'gc>) -> Result<Option<Place<'gc>>, Failure> {
        let mut first = None;
        ended(self.visit_in_order(id, at, &mut |place| {
            first.get_or_insert(place);
            self.enough()
        }))?;
        Ok(first)
    }

    /// `f` of each of `id`'s nodes, once.
    fn visit(&self, id: ExprId, at: Context<'gc>, f: Visitor<'_, 'gc>) -> Walk {
        match self.expression.get(id) {
            Expr::Path { start, steps } => {
                let Some((last, before)) = steps.split_last() else {
                    return feed(self.start(*start, at)?.places, f);
                };
                let from = self.steps(*start, before, at)?;
                self.walk_step(&from, last, self.outlook(&from, last.axis), f)
            }
            Expr::Filter {
                primary,
                predicates,
            } => self.sift(
                predicates,
                if self.expression.is_simplified() {
                    predicates.iter().take_while(|p| !p.size).count()
                } else {
                    0
                },
                |f| self.visit_in_order(*primary, at, f),
                f,
            ),
            Expr::Union(operands) => {
                let mut seen = FxHashSet::default();
                for &operand in operands {
                    self.visit(operand, at, &mut |place| {
                        if seen.insert(place.key()) {
                            f(place)?;
                        }
                        Ok(())
                    })?;
                }
                Ok(())
            }
            Expr::Call(Function::Id, arguments) => feed(self.by_id(arguments[0], at)?, f),
            _ => {
                debug_assert!(self.expression.may_fail(), "the parser saw it coming");
                Err(Stop::Failed(Failure::NotNodes))
            }
        }
    }

    /// `visit` in document order.
    fn visit_in_order(&self, id: ExprId, at: Context<'gc>, f: Visitor<'_, 'gc>) -> Walk {
        let set = match self.expression.get(id) {
            // Already in it.
            Expr::Filter { .. } if !self.thorough => return self.visit(id, at, f),
            Expr::Path { start, steps } if !steps.is_empty() => {
                let (last, before) = steps.split_last().expect("it isn't empty");
                let from = self.steps(*start, before, at)?;
                let outlook = self.outlook(&from, last.axis);
                if outlook.order == Order::Document {
                    return self.walk_step(&from, last, outlook, f);
                }
                self.step(&from, last)?
            }
            _ => self.nodes(id, at)?,
        };
        feed(self.sorted(set), f)
    }

    /// The nodes a path starts from.
    fn start(&self, start: Start, at: Context<'gc>) -> Result<NodeSet<'gc>, Failure> {
        let place = match start {
            Start::Nodes(id) => return self.nodes(id, at),
            Start::Context => Some(at.place),
            Start::Root => {
                let node = at.place.node;
                // An `Attr` with no element is in no tree.
                (self.cx.kind(node) != NodeKind::Attr)
                    .then(|| Place::of(self.cx.root_node(node, false)))
            }
        };
        Ok(NodeSet {
            places: place.into_iter().collect(),
            order: Order::Document,
            disjoint: true,
        })
    }

    /// The nodes `steps` lead to.
    fn steps(
        &self,
        start: Start,
        steps: &[Step],
        at: Context<'gc>,
    ) -> Result<NodeSet<'gc>, Failure> {
        let mut nodes = self.start(start, at)?;
        for step in steps {
            nodes = self.step(&nodes, step)?;
        }
        Ok(nodes)
    }

    fn step(&self, from: &NodeSet<'gc>, step: &Step) -> Result<NodeSet<'gc>, Failure> {
        let outlook = self.outlook(from, step.axis);
        let mut places = Vec::new();
        ended(self.walk_step(from, step, outlook, &mut |place| {
            places.push(place);
            Ok(())
        }))?;
        Ok(NodeSet {
            places,
            order: outlook.order,
            disjoint: outlook.disjoint,
        })
    }

    /// What a step on `axis` from `from` gives (what Blink's
    /// `LocationPath::Evaluate` knows of it).
    fn outlook(&self, from: &NodeSet<'gc>, axis: Axis) -> Outlook {
        if self.thorough {
            return Outlook {
                order: Order::Unknown,
                disjoint: false,
                distinct: false,
            };
        }
        if from.places.len() < 2 {
            return Outlook {
                order: if axis.is_reverse() {
                    Order::Reverse
                } else {
                    Order::Document
                },
                disjoint: matches!(
                    axis,
                    Axis::Attribute
                        | Axis::Child
                        | Axis::FollowingSibling
                        | Axis::Parent
                        | Axis::PrecedingSibling
                        | Axis::SelfAxis
                ),
                distinct: true,
            };
        }
        match axis {
            // The nodes themselves, some left out.
            Axis::SelfAxis => Outlook {
                order: from.order,
                disjoint: from.disjoint,
                distinct: true,
            },
            // Each one's are after it and before what is in it and after it.
            Axis::Attribute => Outlook {
                order: match from.order {
                    Order::Document => Order::Document,
                    _ => Order::Unknown,
                },
                disjoint: true,
                distinct: true,
            },
            // Each one's before the next one's, if none is in another.
            Axis::Child | Axis::Descendant | Axis::DescendantOrSelf => Outlook {
                order: if from.disjoint && from.order == Order::Document {
                    Order::Document
                } else {
                    Order::Unknown
                },
                disjoint: from.disjoint && axis == Axis::Child,
                // A node has one parent.
                distinct: from.disjoint || axis == Axis::Child,
            },
            _ => Outlook {
                order: Order::Unknown,
                disjoint: false,
                distinct: false,
            },
        }
    }

    /// `f` of each node `step` leads to from `from`, once.
    fn walk_step(
        &self,
        from: &NodeSet<'gc>,
        step: &Step,
        outlook: Outlook,
        f: Visitor<'_, 'gc>,
    ) -> Walk {
        if outlook.distinct {
            for &place in &from.places {
                self.walk_step_from(place, step, f)?;
            }
            return Ok(());
        }
        let mut seen = FxHashSet::default();
        for &place in &from.places {
            self.walk_step_from(place, step, &mut |place| {
                if seen.insert(place.key()) {
                    f(place)?;
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    fn walk_step_from(&self, from: Place<'gc>, step: &Step, f: Visitor<'_, 'gc>) -> Walk {
        if step.predicates.is_empty() {
            return self.walk_axis(step.axis, &step.test, from, f);
        }
        self.sift(
            &step.predicates,
            step.while_walking,
            |f| self.walk_axis(step.axis, &step.test, from, f),
            f,
        )
    }

    /// `f` of each node of `walk` that `predicates` let through, the first
    /// `while_walking` of which need not know how many there are.
    fn sift(
        &self,
        predicates: &[Predicate],
        while_walking: usize,
        walk: impl FnOnce(Visitor<'_, 'gc>) -> Walk,
        f: Visitor<'_, 'gc>,
    ) -> Walk {
        let (walking, rest) = predicates.split_at(while_walking);
        // How many nodes each was asked about.
        let mut positions = SmallVec::<[usize; 2]>::from_elem(0, walking.len());
        let mut left = Vec::new();
        // Whether no node after can be let through.
        let mut over = false;
        let walked = walk(&mut |place| {
            for (predicate, position) in walking.iter().zip(&mut positions) {
                *position = position.saturating_add(1);
                let context = Context {
                    place,
                    position: *position,
                    size: 0,
                };
                if let PredicateTest::At(at) = predicate.test
                    && self.early
                {
                    // Neither before nor there: past it, or it is no
                    // position (1.5, a NaN).
                    let position = count(*position);
                    over |= position.partial_cmp(&at) != Some(Ordering::Less);
                    if position != at {
                        return if over { Err(Stop::Enough) } else { Ok(()) };
                    }
                } else if !self.lets_through(predicate, context)? {
                    // None after the one a number let through.
                    return if over { Err(Stop::Enough) } else { Ok(()) };
                }
            }
            if rest.is_empty() {
                let given = f(place);
                if given.is_err() {
                    // What it stops for isn't what this does.
                    over = false;
                    return given;
                }
            } else {
                left.push(place);
            }
            if over { Err(Stop::Enough) } else { Ok(()) }
        });
        if !over {
            walked?;
        }
        for predicate in rest {
            left = self.keep(predicate, left)?;
        }
        feed(left, f)
    }

    /// Those of `places` that `predicate` lets through.
    fn keep(
        &self,
        predicate: &Predicate,
        places: Vec<Place<'gc>>,
    ) -> Result<Vec<Place<'gc>>, Failure> {
        let size = places.len();
        let mut kept = Vec::new();
        for (place, position) in places.into_iter().zip(1..) {
            let context = Context {
                place,
                position,
                size,
            };
            if self.lets_through(predicate, context)? {
                kept.push(place);
            }
        }
        Ok(kept)
    }

    fn lets_through(&self, predicate: &Predicate, at: Context<'gc>) -> Result<bool, Failure> {
        match predicate.test {
            PredicateTest::At(position) => Ok(count(at.position) == position),
            PredicateTest::Position => Ok(count(at.position) == self.number(predicate.expr, at)?),
            PredicateTest::Truth => self.boolean(predicate.expr, at),
        }
    }

    /// Counts a node walked to.
    fn walked(&self) -> Walk {
        if !cfg!(debug_assertions) {
            return Ok(());
        }
        if !self.thorough {
            // A count for tests: wrapping would only miscount.
            NODES_WALKED.set(NODES_WALKED.get().wrapping_add(1));
            return Ok(());
        }
        match self.budget.get().checked_sub(1) {
            Some(budget) => {
                self.budget.set(budget);
                Ok(())
            }
            None => Err(Stop::Failed(Failure::TooLong)),
        }
    }

    /// `f` of each node on `axis` of `from` that `test` is true of, the
    /// nearest first (Blink's `Step::NodesInAxis`).
    fn walk_axis(
        &self,
        axis: Axis,
        test: &NodeTest,
        from: Place<'gc>,
        f: Visitor<'_, 'gc>,
    ) -> Walk {
        let cx = self.cx;
        let mut visit = |place: Place<'gc>| -> Walk {
            self.walked()?;
            if self.matches(axis, test, place) {
                f(place)?;
            }
            Ok(())
        };
        // An attribute has a parent, but isn't its child: nothing is in it
        // or beside it.
        let node = from.attribute.is_none().then_some(from.node);
        let parent = match from.attribute {
            None => cx.parent(from.node),
            Some(_) => Some(from.node),
        };
        match axis {
            Axis::SelfAxis => visit(from),
            Axis::Child => {
                let mut at = node.and_then(|node| cx.first_child(node));
                while let Some(child) = at {
                    visit(Place::of(child))?;
                    at = cx.next_sibling(child);
                }
                Ok(())
            }
            Axis::Descendant | Axis::DescendantOrSelf => {
                if axis == Axis::DescendantOrSelf {
                    visit(from)?;
                }
                if let Some(root) = node {
                    let mut at = cx.following_within(root, root);
                    while let Some(node) = at {
                        visit(Place::of(node))?;
                        at = cx.following_within(node, root);
                    }
                }
                Ok(())
            }
            Axis::Attribute => {
                if let Some(element) = node
                    && cx.kind(element) == NodeKind::Element
                {
                    for index in 0..cx.attribute_count(element) {
                        visit(Place {
                            node: element,
                            attribute: Some(index),
                        })?;
                    }
                }
                Ok(())
            }
            Axis::Parent => parent.map_or(Ok(()), |parent| visit(Place::of(parent))),
            Axis::Ancestor | Axis::AncestorOrSelf => {
                if axis == Axis::AncestorOrSelf {
                    visit(from)?;
                }
                let mut at = parent;
                while let Some(ancestor) = at {
                    visit(Place::of(ancestor))?;
                    at = cx.parent(ancestor);
                }
                Ok(())
            }
            Axis::FollowingSibling => {
                let mut at = node.and_then(|node| cx.next_sibling(node));
                while let Some(sibling) = at {
                    visit(Place::of(sibling))?;
                    at = cx.next_sibling(sibling);
                }
                Ok(())
            }
            Axis::PrecedingSibling => {
                let mut at = node.and_then(|node| cx.previous_sibling(node));
                while let Some(sibling) = at {
                    visit(Place::of(sibling))?;
                    at = cx.previous_sibling(sibling);
                }
                Ok(())
            }
            Axis::Following => {
                // What is in an attribute's element is after the attribute.
                let mut at = match node {
                    Some(node) => self.after(node),
                    None => cx.first_child(from.node).or_else(|| self.after(from.node)),
                };
                while let Some(node) = at {
                    visit(Place::of(node))?;
                    at = cx.first_child(node).or_else(|| self.after(node));
                }
                Ok(())
            }
            Axis::Preceding => {
                let mut at = from.node;
                // An ancestor isn't before it.
                let mut ancestor = cx.parent(at);
                while let Some(before) = self.before(at) {
                    at = before;
                    if ancestor.is_some_and(|ancestor| Gc::ptr_eq(ancestor, at)) {
                        ancestor = cx.parent(at);
                    } else {
                        visit(Place::of(at))?;
                    }
                }
                Ok(())
            }
            // No namespace is a node here, as in Blink and WebKit.
            Axis::Namespace => Ok(()),
        }
    }

    /// The node after `node` in tree order that isn't in it.
    fn after(&self, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        let mut at = node;
        loop {
            if let Some(sibling) = self.cx.next_sibling(at) {
                return Some(sibling);
            }
            at = self.cx.parent(at)?;
        }
    }

    /// The node before `node` in tree order.
    fn before(&self, node: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        let Some(mut at) = self.cx.previous_sibling(node) else {
            return self.cx.parent(node);
        };
        while let Some(last) = self.cx.last_child(at) {
            at = last;
        }
        Some(at)
    }

    /// Whether `test` is true of a node found on `axis` (Blink's
    /// `NodeMatchesBasicTest`).
    fn matches(&self, axis: Axis, test: &NodeTest, place: Place<'gc>) -> bool {
        let cx = self.cx;
        let is = |kind| place.attribute.is_none() && cx.kind(place.node) == kind;
        match test {
            NodeTest::Any => true,
            NodeTest::Text => is(NodeKind::Text),
            NodeTest::Comment => is(NodeKind::Comment),
            NodeTest::ProcessingInstruction(target) => {
                is(NodeKind::ProcessingInstruction)
                    && target.as_deref().is_none_or(|target| {
                        target.is_empty() || *target == *names::get(cx.node_name_id(place.node))
                    })
            }
            NodeTest::Principal => self.name_matches(
                axis,
                XPathName {
                    namespace: XPathNamespace::Unprefixed,
                    local: None,
                },
                place,
            ),
            NodeTest::Name(name) => self.name_matches(axis, self.names[*name], place),
        }
    }

    fn name_matches(&self, axis: Axis, test: XPathName, place: Place<'gc>) -> bool {
        let cx = self.cx;
        let is_attribute = axis == Axis::Attribute;
        let Some(name) = (match place.attribute {
            Some(index) if is_attribute => cx.attribute_name_at(place.node, index),
            // The other axes' names are elements'.
            Some(_) => None,
            None => cx.qualified_name(place.node),
        }) else {
            return false;
        };
        let name = name.ids();
        // A namespace's declaration is no attribute to XPath.
        if is_attribute && name.namespace == names::XMLNS_NAMESPACE {
            return false;
        }
        let Some(local) = test.local else {
            return match test.namespace {
                XPathNamespace::Unprefixed | XPathNamespace::Empty => true,
                XPathNamespace::Is(namespace) => name.namespace == namespace,
            };
        };
        if !self.html {
            return name.local == local.name
                && match test.namespace {
                    XPathNamespace::Unprefixed => name.namespace == names::NONE,
                    XPathNamespace::Empty => false,
                    XPathNamespace::Is(namespace) => name.namespace == namespace,
                };
        }
        // HTML's rules, which let `//div` find its elements though they are
        // in a namespace
        // (https://html.spec.whatwg.org/multipage/infrastructure.html#interactions-with-xpath-and-xslt).
        if is_attribute {
            return match test.namespace {
                // An HTML element's attributes are looked for in lowercase,
                // as `getAttribute()` does.
                XPathNamespace::Unprefixed => {
                    let of_html = cx
                        .qualified_name(place.node)
                        .is_some_and(|element| element.namespace() == names::HTML_NAMESPACE);
                    name.namespace == names::NONE
                        && name.local == if of_html { local.lower } else { local.name }
                }
                XPathNamespace::Empty => false,
                XPathNamespace::Is(namespace) => {
                    name.namespace == namespace && name.local == local.name
                }
            };
        }
        if name.namespace != names::HTML_NAMESPACE {
            return test.namespace == XPathNamespace::Is(name.namespace)
                && name.local == local.name;
        }
        matches!(
            test.namespace,
            XPathNamespace::Unprefixed | XPathNamespace::Is(names::HTML_NAMESPACE)
        ) && (name.local == local.lower
            // An element whose own name isn't lowercase (`createElementNS`).
            || (names::lower_hash(name.local) == names::lower_hash(local.lower)
                && names::get(name.local).eq_ignore_ascii_case(&names::get(local.lower))))
    }

    /// `set`'s nodes in document order (Blink's `NodeSet::Sort`): theirs and
    /// their ancestors' tree walked, not the whole one.
    fn sorted(&self, set: NodeSet<'gc>) -> Vec<Place<'gc>> {
        /// A node that is in the set, or has one in it.
        struct Branch<'gc> {
            node: NodeRef<'gc>,
            /// Whether the node itself is in the set.
            wanted: bool,
            attributes: SmallVec<[usize; 1]>,
            children: SmallVec<[usize; 2]>,
        }

        let mut places = set.places;
        if places.len() < 2 || set.order == Order::Document {
            return places;
        }
        if set.order == Order::Reverse {
            places.reverse();
            return places;
        }
        let cx = self.cx;
        let mut branches: Vec<Branch<'gc>> = Vec::new();
        let mut numbers: FxHashMap<usize, usize> = FxHashMap::default();
        // The trees' tops, in the order they are met: nodes of two trees
        // (`id()` of a node in none) have no order.
        let mut tops = Vec::new();
        for place in &places {
            let mut node = place.node;
            // The branch below, to be put in its parent.
            let mut below = None;
            let mut own = None;
            loop {
                let known = numbers.get(&address(node)).copied();
                let number = known.unwrap_or(branches.len());
                if known.is_none() {
                    numbers.insert(address(node), number);
                    branches.push(Branch {
                        node,
                        wanted: false,
                        attributes: SmallVec::new(),
                        children: SmallVec::new(),
                    });
                }
                branches[number].children.extend(below);
                own.get_or_insert(number);
                if known.is_some() {
                    break;
                }
                below = Some(number);
                match cx.parent(node) {
                    Some(parent) => node = parent,
                    None => {
                        tops.push(number);
                        break;
                    }
                }
            }
            let own = &mut branches[own.expect("the loop ran once")];
            match place.attribute {
                Some(index) => own.attributes.push(index),
                None => own.wanted = true,
            }
        }
        places.clear();
        tops.reverse();
        let mut stack = tops;
        while let Some(number) = stack.pop() {
            let branch = &mut branches[number];
            let node = branch.node;
            if branch.wanted {
                places.push(Place::of(node));
            }
            branch.attributes.sort_unstable();
            places.extend(branch.attributes.iter().map(|&index| Place {
                node,
                attribute: Some(index),
            }));
            let mut missing = branch.children.len();
            if missing < 2 {
                stack.extend(branch.children.iter());
                continue;
            }
            // The last first, so that the first is taken first.
            let mut at = cx.last_child(node);
            while let Some(child) = at
                && missing > 0
            {
                if let Some(&number) = numbers.get(&address(child)) {
                    stack.push(number);
                    missing = missing.saturating_sub(1);
                }
                at = cx.previous_sibling(child);
            }
        }
        places
    }

    /// The string a node is (XPath's string-value; Blink's `StringValue`).
    fn string_value(&self, place: Place<'gc>) -> Text<'static> {
        let cx = self.cx;
        let node = place.node;
        if let Some(index) = place.attribute {
            return cx
                .attribute_value_at(node, index)
                .map_or(Text::EMPTY, |value| Text::Dom(value.to_owned()));
        }
        match cx.kind(node) {
            NodeKind::Attr => Text::Dom(cx.attr_value_string(node)),
            NodeKind::Text | NodeKind::Comment | NodeKind::ProcessingInstruction => {
                cx.data(node).map_or(Text::EMPTY, Text::Dom)
            }
            NodeKind::DocumentType => Text::EMPTY,
            NodeKind::Element | NodeKind::Document | NodeKind::DocumentFragment => {
                self.descendant_text(node)
            }
        }
    }

    /// The text in `root`, one text's as it is: most elements that are
    /// asked have one.
    fn descendant_text(&self, root: NodeRef<'gc>) -> Text<'static> {
        let cx = self.cx;
        let mut first: Option<DomString> = None;
        let mut joined = String::new();
        let mut at = cx.following_within(root, root);
        while let Some(node) = at {
            if cx.kind(node) == NodeKind::Text
                && let Some(data) = cx.text_data(node)
            {
                match &first {
                    None => first = Some(data.to_owned()),
                    Some(first) => {
                        if joined.is_empty() {
                            joined.push_str(&first.to_str());
                        }
                        joined.push_str(&data.borrow().to_str());
                    }
                }
            }
            at = cx.following_within(node, root);
        }
        if joined.is_empty() {
            return first.map_or(Text::EMPTY, Text::Dom);
        }
        Text::Str(Cow::Owned(joined))
    }

    /// Comparisons in a row: the first's answer is what the second compares.
    fn compare_all(
        &self,
        first: ExprId,
        rest: &[(Comparison, ExprId)],
        at: Context<'gc>,
    ) -> Result<bool, Failure> {
        let mut answer: Option<bool> = None;
        for &(comparison, right) in rest {
            answer = Some(match answer {
                None => self.compare(comparison, first, right, at)?,
                Some(left) => match self.expression.type_of(right) {
                    Type::Number | Type::String if !is_equality(comparison) => {
                        comparison.of(f64::from(u8::from(left)), self.number(right, at)?)
                    }
                    _ => comparison.of(
                        f64::from(u8::from(left)),
                        f64::from(u8::from(self.boolean(right, at)?)),
                    ),
                },
            });
        }
        Ok(answer.unwrap_or(false))
    }

    /// XPath's comparison of two values (Blink's `EqTestOp::Compare`).
    fn compare(
        &self,
        comparison: Comparison,
        left: ExprId,
        right: ExprId,
        at: Context<'gc>,
    ) -> Result<bool, Failure> {
        let types = (
            self.expression.type_of(left),
            self.expression.type_of(right),
        );
        match types {
            (Type::Nodes, Type::Nodes) => self.compare_nodes(comparison, left, right, at),
            (Type::Nodes, _) => self.compare_nodes_with(comparison, left, right, at),
            (_, Type::Nodes) => self.compare_nodes_with(comparison.swapped(), right, left, at),
            (Type::Boolean, _) | (_, Type::Boolean) if is_equality(comparison) => Ok(comparison
                .of(
                    f64::from(u8::from(self.boolean(left, at)?)),
                    f64::from(u8::from(self.boolean(right, at)?)),
                )),
            (Type::String, Type::String) if is_equality(comparison) => {
                let equal = *self.string(left, at)? == *self.string(right, at)?;
                Ok(equal == (comparison == Comparison::Equal))
            }
            _ => Ok(comparison.of(self.number(left, at)?, self.number(right, at)?)),
        }
    }

    /// Whether any of `nodes` compares so with `other`, which isn't nodes.
    fn compare_nodes_with(
        &self,
        comparison: Comparison,
        nodes: ExprId,
        other: ExprId,
        at: Context<'gc>,
    ) -> Result<bool, Failure> {
        match self.expression.type_of(other) {
            // Whether there are any is what is compared.
            Type::Boolean => {
                let other = self.boolean(other, at)?;
                let any = self.any_node(nodes, at)?;
                Ok(comparison.of(f64::from(u8::from(any)), f64::from(u8::from(other))))
            }
            Type::String if is_equality(comparison) => {
                let other = self.string(other, at)?;
                let equal = comparison == Comparison::Equal;
                self.any_string(nodes, at, &mut |text| (*text == *other) == equal)
            }
            _ => {
                let other = self.number(other, at)?;
                self.any_string(nodes, at, &mut |text| {
                    comparison.of(xpath::number_from_str(text), other)
                })
            }
        }
    }

    /// Whether `test` is true of any of `nodes`' strings.
    fn any_string(
        &self,
        nodes: ExprId,
        at: Context<'gc>,
        test: &mut dyn FnMut(&str) -> bool,
    ) -> Result<bool, Failure> {
        let mut any = false;
        ended(self.visit(nodes, at, &mut |place| {
            if test(&self.string_value(place)) {
                any = true;
                return self.enough();
            }
            Ok(())
        }))?;
        Ok(any)
    }

    /// Whether any of `left` compares so with any of `right`. Blink compares
    /// each with each; the answer is known from less.
    fn compare_nodes(
        &self,
        comparison: Comparison,
        left: ExprId,
        right: ExprId,
        at: Context<'gc>,
    ) -> Result<bool, Failure> {
        if self.thorough {
            let right = self.nodes(right, at)?;
            return self.any_string(left, at, &mut |left| {
                right.places.iter().any(|&right| {
                    let right = self.string_value(right);
                    match comparison {
                        Comparison::Equal => *left == *right,
                        Comparison::NotEqual => *left != *right,
                        _ => comparison
                            .of(xpath::number_from_str(left), xpath::number_from_str(&right)),
                    }
                })
            });
        }
        match comparison {
            Comparison::Equal => {
                let mut strings: FxHashSet<Box<str>> = FxHashSet::default();
                self.any_string(left, at, &mut |text| {
                    if !strings.contains(text) {
                        strings.insert(text.into());
                    }
                    false
                })?;
                if strings.is_empty() {
                    self.check(right, at)?;
                    return Ok(false);
                }
                self.any_string(right, at, &mut |text| strings.contains(text))
            }
            // Two different strings on one side: any on the other differs
            // from one of them.
            Comparison::NotEqual => {
                let mut one: Option<Box<str>> = None;
                let two = self.any_string(left, at, &mut |text| match &one {
                    None => {
                        one = Some(text.into());
                        false
                    }
                    Some(one) => **one != *text,
                })?;
                let Some(one) = one else {
                    self.check(right, at)?;
                    return Ok(false);
                };
                self.any_string(right, at, &mut |text| two || *one != *text)
            }
            // The least of one side with the greatest of the other.
            _ => {
                let less = matches!(comparison, Comparison::Less | Comparison::LessOrEqual);
                let mut extreme: Option<f64> = None;
                self.any_string(left, at, &mut |text| {
                    let number = xpath::number_from_str(text);
                    if !number.is_nan() {
                        extreme = Some(match extreme {
                            None => number,
                            Some(extreme) if less => extreme.min(number),
                            Some(extreme) => extreme.max(number),
                        });
                    }
                    false
                })?;
                let Some(extreme) = extreme else {
                    self.check(right, at)?;
                    return Ok(false);
                };
                self.any_string(right, at, &mut |text| {
                    comparison.of(extreme, xpath::number_from_str(text))
                })
            }
        }
    }

    /// `id()`: the elements its argument names, in the context node's tree
    /// (a detached node's is its document's).
    fn by_id(&self, argument: ExprId, at: Context<'gc>) -> Result<Vec<Place<'gc>>, Failure> {
        let cx = self.cx;
        let root = cx.root_node(at.place.node, false);
        let scope = if cx.is_shadow_root(root) {
            root
        } else {
            cx.document_of(at.place.node)
        };
        let mut seen = FxHashSet::default();
        let mut found = Vec::new();
        let mut find = |ids: &str| {
            for id in ids.split(xpath::is_space) {
                if let Some(element) = cx.element_by_id(scope, id)
                    && seen.insert(address(element))
                {
                    found.push(Place::of(element));
                }
            }
        };
        if self.expression.type_of(argument) == Type::Nodes {
            ended(self.visit(argument, at, &mut |place| {
                find(&self.string_value(place));
                Ok(())
            }))?;
        } else {
            find(&self.string(argument, at)?);
        }
        Ok(found)
    }

    fn call_boolean(&self, id: ExprId, at: Context<'gc>) -> Result<bool, Failure> {
        let Expr::Call(function, arguments) = self.expression.get(id) else {
            unreachable!("every other boolean is an operator");
        };
        match (function, &arguments[..]) {
            (Function::True, _) => Ok(true),
            (Function::Boolean, &[argument]) => self.boolean(argument, at),
            (Function::Not, &[argument]) => Ok(!self.boolean(argument, at)?),
            (Function::Contains, &[text, part]) => {
                let text = self.string(text, at)?;
                Ok(text.contains(&*self.string(part, at)?))
            }
            (Function::StartsWith, &[text, start]) => {
                let text = self.string(text, at)?;
                Ok(text.starts_with(&*self.string(start, at)?))
            }
            (Function::Lang, &[language]) => {
                let language = self.string(language, at)?;
                Ok(self
                    .language(at.place)
                    .is_some_and(|value| xpath::is_language(&value, &language)))
            }
            // `false()`.
            _ => Ok(false),
        }
    }

    /// The `xml:lang` nearest `place`. An attribute's isn't its element's,
    /// as in Blink.
    fn language(&self, place: Place<'gc>) -> Option<Text<'static>> {
        let mut at = place.attribute.is_none().then_some(place.node);
        while let Some(node) = at {
            if self.cx.kind(node) == NodeKind::Element
                && let Some(value) = self.cx.attribute_value_ns(
                    node,
                    Some(&names::get(names::XML_NAMESPACE)),
                    "lang",
                )
            {
                return Some(Text::Dom(value.to_owned()));
            }
            at = self.cx.parent(node);
        }
        None
    }

    fn call_number(&self, id: ExprId, at: Context<'gc>) -> Result<f64, Failure> {
        let Expr::Call(function, arguments) = self.expression.get(id) else {
            unreachable!("every other number is an operator or itself");
        };
        match (function, &arguments[..]) {
            (Function::Ceiling, &[argument]) => Ok(self.number(argument, at)?.ceil()),
            (Function::Floor, &[argument]) => Ok(self.number(argument, at)?.floor()),
            (Function::Round, &[argument]) => Ok(xpath::round(self.number(argument, at)?)),
            (Function::Number, &[argument]) => self.number(argument, at),
            (Function::Number, _) => Ok(xpath::number_from_str(&self.string_value(at.place))),
            (Function::Position, _) => Ok(count(at.position)),
            (Function::Last, _) => Ok(count(at.size)),
            (Function::StringLength, arguments) => {
                Ok(count(match self.string_or_context(arguments, at)? {
                    Text::Dom(string) => string.utf16_len(),
                    text => text.encode_utf16().count(),
                }))
            }
            (Function::Count, &[argument]) => {
                let mut nodes = 0usize;
                ended(self.visit(argument, at, &mut |_| {
                    nodes = nodes.saturating_add(1);
                    Ok(())
                }))?;
                Ok(count(nodes))
            }
            (Function::Sum, &[argument]) if self.expression.type_of(argument) == Type::Nodes => {
                // In document order, which a rounded sum depends on.
                let mut sum = 0.0;
                ended(self.visit_in_order(argument, at, &mut |place| {
                    sum += xpath::number_from_str(&self.string_value(place));
                    Ok(())
                }))?;
                Ok(sum)
            }
            // `sum()` of what isn't nodes, as in Blink.
            (_, arguments) => {
                for &argument in arguments {
                    self.check(argument, at)?;
                }
                Ok(0.0)
            }
        }
    }

    fn call_string(&self, id: ExprId, at: Context<'gc>) -> Result<Text<'a>, Failure> {
        let expression = self.expression;
        let Expr::Call(function, arguments) = expression.get(id) else {
            unreachable!("every other string is itself");
        };
        let owned = |text: String| Text::Str(Cow::Owned(text));
        Ok(match (function, &arguments[..]) {
            (Function::String, arguments) => self.string_or_context(arguments, at)?,
            (Function::NormalizeSpace, arguments) => owned(xpath::normalize_space(
                &self.string_or_context(arguments, at)?,
            )),
            (Function::Concat, arguments) => {
                let mut joined = String::new();
                for &argument in arguments {
                    joined.push_str(&self.string(argument, at)?);
                }
                owned(joined)
            }
            (Function::Substring, &[text, start, ref length @ ..]) => {
                let text = self.string(text, at)?;
                let start = self.number(start, at)?;
                let length = match length.first() {
                    Some(&length) => self.number(length, at)?,
                    None => f64::INFINITY,
                };
                owned(xpath::substring(&text, start, length).to_owned())
            }
            (Function::SubstringBefore, &[text, separator]) => {
                let text = self.string(text, at)?;
                let separator = self.string(separator, at)?;
                owned(xpath::substring_before(&text, &separator).to_owned())
            }
            (Function::SubstringAfter, &[text, separator]) => {
                let text = self.string(text, at)?;
                let separator = self.string(separator, at)?;
                owned(xpath::substring_after(&text, &separator).to_owned())
            }
            (Function::Translate, &[text, from, to]) => {
                let text = self.string(text, at)?;
                let from = self.string(from, at)?;
                owned(xpath::translate(&text, &from, &self.string(to, at)?))
            }
            (function, arguments) => {
                let place = match arguments {
                    [] => Some(at.place),
                    &[argument] if expression.type_of(argument) == Type::Nodes => {
                        self.first(argument, at)?
                    }
                    arguments => {
                        for &argument in arguments {
                            self.check(argument, at)?;
                        }
                        None
                    }
                };
                place.map_or(Text::EMPTY, |place| self.name_of(*function, place))
            }
        })
    }

    /// The function's one argument as a string, the context node's without
    /// one.
    fn string_or_context(
        &self,
        arguments: &[ExprId],
        at: Context<'gc>,
    ) -> Result<Text<'a>, Failure> {
        match arguments.first() {
            Some(&argument) => self.string(argument, at),
            None => Ok(self.string_value(at.place)),
        }
    }

    /// `name()`, `local-name()` or `namespace-uri()` of a node: text without
    /// a name has empty ones.
    fn name_of(&self, function: Function, place: Place<'gc>) -> Text<'static> {
        let cx = self.cx;
        let node = place.node;
        let name = match (place.attribute, cx.kind(node)) {
            (Some(index), _) => cx.attribute_name_at(node, index).map(|name| name.ids()),
            (None, NodeKind::Element) => cx.element_name(node),
            (None, NodeKind::Attr) => Some(cx.attr_name(node)),
            (None, NodeKind::ProcessingInstruction) if function != Function::NamespaceUri => {
                return Text::Name(names::get(cx.node_name_id(node)));
            }
            _ => None,
        };
        let Some(name) = name else {
            return Text::EMPTY;
        };
        Text::Name(names::get(match function {
            Function::LocalName => name.local,
            Function::NamespaceUri => name.namespace,
            _ => names::qualified_name(name.prefix, name.local),
        }))
    }
}

/// `f` of each of `places`.
fn feed<'gc>(places: Vec<Place<'gc>>, f: Visitor<'_, 'gc>) -> Walk {
    for place in places {
        f(place)?;
    }
    Ok(())
}

fn is_equality(comparison: Comparison) -> bool {
    matches!(comparison, Comparison::Equal | Comparison::NotEqual)
}

/// A count of nodes or characters as XPath's number: exact below 2^53, which
/// no list in memory is as long as.
fn count(count: usize) -> f64 {
    count as f64
}
