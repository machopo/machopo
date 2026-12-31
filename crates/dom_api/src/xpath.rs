//! DOM's XPath API (<https://dom.spec.whatwg.org/#xpath>, which has only the
//! interfaces; the rest is what browsers do; Blink's `XPathEvaluator`,
//! `XPathExpression` and `XPathResult`).
//!
//! An expression is parsed whole, then its prefixes are looked up, one by
//! one in the order of its text, out of any operation: the resolver is
//! script. One without prefixes, which is nearly every one, takes a single
//! operation.

use dom::{
    BoundXPath, Cx, NodeKind, NodeRef, NodeRoot, XPathEvaluator, XPathExpression, XPathLocalName,
    XPathName, XPathNamespace, XPathResult, XPathValue, names,
};
use elise::{Gc, Persistent};
use xpath::{Expression, NameTest};

use crate::typed::{Callback, DomStr, ScriptHost};
use crate::{ApiCx, ApiError, DomException, ExceptionName};

mod evaluate;

pub use evaluate::xpath_nodes_walked_for_testing;
use evaluate::{Evaluator, Failure, Place, Value, Wanted};

/// `XPathResult`'s constants, but for `ANY_TYPE`, 0: the value's own type.
const NUMBER_TYPE: u16 = 1;
const STRING_TYPE: u16 = 2;
const BOOLEAN_TYPE: u16 = 3;
const UNORDERED_NODE_ITERATOR_TYPE: u16 = 4;
const ORDERED_NODE_ITERATOR_TYPE: u16 = 5;
const UNORDERED_NODE_SNAPSHOT_TYPE: u16 = 6;
const ORDERED_NODE_SNAPSHOT_TYPE: u16 = 7;
const ANY_UNORDERED_NODE_TYPE: u16 = 8;
const FIRST_ORDERED_NODE_TYPE: u16 = 9;

fn exception(name: ExceptionName, message: String) -> ApiError {
    ApiError::Dom(DomException { name, message })
}

// --- Parsing -----------------------------------------------------------------

fn parse(source: &str) -> Result<Expression, ApiError> {
    Expression::parse(source).map_err(|_| {
        exception(
            ExceptionName::Syntax,
            format!("The string '{source}' is not a valid XPath expression."),
        )
    })
}

fn unresolvable(source: &str) -> ApiError {
    exception(
        ExceptionName::Namespace,
        format!("The string '{source}' contains unresolvable namespaces."),
    )
}

/// `test` in the DOM's numbers, its prefix, if it has one, being
/// `namespace`'s.
fn bind_name(test: &NameTest, namespace: XPathNamespace) -> XPathName {
    XPathName {
        namespace,
        local: test.local.as_deref().map(|local| XPathLocalName {
            name: names::intern(local),
            lower: names::intern(&local.to_ascii_lowercase()),
        }),
    }
}

fn bind(source: &str, expression: Expression, names: Vec<XPathName>) -> BoundXPath {
    BoundXPath {
        expression,
        names,
        as_written: if cfg!(debug_assertions) {
            Expression::parse_unsimplified(source).ok()
        } else {
            None
        },
    }
}

/// `source` parsed in one operation: none if it has prefixes, which only
/// `parse_with` can look up.
fn parse_first(source: &str) -> Result<Option<BoundXPath>, ApiError> {
    let expression = parse(source)?;
    if expression.names().iter().any(|name| name.prefix.is_some()) {
        return Ok(None);
    }
    let names = expression
        .names()
        .iter()
        .map(|name| bind_name(name, XPathNamespace::Unprefixed))
        .collect();
    Ok(Some(bind(source, expression, names)))
}

/// `source` parsed, its prefixes looked up by `resolver`.
fn parse_with<H: ScriptHost>(
    host: &mut H,
    source: &str,
    resolver: Option<&Callback<H::Callback>>,
) -> Result<BoundXPath, ApiError> {
    let expression = parse(source)?;
    let mut names = Vec::with_capacity(expression.names().len());
    for name in expression.names() {
        let namespace = match &name.prefix {
            None => XPathNamespace::Unprefixed,
            Some(prefix) => {
                let namespace = resolver
                    .and_then(|resolver| host.lookup_namespace_uri(resolver, prefix))
                    .ok_or_else(|| unresolvable(source))?;
                if namespace.is_empty() {
                    XPathNamespace::Empty
                } else {
                    XPathNamespace::Is(names::intern(&namespace))
                }
            }
        };
        names.push(bind_name(name, namespace));
    }
    Ok(bind(source, expression, names))
}

