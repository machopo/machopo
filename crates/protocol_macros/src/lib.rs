//! Derive macros for `protocol` cross-process messages.
//!
//! `#[derive(MaxWireLen)]` computes a compile-time upper bound on how many
//! bytes `ipc::codec::encode` can write for a message type in the worst case
//! (all byte runs serialized inline, no shared-memory regions available) and,
//! when `#[wire_len(check_message_limit)]` is set on a root message type,
//! asserts at compile time that every non-legacy variant fits inside
//! `ipc::core::frame::MAX_PAYLOAD_LEN` (minus the `Routed` envelope).

#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        reason = "tests"
    )
)]

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::{Attribute, Data, DeriveInput, Error, Fields, GenericParam, parse_macro_input};

struct TypeAttrs {
    check_message_limit: bool,
}

fn parse_type_attrs(attrs: &[Attribute]) -> syn::Result<TypeAttrs> {
    let mut out = TypeAttrs {
        check_message_limit: false,
    };
    for attr in attrs {
        if !attr.path().is_ident("wire_len") {
            continue;
        }
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("check_message_limit") {
                out.check_message_limit = true;
                Ok(())
            } else {
                Err(meta.error(
                    "unknown #[wire_len(...)] attribute on type; expected `check_message_limit`",
                ))
            }
        })?;
    }
    Ok(out)
}

struct FieldAttrs {
    legacy_unbounded: bool,
}

fn parse_field_attrs(attrs: &[Attribute]) -> syn::Result<FieldAttrs> {
    let mut out = FieldAttrs {
        legacy_unbounded: false,
    };
    for attr in attrs {
        if attr.path().is_ident("serde") {
            let mut has_skip = false;
            let _ = attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("skip")
                    || meta.path.is_ident("skip_serializing")
                    || meta.path.is_ident("skip_deserializing")
                {
                    has_skip = true;
                }
                Ok(())
            });
            if has_skip {
                return Err(Error::new_spanned(
                    attr,
                    "#[derive(MaxWireLen)] does not allow #[serde(skip*)] fields on cross-process messages",
                ));
            }
        }
        if !attr.path().is_ident("wire_len") {
            continue;
        }
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("legacy_unbounded") {
                out.legacy_unbounded = true;
                Ok(())
            } else {
                Err(meta.error(
                    "unknown #[wire_len(...)] attribute on field; expected `legacy_unbounded`",
                ))
            }
        })?;
    }
    Ok(out)
}

struct FieldsExpansion {
    has_legacy_field: bool,
    sum_expr: TokenStream2,
    bounded_expr: TokenStream2,
    concrete_asserts: Vec<TokenStream2>,
}

