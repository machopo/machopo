//! Namespaces in XML 1.0 (Third Edition) scope stack and QName resolution.

use super::char_class::{is_ncname, split_qname};

pub(crate) const XML_NAMESPACE: &str = "http://www.w3.org/XML/1998/namespace";
pub(crate) const XMLNS_NAMESPACE: &str = "http://www.w3.org/2000/xmlns/";

/// In-scope namespace bindings collected from a context element and its
/// ancestors for XML fragment parsing (`innerHTML`, `outerHTML`,
/// `insertAdjacentHTML`, `Range.createContextualFragment`).
#[derive(Debug, Default, Clone)]
pub struct InScopeNamespaces {
    /// Inherited default namespace (`xmlns="..."`), if non-empty.
    pub default_namespace: Option<String>,
    /// Inherited prefix bindings `(prefix, namespace_uri)`.
    pub prefixes: Vec<(String, String)>,
}

/// Raw attribute parsed from an XML start tag before namespace resolution.
pub(crate) struct RawAttr {
    pub name: String,
    pub value: String,
}

/// Namespace-resolved attribute ready to be stored on a DOM element.
pub(crate) struct ResolvedAttr {
    pub namespace: Option<String>,
    pub prefix: Option<String>,
    pub local: String,
    pub value: String,
}

/// Namespace-resolved element start tag.
pub(crate) struct ResolvedStartTag {
    pub namespace: Option<String>,
    pub prefix: Option<String>,
    pub local: String,
    pub attrs: Vec<ResolvedAttr>,
}

struct Scope {
    default_ns: Option<String>,
    /// Only prefix bindings introduced at this element level (`prefix -> uri`).
    bindings: Vec<(String, String)>,
}

/// Lexically scoped namespace stack matching Namespaces in XML 1.0 §3–§6.
pub(crate) struct NamespaceStack {
    scopes: Vec<Scope>,
}

impl NamespaceStack {
    pub(crate) fn new() -> Self {
        Self { scopes: Vec::new() }
    }

    /// Initializes the stack with inherited bindings for XML fragment parsing.
    pub(crate) fn from_in_scope(in_scope: &InScopeNamespaces) -> Self {
        Self {
            scopes: vec![Scope {
                default_ns: in_scope.default_namespace.clone(),
                bindings: in_scope.prefixes.clone(),
            }],
        }
    }

    fn current_default(&self) -> Option<&str> {
        self.scopes
            .last()
            .and_then(|scope| scope.default_ns.as_deref())
    }

    fn lookup_prefix(&self, prefix: &str) -> Option<&str> {
        if prefix == "xml" {
            return Some(XML_NAMESPACE);
        }
        for scope in self.scopes.iter().rev() {
            for (p, uri) in scope.bindings.iter().rev() {
                if p == prefix {
                    return Some(uri.as_str());
                }
            }
        }
        None
    }

    /// Pushes a new element namespace scope, validates all `xmlns` / `xmlns:*`
    /// declarations and QNames, resolves element and attribute namespaces, and
    /// checks for duplicate expanded `(namespace, local)` attribute names.
    ///
    /// On error, the stack is left unmodified.
    pub(crate) fn push_element(
        &mut self,
        raw_tag_name: &str,
        raw_attrs: Vec<RawAttr>,
    ) -> Result<ResolvedStartTag, &'static str> {
        let (elem_prefix, elem_local) =
            split_qname(raw_tag_name).ok_or("Invalid qualified element name")?;
        if elem_prefix == Some("xmlns") {
            return Err("Element name may not use the reserved 'xmlns' prefix");
        }

