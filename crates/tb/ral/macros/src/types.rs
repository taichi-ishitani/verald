//! `#[field_type]` and `#[reg_type]`: a field or register type's struct
//! given its base and its construction (`HasFieldBase`, `HasRegBase`), so
//! that a type is written as its own members and its hooks.

use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::spanned::Spanned;
use syn::{Field, Fields, GenericParam, ItemStruct, parse_quote};

/// Which base a struct is given.
pub(crate) enum Kind {
    Field,
    Reg,
}

pub(crate) fn type_struct(
    kind: Kind,
    attr: TokenStream2,
    item: TokenStream2,
) -> syn::Result<TokenStream2> {
    let ral = crate::ral();
    if !attr.is_empty() {
        return Err(syn::Error::new(attr.span(), "takes no arguments"));
    }
    let mut item: ItemStruct = syn::parse2(item)?;
    let name = &item.ident;

    // A field type is generic over its value type, its first parameter,
    // unbounded (its impl bounds it); parameters after it are the type's
    // settings. A register type keeps the parameters it declares.
    if let Kind::Field = kind {
        match item.generics.params.first() {
            Some(GenericParam::Type(t)) if t.bounds.is_empty() && t.default.is_none() => {}
            _ => {
                return Err(syn::Error::new(
                    item.generics.span(),
                    "a field type's first parameter is its value type, unbounded: \
                     `struct Name<V, ..>`",
                ));
            }
        }
    }

    // The members added: `base`, and a marker of the type parameters,
    // which the type's own members need not use.
    let params: Vec<&syn::Ident> = item.generics.type_params().map(|t| &t.ident).collect();
    let marker =
        (!params.is_empty()).then(|| quote!(::core::marker::PhantomData<fn() -> (#(#params,)*)>));
    let mut added: Vec<Field> = match kind {
        Kind::Field => vec![parse_quote!(base: #ral::FieldBase)],
        Kind::Reg => vec![parse_quote!(base: ::std::rc::Rc<#ral::RegBase>)],
    };
    if let Some(marker) = &marker {
        added.push(parse_quote!(_params: #marker));
    }
    let own: Vec<syn::Ident> = match &mut item.fields {
        Fields::Named(named) => {
            let own = named
                .named
                .iter()
                .map(|f| f.ident.clone().expect("named"))
                .collect::<Vec<_>>();
            for f in &own {
                if f == "base" || f == "_params" {
                    return Err(syn::Error::new(
                        f.span(),
                        format!("`{f}` is the member the attribute adds"),
                    ));
                }
            }
            for (i, f) in added.drain(..).enumerate() {
                named.named.insert(i, f);
            }
            own
        }
        Fields::Unit => {
            item.fields = Fields::Named(parse_quote!({ #(#added),* }));
            Vec::new()
        }
        Fields::Unnamed(f) => {
            return Err(syn::Error::new(f.span(), "expected named members or none"));
        }
    };
    item.semi_token = None;

    let (impl_generics, ty_generics, where_clause) = item.generics.split_for_impl();
    let params_init = marker
        .as_ref()
        .map(|_| quote!(_params: ::core::marker::PhantomData,));
    let (trait_name, base_ty, base_ref) = match kind {
        Kind::Field => (
            quote!(#ral::HasFieldBase),
            quote!(#ral::FieldBase),
            quote!(&self.base),
        ),
        Kind::Reg => (
            quote!(#ral::HasRegBase),
            quote!(::std::rc::Rc<#ral::RegBase>),
            quote!(&*self.base),
        ),
    };
    let ret_ty = match kind {
        Kind::Field => quote!(#ral::FieldBase),
        Kind::Reg => quote!(#ral::RegBase),
    };
    Ok(quote! {
        #item

        impl #impl_generics #trait_name for #name #ty_generics #where_clause {
            fn new(base: #base_ty) -> Self {
                #name {
                    base,
                    #params_init
                    #(#own: ::core::default::Default::default(),)*
                }
            }

            fn base(&self) -> &#ret_ty {
                #base_ref
            }
        }
    })
}
