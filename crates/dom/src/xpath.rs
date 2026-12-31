//! The XPath API's objects (DOM's XPath section; Blink's `XPathEvaluator`,
//! `XPathExpression` and `XPathResult`): what each keeps. Evaluating an
//! expression is `dom_api`'s.

use std::cell::Cell;

use elise::{External, Gc, GcObject, HeapVector, JsEdge, LocalExternal, Member};

use crate::{Cx, DomString, NameId, Node, NodeRef, sites};

/// A parsed expression whose names are the DOM's, so that one is tested for
/// by comparing numbers.
#[derive(Debug)]
pub struct BoundXPath {
    pub expression: xpath::Expression,
    /// `Expression::names`, at the same places.
    pub names: Vec<XPathName>,
    /// The expression as written, which debug builds evaluate too and
    /// compare with (none in release builds).
    pub as_written: Option<xpath::Expression>,
}

/// A name test's name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XPathName {
    pub namespace: XPathNamespace,
    /// None for `*` (`prefix:*`).
    pub local: Option<XPathLocalName>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XPathLocalName {
    pub name: NameId,
    /// It in ASCII lowercase: what matches in HTML.
    pub lower: NameId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XPathNamespace {
    /// The name has no prefix.
    Unprefixed,
    /// Its prefix's is the empty string, which nothing is in.
    Empty,
    Is(NameId),
}

/// `XPathEvaluator` (stateless).
#[derive(GcObject)]
pub struct XPathEvaluator {
    wrapper: JsEdge,
}

/// `XPathExpression`: any document's nodes can be its context.
#[derive(GcObject)]
pub struct XPathExpression {
    bound: External<BoundXPath>,
    wrapper: JsEdge,
}

/// `XPathResult`: a value that never changes, and how far script iterated.
#[derive(GcObject)]
pub struct XPathResult {
    /// `resultType`: which of the fields below is its value.
    result_type: Cell<u16>,
    /// Its number; a boolean's is 0 or 1.
    number: Cell<f64>,
    string: LocalExternal<Option<DomString>>,
    /// Its nodes, which it keeps whatever becomes of the tree; none if there
    /// are none.
    nodes: Member<HeapVector<Node>>,
    /// The place of the node `iterateNext()` gives.
    next: Cell<usize>,
    /// The document whose next change ends it, and the count of its changes
    /// when this was made: none if it isn't an iterator.
    document: Member<Node>,
    document_version: Cell<u64>,
    wrapper: JsEdge,
}

/// What an `XPathResult` is made of.
pub enum XPathValue<'a, 'gc> {
    Number(f64),
    String(DomString),
    Boolean(bool),
    Nodes(&'a [NodeRef<'gc>]),
}