        // First pass: check duplicate raw attribute names, validate attribute
        // QNames, and collect namespace declarations for this element scope.
        let mut default_ns: Option<String> = self.current_default().map(str::to_owned);
        let mut bindings: Vec<(String, String)> = Vec::new();
        for (i, attr) in raw_attrs.iter().enumerate() {
            if raw_attrs
                .get(..i)
                .is_some_and(|prev| prev.iter().any(|other| other.name == attr.name))
            {
                return Err("Duplicate attribute name");
            }
            if attr.name == "xmlns" {
                if attr.value == XMLNS_NAMESPACE || attr.value == XML_NAMESPACE {
                    return Err("Reserved namespace URI cannot be bound to default namespace");
                }
                default_ns = (!attr.value.is_empty()).then(|| attr.value.clone());
            } else if let Some(prefix) = attr.name.strip_prefix("xmlns:") {
                if !is_ncname(prefix) {
                    return Err("Invalid namespace prefix declaration");
                }
                if prefix == "xmlns" {
                    return Err("The 'xmlns' prefix cannot be declared");
                }
                if attr.value.is_empty() {
                    // Namespaces in XML 1.0 forbids unbinding a prefix with "".
                    return Err("Namespace prefix declaration cannot be empty in XML 1.0");
                }
                if prefix == "xml" {
                    if attr.value != XML_NAMESPACE {
                        return Err("The 'xml' prefix must be bound to the XML namespace");
                    }
                } else if attr.value == XML_NAMESPACE || attr.value == XMLNS_NAMESPACE {
                    return Err("Reserved namespace URI cannot be bound to this prefix");
                }
                bindings.push((prefix.to_owned(), attr.value.clone()));
            } else if split_qname(&attr.name).is_none() {
                return Err("Invalid qualified attribute name");
            }
        }

        self.scopes.push(Scope {
            default_ns,
            bindings,
        });

        let result = self.resolve_top(elem_prefix, elem_local, raw_attrs);
        if result.is_err() {
            self.scopes.pop();
        }
        result
    }

    fn resolve_top(
        &self,
        elem_prefix: Option<&str>,
        elem_local: &str,
        raw_attrs: Vec<RawAttr>,
    ) -> Result<ResolvedStartTag, &'static str> {
        let elem_ns = match elem_prefix {
            Some(prefix) => Some(
                self.lookup_prefix(prefix)
                    .ok_or("Undeclared namespace prefix on element")?
                    .to_owned(),
            ),
            None => self.current_default().map(str::to_owned),
        };

        let mut attrs: Vec<ResolvedAttr> = Vec::with_capacity(raw_attrs.len());
        for attr in raw_attrs {
            let (namespace, prefix, local) = if attr.name == "xmlns" {
                (Some(XMLNS_NAMESPACE.to_owned()), None, "xmlns".to_owned())
            } else if let Some(declared) = attr.name.strip_prefix("xmlns:") {
                (
                    Some(XMLNS_NAMESPACE.to_owned()),
                    Some("xmlns".to_owned()),
                    declared.to_owned(),
                )
            } else {
                let (p, l) = split_qname(&attr.name).ok_or("Invalid qualified attribute name")?;
                match p {
                    Some(prefix) => {
                        let uri = self
                            .lookup_prefix(prefix)
                            .ok_or("Undeclared namespace prefix on attribute")?;
                        (Some(uri.to_owned()), Some(prefix.to_owned()), l.to_owned())
                    }
                    // Namespaces in XML 1.0 §6.2: unprefixed attributes never
                    // inherit the default namespace.
                    None => (None, None, l.to_owned()),
                }
            };

            // Namespaces in XML 1.0 §6.3: no two attributes may have identical
            // expanded (namespace, local) names.
            if attrs
                .iter()
                .any(|seen| seen.namespace == namespace && seen.local == local)
            {
                return Err("Duplicate expanded attribute name");
            }

            attrs.push(ResolvedAttr {
                namespace,
                prefix,
                local,
                value: attr.value,
            });
        }

        Ok(ResolvedStartTag {
            namespace: elem_ns,
            prefix: elem_prefix.map(str::to_owned),
            local: elem_local.to_owned(),
            attrs,
        })
    }

    pub(crate) fn pop_element(&mut self) {
        self.scopes.pop();
    }
}