// --- XPathEvaluator, and Document's `XPathEvaluatorBase` ---------------------

pub(crate) fn construct_xpath_evaluator<'gc>(
    cx: &ApiCx<'_, 'gc>,
) -> Result<Gc<'gc, XPathEvaluator>, ApiError> {
    Ok(cx.create_xpath_evaluator())
}

/// `createExpression(expression, resolver)` of either.
pub(crate) fn create_expression_first<'gc, T, C>(
    cx: &ApiCx<'_, 'gc>,
    _: T,
    expression: &str,
    _: Option<Callback<C>>,
) -> Result<Option<Gc<'gc, XPathExpression>>, ApiError> {
    Ok(parse_first(expression)?.map(|bound| cx.create_xpath_expression(bound)))
}

pub(crate) fn create_expression<H: ScriptHost, T>(
    host: &mut H,
    _: T,
    expression: String,
    resolver: Option<Callback<H::Callback>>,
) -> Result<Persistent<XPathExpression>, ApiError> {
    let bound = parse_with(host, &expression, resolver.as_ref())?;
    Ok(host.mutate(|cx| Persistent::new(cx.gc, cx.create_xpath_expression(bound))))
}

/// `createNSResolver(nodeResolver)`: the node itself, whose
/// `lookupNamespaceURI()` is the resolver's.
pub(crate) fn create_ns_resolver<'gc, T>(
    _: &ApiCx<'_, 'gc>,
    _: T,
    node: NodeRef<'gc>,
) -> Result<NodeRef<'gc>, ApiError> {
    Ok(node)
}

/// `evaluate(expression, contextNode, resolver, type, inResult)` of either.
pub(crate) fn evaluate_first<'gc, T, C>(
    cx: &ApiCx<'_, 'gc>,
    _: T,
    expression: &str,
    context: NodeRef<'gc>,
    _: Option<Callback<C>>,
    result_type: u16,
    _: (),
) -> Result<Option<Gc<'gc, XPathResult>>, ApiError> {
    check_context(cx, context)?;
    parse_first(expression)?
        .map(|bound| evaluate(cx, &bound, context, result_type))
        .transpose()
}

pub(crate) fn evaluate_with<H: ScriptHost, T>(
    host: &mut H,
    _: T,
    expression: String,
    context: NodeRoot,
    resolver: Option<Callback<H::Callback>>,
    result_type: u16,
    _: (),
) -> Result<Persistent<XPathResult>, ApiError> {
    let bound = parse_with(host, &expression, resolver.as_ref())?;
    host.mutate(|cx| {
        evaluate(cx, &bound, context.get(cx.gc), result_type)
            .map(|result| Persistent::new(cx.gc, result))
    })
}

// --- XPathExpression ---------------------------------------------------------

/// `evaluate(contextNode, type, inResult)`.
pub(crate) fn evaluate_expression<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, XPathExpression>,
    context: NodeRef<'gc>,
    result_type: u16,
    _: (),
) -> Result<Gc<'gc, XPathResult>, ApiError> {
    check_context(cx, context)?;
    evaluate(cx, cx.xpath_expression(this), context, result_type)
}

/// Whether `context` is one of XPath's nodes (Blink's `IsValidContextNode`).
fn check_context<'gc>(cx: &Cx<'_, 'gc>, context: NodeRef<'gc>) -> Result<(), ApiError> {
    match cx.kind(context) {
        NodeKind::Attr
        | NodeKind::Comment
        | NodeKind::Document
        | NodeKind::Element
        | NodeKind::ProcessingInstruction
        | NodeKind::Text => Ok(()),
        NodeKind::DocumentFragment | NodeKind::DocumentType => Err(exception(
            ExceptionName::NotSupported,
            format!(
                "The node provided is '{}', which is not a valid context node type.",
                cx.node_name(context).to_str()
            ),
        )),
    }
}