fn expand_fields(fields: &Fields, is_generic: bool) -> syn::Result<FieldsExpansion> {
    let mut has_legacy_field = false;
    let mut sum_expr = quote!(0usize);
    let mut bounded_expr = quote!(true);
    let mut concrete_asserts = Vec::new();

    for field in fields {
        let attrs = parse_field_attrs(&field.attrs)?;
        if attrs.legacy_unbounded {
            has_legacy_field = true;
            bounded_expr = quote!(false);
            continue;
        }
        let ty = &field.ty;
        sum_expr = quote!(
            ::protocol::bounded::checked_add(
                #sum_expr,
                <#ty as ::protocol::bounded::MaxWireLen>::MAX_WIRE_LEN,
            )
        );
        bounded_expr = quote!(
            (#bounded_expr) && <#ty as ::protocol::bounded::MaxWireLen>::IS_FULLY_BOUNDED
        );
        if !is_generic {
            concrete_asserts.push(quote! {
                const _: () = assert!(
                    <#ty as ::protocol::bounded::MaxWireLen>::IS_FULLY_BOUNDED,
                    "field embeds a legacy_unbounded type without #[wire_len(legacy_unbounded)]"
                );
            });
        }
    }

    Ok(FieldsExpansion {
        has_legacy_field,
        sum_expr,
        bounded_expr,
        concrete_asserts,
    })
}

/// Derives `::protocol::bounded::MaxWireLen`.
///
/// Type attributes:
/// - `#[wire_len(check_message_limit)]`: asserts at compile time that the
///   struct (or each non-legacy enum variant) fits within
///   `::protocol::bounded::MAX_MESSAGE_WIRE_LEN`.
///
/// Field attributes:
/// - `#[wire_len(legacy_unbounded)]`: temporarily exempts an existing
///   unbounded field (tracked by `scripts/sanity.py`'s shrink-only list).
#[proc_macro_derive(MaxWireLen, attributes(wire_len))]
pub fn derive_max_wire_len(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match expand_derive(input) {
        Ok(tokens) => tokens.into(),
        Err(err) => err.to_compile_error().into(),
    }
}

fn expand_derive(mut input: DeriveInput) -> syn::Result<TokenStream2> {
    let type_attrs = parse_type_attrs(&input.attrs)?;
    let name = &input.ident;
    let is_generic = input
        .generics
        .params
        .iter()
        .any(|p| matches!(p, GenericParam::Type(_) | GenericParam::Const(_)));

    if is_generic && type_attrs.check_message_limit {
        return Err(Error::new_spanned(
            name,
            "#[wire_len(check_message_limit)] is only supported on concrete (non-generic) types",
        ));
    }

    // Add `T: ::protocol::bounded::MaxWireLen` bounds for generic type parameters.
    {
        let ty_params: Vec<_> = input
            .generics
            .params
            .iter()
            .filter_map(|param| match param {
                GenericParam::Type(ty_param) => Some(ty_param.ident.clone()),
                _ => None,
            })
            .collect();
        if !ty_params.is_empty() {
            let where_clause = input.generics.make_where_clause();
            for ident in ty_params {
                where_clause
                    .predicates
                    .push(syn::parse_quote!(#ident: ::protocol::bounded::MaxWireLen));
            }
        }
    }

    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();

    let (max_len_expr, is_bounded_expr, extra_asserts) = match &input.data {
        Data::Struct(s) => {
            let expanded = expand_fields(&s.fields, is_generic)?;
            let mut asserts = expanded.concrete_asserts;
            if !expanded.has_legacy_field && type_attrs.check_message_limit {
                let msg = format!("struct {name} exceeds MAX_MESSAGE_WIRE_LEN");
                asserts.push(quote! {
                    const _: () = assert!(
                        <#name #ty_generics as ::protocol::bounded::MaxWireLen>::MAX_WIRE_LEN
                            <= ::protocol::bounded::MAX_MESSAGE_WIRE_LEN,
                        #msg
                    );
                });
            }
            (expanded.sum_expr, expanded.bounded_expr, asserts)
        }
        Data::Enum(e) => {
            if e.variants.is_empty() {
                (quote!(0usize), quote!(true), Vec::new())
            } else {
                let max_disc = e.variants.len().saturating_sub(1);
                let tag_bytes = quote!(::protocol::bounded::varint_max_len(#max_disc));
                let mut max_expr = quote!(0usize);
                let mut all_bounded_expr = quote!(true);
                let mut asserts = Vec::new();

                for variant in &e.variants {
                    let expanded = expand_fields(&variant.fields, is_generic)?;
                    asserts.extend(expanded.concrete_asserts);
                    let sum = expanded.sum_expr;
                    let variant_total = quote!(::protocol::bounded::checked_add(#tag_bytes, #sum));
                    let variant_bounded = expanded.bounded_expr;
                    all_bounded_expr = quote!((#all_bounded_expr) && (#variant_bounded));

                    if !expanded.has_legacy_field {
                        max_expr =
                            quote!(::protocol::bounded::const_max(#max_expr, #variant_total));
                        if type_attrs.check_message_limit {
                            let v_ident = &variant.ident;
                            let msg = format!(
                                "enum variant {name}::{v_ident} exceeds MAX_MESSAGE_WIRE_LEN"
                            );
                            asserts.push(quote! {
                                const _: () = assert!(
                                    #variant_total <= ::protocol::bounded::MAX_MESSAGE_WIRE_LEN,
                                    #msg
                                );
                            });
                        }
                    }
                }
                (max_expr, all_bounded_expr, asserts)
            }
        }
        Data::Union(_) => {
            return Err(Error::new_spanned(
                name,
                "#[derive(MaxWireLen)] cannot be derived for unions",
            ));
        }
    };

    Ok(quote! {
        impl #impl_generics ::protocol::bounded::MaxWireLen for #name #ty_generics #where_clause {
            const MAX_WIRE_LEN: usize = #max_len_expr;
            const IS_FULLY_BOUNDED: bool = #is_bounded_expr;
        }
        #(#extra_asserts)*
    })
}
