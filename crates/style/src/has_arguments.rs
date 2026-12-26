//! What the arguments of a rule set's `:has()`s ask of elements, for the
//! DOM to tell which of its changes count (`dom::HasArguments`; Blink's
//! `RuleInvalidationDataVisitor::CollectValuesInHasArgument`, which keeps
//! each name by itself: here with what else its compound names).

use css::selector::{AttrSelectorOperator, CssString, Impl, PseudoClass};
use dom::{
    AttributeChanges, HasArguments, HasAround, HasAttribute, HasCompound, HasPlace, HasValue, names,
};
use selectors::attr::ParsedAttrSelectorOperation;
use selectors::parser::{Combinator, Component, RelativeSelector, Selector};

use crate::invalidation::{both, lower, pseudo_class_attributes, pseudo_class_state};

/// Adds what the arguments of the `:has()`s anywhere in `selector` ask: to
/// `own` what they ask of the tree of the selector's own sheet, to `host`
/// what of its host's (`:host(:has(...))`, `::slotted(:has(...))`,
/// `:has(:is(:host(...) *))`).
pub(crate) fn add_selector(
    own: &mut HasArguments,
    host: &mut HasArguments,
    selector: &Selector<Impl>,
) {
    for component in selector.iter_raw_match_order() {
        match component {
            Component::Has(list) => add_list(own, host, list),
            Component::Negation(list) | Component::Is(list) | Component::Where(list) => {
                for selector in list.slice() {
                    add_selector(own, host, selector);
                }
            }
            Component::NthOf(data) => {
                for selector in data.selectors() {
                    add_selector(own, host, selector);
                }
            }
            Component::Host(Some(inner)) | Component::Slotted(inner) => {
                in_hosts_tree(host, |host, outer| add_selector(host, outer, inner));
            }
            _ => {}
        }
    }
}

/// `add` with `host`, a host's tree's, as the own one, whose host's isn't
/// told apart.
fn in_hosts_tree(host: &mut HasArguments, add: impl FnOnce(&mut HasArguments, &mut HasArguments)) {
    let mut outer = HasArguments::default();
    add(host, &mut outer);
    host.extend(&outer);
}

fn add_list(own: &mut HasArguments, host: &mut HasArguments, list: &[RelativeSelector<Impl>]) {
    for relative in list {
        let outer = HasCompound::default();
        add_argument(own, host, &relative.selector, &outer, true, false);
    }
}

/// What an element that `around` says something of alone must have:
/// nothing.
fn any(around: HasAround) -> HasCompound {
    HasCompound {
        around,
        ..HasCompound::default()
    }
}

/// Adds each compound of `selector`, an argument or a selector nested in
/// one (`nested`), whose rightmost compound's element also has what `outer`
/// asks for (what `selector` is nested in). `matches`: it matches as its
/// rightmost compound's element comes and goes (not one in `:not()`, whose
/// outer compound says so).
fn add_argument(
    own: &mut HasArguments,
    host: &mut HasArguments,
    selector: &Selector<Impl>,
    outer: &HasCompound,
    matches: bool,
    nested: bool,
) {
    let mut compound: Vec<&Component<Impl>> = Vec::new();
    let mut rightmost = true;
    // An argument is below the element with the `:has()`, or after it; what
    // is left in a selector nested in it may be above, or before.
    let mut other = HasCompound::default();
    let mut add = |compound: &mut Vec<&Component<Impl>>, left: Option<Combinator>| {
        let (outer, matches) = if rightmost {
            (outer, matches)
        } else {
            (&other, true)
        };
        rightmost = false;
        // The leftmost one is the element that has the `:has()`.
        if !matches!(compound[..], [Component::RelativeSelectorAnchor]) {
            if left == Some(Combinator::NextSibling) {
                own.add_place(HasPlace::Next, &asked(compound, outer));
            }
            // The host is no element of the tree's: it comes with it.
            let of_host = compound.iter().find_map(|component| match component {
                Component::Host(inner) => Some(inner),
                _ => None,
            });
            match of_host {
                Some(Some(inner)) => in_hosts_tree(host, |host, above| {
                    add_argument(host, above, inner, &any(HasAround::Above), false, true);
                }),
                Some(None) => {}
                None => add_compound(own, host, compound, outer, matches),
            }
        }
        compound.clear();
        if nested {
            // (What is above a sibling is above the element too.)
            other.around = match left {
                Some(Combinator::NextSibling | Combinator::LaterSibling) => HasAround::Beside,
                _ => HasAround::Above,
            };
        }
    };
    for component in selector.iter_raw_match_order() {
        match component {
            Component::Combinator(combinator) => add(&mut compound, Some(*combinator)),
            component => compound.push(component),
        }
    }
    add(&mut compound, None);
}