impl<'gc> Cx<'_, 'gc> {
    pub fn create_xpath_evaluator(&self) -> Gc<'gc, XPathEvaluator> {
        self.gc
            .alloc_in(&sites::OTHER, XPathEvaluatorInit { wrapper: () })
    }

    pub fn create_xpath_expression(&self, bound: BoundXPath) -> Gc<'gc, XPathExpression> {
        self.gc.alloc_in(
            &sites::OTHER,
            XPathExpressionInit {
                bound: External::new(bound),
                wrapper: (),
            },
        )
    }

    pub fn xpath_expression(&self, expression: Gc<'gc, XPathExpression>) -> &'gc BoundXPath {
        &expression.into_ref().bound
    }

    /// A result; `iterated`, if it is an iterator, the document its nodes
    /// are of.
    pub fn create_xpath_result(
        &self,
        result_type: u16,
        value: XPathValue<'_, 'gc>,
        iterated: Option<NodeRef<'gc>>,
    ) -> Gc<'gc, XPathResult> {
        if iterated.is_some() {
            self.changes.xpath_iterated.set(true);
        }
        let mut number = 0.0;
        let mut string = None;
        let mut nodes = None;
        match value {
            XPathValue::Number(value) => number = value,
            XPathValue::Boolean(value) => number = f64::from(u8::from(value)),
            XPathValue::String(value) => string = Some(value),
            XPathValue::Nodes([]) => {}
            XPathValue::Nodes(list) => {
                let vector = HeapVector::new(self.gc, list.len());
                for &node in list {
                    vector.push(self.gc, node);
                }
                nodes = Some(vector);
            }
        }
        self.gc.alloc_in(
            &sites::OTHER,
            XPathResultInit {
                result_type: Cell::new(result_type),
                number: Cell::new(number),
                string: LocalExternal::new(string),
                nodes,
                next: Cell::new(0),
                document: iterated,
                document_version: Cell::new(
                    iterated.map_or(0, |document| self.document_version(document)),
                ),
                wrapper: (),
            },
        )
    }

    /// `resultType`.
    pub fn xpath_result_type(&self, result: Gc<'gc, XPathResult>) -> u16 {
        result.result_type.get()
    }

    /// Its number, 0 or 1 if it is a boolean.
    pub fn xpath_result_number(&self, result: Gc<'gc, XPathResult>) -> f64 {
        result.number.get()
    }

    /// Its string, if it is one.
    pub fn xpath_result_string(&self, result: Gc<'gc, XPathResult>) -> Option<DomString> {
        result.string.get().clone()
    }

    /// How many nodes it has.
    pub fn xpath_result_length(&self, result: Gc<'gc, XPathResult>) -> usize {
        result.nodes.get(self.gc).map_or(0, |nodes| nodes.len())
    }

    pub fn xpath_result_node(
        &self,
        result: Gc<'gc, XPathResult>,
        index: usize,
    ) -> Option<NodeRef<'gc>> {
        result.nodes.get(self.gc)?.get(self.gc, index)
    }

    /// The node `iterateNext()` gives, passed over.
    pub fn next_xpath_result_node(&self, result: Gc<'gc, XPathResult>) -> Option<NodeRef<'gc>> {
        let index = result.next.get();
        let node = self.xpath_result_node(result, index)?;
        result.next.set(index.saturating_add(1));
        Some(node)
    }

    /// Whether it is an iterator whose document changed since it was made:
    /// the children, attributes or data of any of its nodes, in its tree or
    /// not (Blink's `Document::DomTreeVersion`). What CSSOM writes into an
    /// element's `style` isn't one, as in Blink.
    pub fn xpath_result_is_stale(&self, result: Gc<'gc, XPathResult>) -> bool {
        result.document.get(self.gc).is_some_and(|document| {
            self.document_version(document) != result.document_version.get()
        })
    }

    fn document_version(&self, document: NodeRef<'gc>) -> u64 {
        self.document_data(document)
            .map_or(0, |data| data.version.get())
    }

    /// The children, attributes or data of `node` changed: its document's
    /// count, which only an iterator reads, and is counted from the first
    /// one on.
    #[inline]
    pub(crate) fn document_changed(&self, node: NodeRef<'gc>) {
        if self.changes.xpath_iterated.get() {
            self.count_document_change(node);
        }
    }

    #[cold]
    fn count_document_change(&self, node: NodeRef<'gc>) {
        if let Some(data) = self.document_data(self.document_of(node)) {
            data.version.set(data.version.get().wrapping_add(1));
        }
    }

    pub(crate) fn xpath_evaluator_wrapper_edge(
        &self,
        evaluator: Gc<'gc, XPathEvaluator>,
    ) -> &'gc JsEdge {
        &evaluator.into_ref().wrapper
    }

    pub(crate) fn xpath_expression_wrapper_edge(
        &self,
        expression: Gc<'gc, XPathExpression>,
    ) -> &'gc JsEdge {
        &expression.into_ref().wrapper
    }

    pub(crate) fn xpath_result_wrapper_edge(&self, result: Gc<'gc, XPathResult>) -> &'gc JsEdge {
        &result.into_ref().wrapper
    }
}
