//! What the macros share: integer arguments, array dimensions, value types
//! by width.

use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::spanned::Spanned;
use syn::{Expr, ExprArray, Lit, Type};

/// An integer literal.
pub(crate) fn int(expr: &Expr) -> syn::Result<u64> {
    match expr {
        Expr::Lit(lit) => match &lit.lit {
            Lit::Int(int) => int.base10_parse::<u64>(),
            other => Err(syn::Error::new(other.span(), "expected an integer")),
        },
        Expr::Group(group) => int(&group.expr),
        Expr::Paren(paren) => int(&paren.expr),
        other => Err(syn::Error::new(other.span(), "expected an integer literal")),
    }
}

/// An array's dimensions: `[2, 4]`.
pub(crate) fn dims(array: &ExprArray) -> syn::Result<Vec<usize>> {
    if array.elems.is_empty() {
        return Err(syn::Error::new(array.span(), "an array of no dimension"));
    }
    array
        .elems
        .iter()
        .map(|e| {
            let n = int(e)? as usize;
            if n == 0 {
                Err(syn::Error::new(e.span(), "a dimension of 0"))
            } else {
                Ok(n)
            }
        })
        .collect()
}

/// `T` in the nested Rust array of `dims`: `[2, 4]` is `[[T; 4]; 2]`.
pub(crate) fn array_type(ty: TokenStream2, dims: &[usize]) -> TokenStream2 {
    dims.iter().rev().fold(ty, |inner, n| quote!([#inner; #n]))
}

/// The value type of `width` bits: the smallest primitive, or `bnum`'s
/// next integer up beyond 128 bits.
pub(crate) fn value_type(width: usize, span: Span) -> syn::Result<TokenStream2> {
    let ral = crate::ral();
    Ok(match width {
        0 => return Err(syn::Error::new(span, "a width of 0")),
        1 => quote!(bool),
        2..=8 => quote!(u8),
        9..=16 => quote!(u16),
        17..=32 => quote!(u32),
        33..=64 => quote!(u64),
        65..=128 => quote!(u128),
        _ => {
            let bits = width.next_power_of_two().max(256);
            if bits > 8192 {
                return Err(syn::Error::new(span, "wider than 8192 bits"));
            }
            let name = format_ident!("U{bits}");
            quote!(#ral::__private::bnum::types::#name)
        }
    })
}

/// A field's value type: up to 128 bits, a primitive.
pub(crate) fn field_value_type(width: usize, span: Span) -> syn::Result<TokenStream2> {
    if width > 128 {
        return Err(syn::Error::new(
            span,
            "a field is up to 128 bits wide: split a wider one into fields",
        ));
    }
    value_type(width, span)
}

/// Whether a type names a field's value type (`bool`, `u8` .. `u128`):
/// the macro gives it, so one written is rejected.
pub(crate) fn is_value_type(ty: &Type) -> bool {
    let Type::Path(p) = ty else { return false };
    p.path.get_ident().is_some_and(|ident| {
        matches!(
            ident.to_string().as_str(),
            "bool" | "u8" | "u16" | "u32" | "u64" | "u128"
        )
    })
}

/// `block = ..`'s block, each `_` among its type arguments
/// (`Block0<_, _>`, a block with external registers) made a type
/// parameter: the block with them, and the generics an impl for it takes,
/// each bounded by `Block` as the block's own.
pub(crate) fn block_type(block: &Type) -> (Type, TokenStream2) {
    let ral = crate::ral();
    let mut block = block.clone();
    let mut params = Vec::new();
    if let Type::Path(path) = &mut block
        && let Some(last) = path.path.segments.last_mut()
        && let syn::PathArguments::AngleBracketed(args) = &mut last.arguments
    {
        for arg in args.args.iter_mut() {
            if let syn::GenericArgument::Type(Type::Infer(infer)) = arg {
                let param = format_ident!("VeraldP{}", params.len(), span = infer.span());
                *arg = syn::GenericArgument::Type(syn::parse_quote!(#param));
                params.push(param);
            }
        }
    }
    let generics = quote!(#(#params: #ral::Block,)*);
    (block, generics)
}
