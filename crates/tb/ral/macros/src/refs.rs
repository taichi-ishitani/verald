//! `ref(<path>, <value>, ..)`: a reference to a field of the block, its
//! path turned into field access from the top block.

use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::parse::ParseStream;
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{Expr, Ident, Member, RangeLimits, Token};

use crate::ral;

/// A reference as written.
pub(crate) struct Ref {
    path: Expr,
    values: Vec<Expr>,
}

impl Ref {
    /// `ref(..)`'s parenthesized arguments, after `ref`.
    pub(crate) fn parse(input: ParseStream) -> syn::Result<Ref> {
        let content;
        syn::parenthesized!(content in input);
        let mut args = Punctuated::<Expr, Token![,]>::parse_terminated(&content)?.into_iter();
        let path = args
            .next()
            .ok_or_else(|| syn::Error::new(content.span(), "a reference needs its path"))?;
        // checked here, so a wrong path fails at the macro
        segments(&path, &mut Vec::new())?;
        Ok(Ref {
            path,
            values: args.collect(),
        })
    }

    /// The reference as written, for messages.
    fn text(&self) -> String {
        let path = &self.path;
        let values = &self.values;
        let text = quote!(#path #(, #values)*).to_string();
        // `quote` spaces every token: `register_1 [..] . bit_field_0`
        let text = text
            .replace(" . ", ".")
            .replace(" [", "[")
            .replace("[ ", "[")
            .replace(" ]", "]")
            .replace(" ,", ",");
        format!("ref({text})")
    }
}

/// A part of a path.
enum Segment {
    Member(Ident),
    Index(Expr),
    /// `[..]`: every element at the level.
    All,
}

fn segments(expr: &Expr, out: &mut Vec<Segment>) -> syn::Result<()> {
    let wrong = || {
        syn::Error::new(
            expr.span(),
            "a path is members and constant indices from the block: \
             `register_1[..].bit_field_0`",
        )
    };
    match expr {
        Expr::Path(p) if p.qself.is_none() => {
            out.push(Segment::Member(
                p.path.get_ident().cloned().ok_or_else(wrong)?,
            ));
        }
        Expr::Field(f) => {
            segments(&f.base, out)?;
            let Member::Named(name) = &f.member else {
                return Err(wrong());
            };
            out.push(Segment::Member(name.clone()));
        }
        Expr::Index(i) => {
            segments(&i.expr, out)?;
            match &*i.index {
                Expr::Range(r)
                    if r.start.is_none()
                        && r.end.is_none()
                        && matches!(r.limits, RangeLimits::HalfOpen(_)) =>
                {
                    out.push(Segment::All)
                }
                Expr::Range(_) => return Err(wrong()),
                index => out.push(Segment::Index(index.clone())),
            }
        }
        Expr::Group(g) => segments(&g.expr, out)?,
        _ => return Err(wrong()),
    }
    Ok(())
}

/// The field (an `AnyFieldRef`) the path reaches from `place`: a loop over
/// each `[..]`'s elements, stacked into an array.
fn reach(place: TokenStream2, rest: &[Segment], depth: usize) -> TokenStream2 {
    let ral = ral();
    let Some((first, rest)) = rest.split_first() else {
        return quote!(#ral::FieldType::as_ref(&#place));
    };
    match first {
        Segment::Member(name) => reach(quote!(#place.#name), rest, depth),
        Segment::Index(index) => reach(quote!(#place[#index]), rest, depth),
        Segment::All => {
            let element = format_ident!("__verald_element_{depth}");
            let inner = reach(quote!((*#element)), rest, depth + 1);
            quote! {
                #ral::__private::stack(
                    ::core::iter::IntoIterator::into_iter(&#place)
                        .map(|#element| #inner)
                        .collect(),
                )
            }
        }
    }
}

/// The `RefArg`s of `refs`, from the block `top`, and the references as
/// written.
pub(crate) fn ref_args(refs: &[Ref], top: &Ident) -> (TokenStream2, String) {
    let ral = ral();
    let args = refs.iter().map(|r| {
        let mut path = Vec::new();
        segments(&r.path, &mut path).expect("checked at parsing");
        let field = reach(quote!(#top), &path, 0);
        let values = &r.values;
        quote! {
            #ral::RefArg {
                field: #field,
                values: {
                    const VALUES: &[u128] = &[#((#values) as u128),*];
                    VALUES
                },
            }
        }
    });
    let text = refs.iter().map(Ref::text).collect::<Vec<_>>().join(", ");
    (quote!([#(#args),*]), text)
}