fn evaluate<'gc>(
    cx: &ApiCx<'_, 'gc>,
    bound: &BoundXPath,
    context: NodeRef<'gc>,
    result_type: u16,
) -> Result<Gc<'gc, XPathResult>, ApiError> {
    let wanted = match result_type {
        NUMBER_TYPE => Wanted::Number,
        STRING_TYPE => Wanted::String,
        BOOLEAN_TYPE => Wanted::Boolean,
        ORDERED_NODE_ITERATOR_TYPE | ORDERED_NODE_SNAPSHOT_TYPE => Wanted::InOrder,
        ANY_UNORDERED_NODE_TYPE => Wanted::Any,
        FIRST_ORDERED_NODE_TYPE => Wanted::First,
        // A type there isn't is no error: the value stays what it is.
        _ => Wanted::Natural,
    };
    let (natural_type, value) = match evaluate_to(cx, bound, context, wanted)? {
        Value::Number(number) => (NUMBER_TYPE, XPathValue::Number(number)),
        Value::String(string) => (STRING_TYPE, XPathValue::String(string)),
        Value::Boolean(boolean) => (BOOLEAN_TYPE, XPathValue::Boolean(boolean)),
        Value::Nodes(places) => {
            let nodes: Vec<_> = places.into_iter().map(|place| place.node(cx)).collect();
            let result_type = match result_type {
                UNORDERED_NODE_ITERATOR_TYPE..=FIRST_ORDERED_NODE_TYPE => result_type,
                _ => UNORDERED_NODE_ITERATOR_TYPE,
            };
            let iterated = is_iterator(result_type).then(|| cx.document_of(context));
            return Ok(cx.create_xpath_result(result_type, XPathValue::Nodes(&nodes), iterated));
        }
    };
    if (UNORDERED_NODE_ITERATOR_TYPE..=FIRST_ORDERED_NODE_TYPE).contains(&result_type) {
        return Err(not_nodes());
    }
    Ok(cx.create_xpath_result(natural_type, value, None))
}

fn not_nodes() -> ApiError {
    ApiError::Type(
        "The result is not a node set, and therefore cannot be converted to the desired type."
            .to_owned(),
    )
}

/// What `bound` evaluates to, before it is a result.
fn evaluate_to<'gc>(
    cx: &Cx<'_, 'gc>,
    bound: &BoundXPath,
    context: NodeRef<'gc>,
    wanted: Wanted,
) -> Result<Value<'gc>, ApiError> {
    let place = Place::of_context(cx, context);
    let evaluated = Evaluator::new(cx, &bound.expression, &bound.names, place).evaluate(wanted);
    if cfg!(debug_assertions) {
        check_evaluated(cx, bound, place, wanted, &evaluated);
    }
    evaluated.map_err(|_| {
        exception(
            ExceptionName::Syntax,
            "Type conversion failed while evaluating the expression.".to_owned(),
        )
    })
}

/// A node an expression finds (`xpath_find_all`).
#[derive(Clone, Copy)]
pub struct XPathFound<'gc> {
    /// An attribute's element.
    pub node: NodeRef<'gc>,
    pub is_attribute: bool,
}

/// The nodes `source` finds from `context`, in document order: those of an
/// ordered snapshot that `document.evaluate()` makes with no resolver, for
/// what asks from outside of script (WebDriver, DevTools' search). It makes
/// no `Attr`.
pub fn xpath_find_all<'gc>(
    cx: &Cx<'_, 'gc>,
    context: NodeRef<'gc>,
    source: &str,
) -> Result<Vec<XPathFound<'gc>>, ApiError> {
    check_context(cx, context)?;
    let bound = parse_first(source)?.ok_or_else(|| unresolvable(source))?;
    let Value::Nodes(places) = evaluate_to(cx, &bound, context, Wanted::InOrder)? else {
        return Err(not_nodes());
    };
    let found = places.into_iter().map(|place| XPathFound {
        node: place.node,
        is_attribute: place.attribute.is_some(),
    });
    Ok(found.collect())
}

