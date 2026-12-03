//! `#[derive(ItemEvent)]`: a fieldless enum as the names of an item's
//! events (see `verald_tb_core::ItemEvent`).

use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::spanned::Spanned;
use syn::{Fields, ItemEnum};

pub fn item_event(item: TokenStream2) -> syn::Result<TokenStream2> {
    let e: ItemEnum = syn::parse2(item)?;
    let core = crate::core();
    let name = &e.ident;
    if e.variants.is_empty() {
        return Err(syn::Error::new(
            e.span(),
            "`ItemEvent` needs at least one variant",
        ));
    }
    if e.variants.len() > 256 {
        return Err(syn::Error::new(
            e.span(),
            "`ItemEvent` takes at most 256 variants",
        ));
    }
    let mut arms = Vec::new();
    for (i, v) in e.variants.iter().enumerate() {
        if !matches!(v.fields, Fields::Unit) {
            return Err(syn::Error::new(
                v.span(),
                "`ItemEvent` needs variants without fields",
            ));
        }
        let ident = &v.ident;
        let i = i as u8;
        arms.push(quote!(#name::#ident => #i));
    }
    let (impl_generics, ty_generics, where_clause) = e.generics.split_for_impl();
    Ok(quote! {
        impl #impl_generics #core::ItemEvent for #name #ty_generics #where_clause {
            fn index(self) -> u8 {
                match self {
                    #(#arms,)*
                }
            }
        }
    })
}
