//! `#[ral_subscriber]`: the frame of a VIP's subscriber predicting a model,
//! on its struct and on its `impl Component`, beside
//! `#[component(subscriber)]`.

use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::spanned::Spanned;
use syn::{Fields, ImplItem, Item, ItemImpl, ItemStruct};

use crate::ral;

pub(crate) fn ral_subscriber(attr: TokenStream2, item: TokenStream2) -> syn::Result<TokenStream2> {
    if !attr.is_empty() {
        return Err(syn::Error::new(
            attr.span(),
            "`#[ral_subscriber]` takes no arguments: the item is `RalSubscriber::Item`",
        ));
    }
    match syn::parse2::<Item>(item)? {
        Item::Struct(item) => on_struct(item),
        Item::Impl(item) => on_impl(item),
        other => Err(syn::Error::new(
            other.span(),
            "`#[ral_subscriber]` goes on a subscriber's struct and on its `impl Component`",
        )),
    }
}

/// The struct: its `Subscriber` impl, predicting from each access
/// `convert` gives, and `connect_model`.
fn on_struct(mut item: ItemStruct) -> syn::Result<TokenStream2> {
    let mut found = None;
    if let Fields::Named(fields) = &mut item.fields {
        for field in fields.named.iter_mut() {
            let before = field.attrs.len();
            field.attrs.retain(|a| !a.path().is_ident("ral_model"));
            if field.attrs.len() != before
                && found
                    .replace((field.ident.clone().expect("named"), field.ty.clone()))
                    .is_some()
            {
                return Err(syn::Error::new(
                    field.span(),
                    "one `#[ral_model]` field only",
                ));
            }
        }
    }
    let (field, ty) = found.ok_or_else(|| {
        syn::Error::new(
            item.ident.span(),
            "a subscriber of a model marks its `RalModelRef<M>` field `#[ral_model]`",
        )
    })?;
    let ral = ral();
    let p = quote!(#ral::__private);
    let name = &item.ident;
    let vis = &item.vis;
    let (impl_generics, ty_generics, where_clause) = item.generics.split_for_impl();
    let self_ty = quote!(#name #ty_generics);
    let label = field.to_string();
    Ok(quote! {
        #item

        impl #impl_generics #p::HasRalModel for #self_ty #where_clause {
            type Model = <#ty as #p::ModelOf>::Model;
            const FIELD: &'static str = #label;
            fn __ral_model(&self) -> &#ral::RalModelRef<Self::Model> {
                &self.#field
            }
        }

        impl #impl_generics #p::Subscriber<<#self_ty as #ral::RalSubscriber>::Item> for #self_ty
        #where_clause
        {
            type Id = ();

            fn write(
                &mut self,
                _: (),
                item: &<Self as #ral::RalSubscriber>::Item,
                run_context: &mut #p::RunContext,
            ) {
                for access in #ral::RalSubscriber::convert(&*self, item) {
                    self.#field.__predict(&access, run_context);
                }
            }
        }

        impl #impl_generics #self_ty #where_clause {
            /// Connects the model this subscriber predicts: an error for a
            /// model predicting automatically (`Prediction::Auto`), which
            /// would predict twice.
            #vis fn connect_model(
                &self,
                model: &::std::rc::Rc<<Self as #p::HasRalModel>::Model>,
            ) -> ::core::result::Result<(), #p::TestError> {
                const {
                    ::core::assert!(
                        <Self as #p::DeclaredKind>::KIND as u8 == #p::Kind::Subscriber as u8,
                        "a subscriber of a model is `#[component(subscriber)]`"
                    )
                };
                self.#field.__connect(model)
            }

            /// Whether an access matching no register is reported, as a
            /// warning; on by default. The env sets it.
            #vis fn report_unmatched(&self, on: bool) {
                self.#field.__report_unmatched(on)
            }
        }
    })
}

/// The `impl Component`: the model reset at the subscriber's reset, before
/// the subscriber's own `reset` if it has one; the reference checked
/// connected before the run phase.
fn on_impl(mut item: ItemImpl) -> syn::Result<TokenStream2> {
    let is_component = item
        .trait_
        .as_ref()
        .and_then(|(_, path, _)| path.segments.last())
        .is_some_and(|s| s.ident == "Component");
    if !is_component {
        return Err(syn::Error::new(
            item.span(),
            "`#[ral_subscriber]` goes on the subscriber's `impl Component`",
        ));
    }
    let ral = ral();
    let p = quote!(#ral::__private);
    let own = format_ident!("__verald_reset");
    let mut moved = None;
    item.items.retain(|i| match i {
        ImplItem::Fn(f) if f.sig.ident == "reset" => {
            let mut f = f.clone();
            f.sig.ident = own.clone();
            moved = Some(f);
            false
        }
        _ => true,
    });
    let call_own = moved.is_some().then(|| quote!(self.#own(reset_context);));
    item.items.push(syn::parse_quote! {
        fn reset(&mut self, reset_context: &mut #p::ResetContext) {
            #p::HasRalModel::__ral_model(&*self).__reset();
            #call_own
            let _ = reset_context;
        }
    });
    item.items.push(syn::parse_quote! {
        fn __unbound(&self) -> ::std::vec::Vec<&'static str> {
            if #p::HasRalModel::__ral_model(self).is_connected() {
                ::std::vec::Vec::new()
            } else {
                ::std::vec![<Self as #p::HasRalModel>::FIELD]
            }
        }
    });
    let own_impl = moved.map(|f| {
        let (impl_generics, _, where_clause) = item.generics.split_for_impl();
        let self_ty = &item.self_ty;
        quote! {
            impl #impl_generics #self_ty #where_clause {
                #f
            }
        }
    });
    Ok(quote! {
        #item
        #own_impl
    })
}