/// Debug builds' check that what makes evaluating fast changes nothing: the
/// expression as written, evaluated without any of it, gives the same,
/// where that doesn't walk too far.
fn check_evaluated<'gc>(
    cx: &Cx<'_, 'gc>,
    bound: &BoundXPath,
    context: Place<'gc>,
    wanted: Wanted,
    evaluated: &Result<Value<'gc>, Failure>,
) {
    let Some(as_written) = &bound.as_written else {
        return;
    };
    let thorough = Evaluator::new(cx, as_written, &bound.names, context)
        .thorough()
        .evaluate(match wanted {
            // Which one is any is this one's to say, if it is one.
            Wanted::Any => Wanted::Natural,
            wanted => wanted,
        });
    let same = match (evaluated, &thorough) {
        (_, Err(Failure::TooLong)) => true,
        (Err(_), Err(_)) => true,
        (Ok(Value::Number(ours)), Ok(Value::Number(theirs))) => {
            ours == theirs || (ours.is_nan() && theirs.is_nan())
        }
        (Ok(Value::String(ours)), Ok(Value::String(theirs))) => ours == theirs,
        (Ok(Value::Boolean(ours)), Ok(Value::Boolean(theirs))) => ours == theirs,
        (Ok(Value::Nodes(ours)), Ok(Value::Nodes(theirs))) => {
            let keys = |places: &[Place<'gc>]| -> Vec<_> {
                places.iter().map(|place| place.key()).collect()
            };
            let (mut ours, mut theirs) = (keys(ours), keys(theirs));
            match wanted {
                Wanted::Any => match ours[..] {
                    [one] => theirs.contains(&one),
                    _ => ours.is_empty() && theirs.is_empty(),
                },
                Wanted::Natural => {
                    ours.sort_unstable();
                    theirs.sort_unstable();
                    ours == theirs
                }
                _ => ours == theirs,
            }
        }
        _ => false,
    };
    assert!(
        same,
        "an XPath expression as written has another value: {:?} as {wanted:?}",
        as_written
    );
}

// --- XPathResult -------------------------------------------------------------

type ThisResult<'gc> = Gc<'gc, XPathResult>;

pub(crate) fn result_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: ThisResult<'gc>,
) -> Result<u32, ApiError> {
    Ok(cx.xpath_result_type(this).into())
}

/// What a member that `this`'s type hasn't throws.
fn is_not(what: &str) -> ApiError {
    ApiError::Type(format!("The result type is not {what}."))
}

pub(crate) fn number_value<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: ThisResult<'gc>,
) -> Result<f64, ApiError> {
    if cx.xpath_result_type(this) != NUMBER_TYPE {
        return Err(is_not("a number"));
    }
    Ok(cx.xpath_result_number(this))
}

pub(crate) fn string_value<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: ThisResult<'gc>,
) -> Result<DomStr<'gc>, ApiError> {
    if cx.xpath_result_type(this) != STRING_TYPE {
        return Err(is_not("a string"));
    }
    Ok(cx
        .xpath_result_string(this)
        .map_or(DomStr::fresh(""), DomStr::Owned))
}

pub(crate) fn boolean_value<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: ThisResult<'gc>,
) -> Result<bool, ApiError> {
    if cx.xpath_result_type(this) != BOOLEAN_TYPE {
        return Err(is_not("a boolean"));
    }
    Ok(cx.xpath_result_number(this) != 0.0)
}

pub(crate) fn single_node_value<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: ThisResult<'gc>,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    match cx.xpath_result_type(this) {
        ANY_UNORDERED_NODE_TYPE | FIRST_ORDERED_NODE_TYPE => Ok(cx.xpath_result_node(this, 0)),
        _ => Err(is_not("a single node")),
    }
}

fn is_iterator(result_type: u16) -> bool {
    matches!(
        result_type,
        UNORDERED_NODE_ITERATOR_TYPE | ORDERED_NODE_ITERATOR_TYPE
    )
}

fn is_snapshot(result_type: u16) -> bool {
    matches!(
        result_type,
        UNORDERED_NODE_SNAPSHOT_TYPE | ORDERED_NODE_SNAPSHOT_TYPE
    )
}

pub(crate) fn invalid_iterator_state<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: ThisResult<'gc>,
) -> Result<bool, ApiError> {
    Ok(cx.xpath_result_is_stale(this))
}

pub(crate) fn snapshot_length<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: ThisResult<'gc>,
) -> Result<u32, ApiError> {
    if !is_snapshot(cx.xpath_result_type(this)) {
        return Err(is_not("a snapshot"));
    }
    Ok(base::numerics::saturated_cast(cx.xpath_result_length(this)))
}

pub(crate) fn iterate_next<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: ThisResult<'gc>,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    if !is_iterator(cx.xpath_result_type(this)) {
        return Err(is_not("an iterator"));
    }
    if cx.xpath_result_is_stale(this) {
        return Err(exception(
            ExceptionName::InvalidState,
            "The document has mutated since the result was returned.".to_owned(),
        ));
    }
    Ok(cx.next_xpath_result_node(this))
}

pub(crate) fn snapshot_item<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: ThisResult<'gc>,
    index: u32,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    if !is_snapshot(cx.xpath_result_type(this)) {
        return Err(is_not("a snapshot"));
    }
    Ok(usize::try_from(index)
        .ok()
        .and_then(|index| cx.xpath_result_node(this, index)))
}