/// What an element must have for `compound` to match it, and `outer`.
fn asked(compound: &[&Component<Impl>], outer: &HasCompound) -> HasCompound {
    let mut asked = outer.clone();
    let attribute = |name: &str, value: Option<(AttrSelectorOperator, &CssString)>| HasAttribute {
        names: both(name),
        value: value.map(|(operator, value)| HasValue {
            operator,
            value: value.as_ref().into(),
        }),
    };
    for component in compound {
        match component {
            Component::LocalName(name) => {
                asked.local_name.get_or_insert([
                    names::intern(&name.name.0),
                    names::intern(&name.lower_name.0),
                ]);
            }
            Component::ID(id) => asked.ids.push(id.0.to_ascii_lowercase().into()),
            Component::Class(class) => asked.classes.push(lower(&class.0)),
            Component::AttributeInNoNamespaceExists { local_name, .. } => {
                asked.attributes.push(attribute(&local_name.0, None));
            }
            Component::AttributeInNoNamespace {
                local_name,
                operator,
                value,
                ..
            } => {
                let value = Some((*operator, value));
                asked.attributes.push(attribute(&local_name.0, value));
            }
            Component::AttributeOther(other) => {
                let value = match &other.operation {
                    ParsedAttrSelectorOperation::Exists => None,
                    ParsedAttrSelectorOperation::WithValue {
                        operator, value, ..
                    } => Some((*operator, value)),
                };
                asked.attributes.push(attribute(&other.local_name.0, value));
            }
            Component::NonTSPseudoClass(class) => {
                asked.states |= pseudo_class_state(class) & AttributeChanges::USER_ACTION;
            }
            _ => {}
        }
    }
    asked
}

fn add_compound(
    arguments: &mut HasArguments,
    host: &mut HasArguments,
    compound: &[&Component<Impl>],
    outer: &HasCompound,
    matches: bool,
) {
    let asked = asked(compound, outer);
    // One list of selectors says what comes and goes more closely: an
    // element that matches the compound matches one of them.
    let list = compound
        .iter()
        .position(|component| matches!(component, Component::Is(_) | Component::Where(_)));
    if matches && list.is_none() {
        arguments.add_element(&asked);
    }
    for (index, component) in compound.iter().enumerate() {
        match component {
            Component::ID(id) => arguments.add_id(&id.0.to_ascii_lowercase(), &asked),
            Component::Class(class) => arguments.add_class(lower(&class.0), &asked),
            Component::AttributeInNoNamespaceExists { local_name, .. }
            | Component::AttributeInNoNamespace { local_name, .. } => {
                for name in both(&local_name.0) {
                    arguments.add_attribute(name, &asked);
                }
            }
            Component::AttributeOther(attribute) => {
                for name in both(&attribute.local_name.0) {
                    arguments.add_attribute(name, &asked);
                }
            }
            Component::NonTSPseudoClass(class) => {
                let states = pseudo_class_state(class);
                if states != 0 {
                    arguments.add_states(states, &asked);
                }
                for name in pseudo_class_attributes(class) {
                    arguments.add_attribute(*name, &asked);
                }
                // An ancestor's decides it too, whatever that has: all below
                // that one is styled again for it in any case. (The DOM
                // tells of each element whose directionality an ancestor's
                // `dir` changes: a state.)
                let inherited = match class {
                    PseudoClass::Lang(_) => names::local::LANG,
                    PseudoClass::ReadOnly | PseudoClass::ReadWrite => names::local::CONTENTEDITABLE,
                    _ => continue,
                };
                arguments.add_attribute(inherited, &HasCompound::default());
            }
            Component::Empty => arguments.add_place(HasPlace::Parent, &asked),
            Component::Nth(data) => {
                let edge = data.is_simple_edge() || (data.ty.is_only() && !data.ty.is_of_type());
                let (first, last) = if edge {
                    (HasPlace::Next, HasPlace::Previous)
                } else {
                    (HasPlace::Later, HasPlace::Earlier)
                };
                if data.ty.is_only() || !data.ty.is_from_end() {
                    arguments.add_place(first, &asked);
                }
                if data.ty.is_only() || data.ty.is_from_end() {
                    arguments.add_place(last, &asked);
                }
            }
            // A sibling that matches the list counts: it needn't have what
            // the element has, nor be one the search came by.
            Component::NthOf(data) => {
                for selector in data.selectors() {
                    let outer = any(HasAround::Beside);
                    add_argument(arguments, host, selector, &outer, true, true);
                }
            }
            Component::Is(selectors) | Component::Where(selectors) => {
                for selector in selectors.slice() {
                    add_argument(
                        arguments,
                        host,
                        selector,
                        &asked,
                        matches && list == Some(index),
                        true,
                    );
                }
            }
            Component::Negation(selectors) => {
                for selector in selectors.slice() {
                    add_argument(arguments, host, selector, &asked, false, true);
                }
            }
            // Nested, it matches nothing but where a selector is matched
            // without its bytecode.
            Component::Has(list) => add_list(arguments, host, list),
            _ => {}
        }
    }
}
