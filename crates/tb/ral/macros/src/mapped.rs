//! `#[block]` and `#[regfile]`: a node whose members `#[addrmap]` places.

use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::spanned::Spanned;
use syn::{Attribute, Expr, Fields, Ident, ItemStruct, Type, Visibility};

use crate::common::{array_type, block_type, dims};
use crate::ral;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Block,
    Regfile,
}

/// A member placed by `#[addrmap(offset, step = .., array = [..])]`, or
/// by `#[addrmap(offset, size = ..)]` as an external register.
struct Member {
    attrs: Vec<Attribute>,
    vis: Visibility,
    name: Ident,
    ty: Type,
    offset: Expr,
    step: Option<Expr>,
    dims: Vec<usize>,
    /// An external register's region, in bytes.
    size: Option<Expr>,
}

const ADDRMAP_KEYS: &str = "expected `step = ..`, `array = [..]` or `size = ..`";

fn member(field: &syn::Field) -> syn::Result<Member> {
    let name = field.ident.clone().expect("named");
    let mut attrs = Vec::new();
    let mut found = None;
    for attr in &field.attrs {
        if attr.path().is_ident("addrmap") {
            if found.replace(attr).is_some() {
                return Err(syn::Error::new(attr.span(), "one `#[addrmap(..)]` only"));
            }
        } else {
            attrs.push(attr.clone());
        }
    }
    let attr = found.ok_or_else(|| {
        syn::Error::new(
            field.span(),
            "a member is placed by `#[addrmap(offset, ..)]`",
        )
    })?;
    if matches!(field.ty, Type::Array(_)) {
        return Err(syn::Error::new(
            field.ty.span(),
            "an array is declared by its element's type and `array = [..]`",
        ));
    }
    let args = attr
        .parse_args_with(syn::punctuated::Punctuated::<Expr, syn::Token![,]>::parse_terminated)?;
    let mut args = args.into_iter();
    let offset = args
        .next()
        .ok_or_else(|| syn::Error::new(attr.span(), "the offset is needed"))?;
    if let Expr::Assign(a) = &offset {
        return Err(syn::Error::new(a.span(), "the offset comes first"));
    }
    let (mut step, mut array, mut size) = (None, None, None);
    for arg in args {
        let Expr::Assign(assign) = &arg else {
            return Err(syn::Error::new(arg.span(), ADDRMAP_KEYS));
        };
        let key = match &*assign.left {
            Expr::Path(p) => p.path.get_ident().map(Ident::to_string),
            _ => None,
        };
        match key.as_deref() {
            Some("step") => step = Some((*assign.right).clone()),
            Some("array") => {
                let Expr::Array(a) = &*assign.right else {
                    return Err(syn::Error::new(
                        assign.right.span(),
                        "expected `array = [..]`",
                    ));
                };
                array = Some(dims(a)?);
            }
            Some("size") => size = Some((*assign.right).clone()),
            _ => return Err(syn::Error::new(assign.left.span(), ADDRMAP_KEYS)),
        }
    }
    if size.is_some() && array.is_some() {
        return Err(syn::Error::new(
            attr.span(),
            "an external register (`size`) is not arrayed",
        ));
    }
    if step.is_some() && array.is_none() {
        return Err(syn::Error::new(attr.span(), "`step` is for an array"));
    }
    Ok(Member {
        attrs,
        vis: field.vis.clone(),
        name,
        ty: field.ty.clone(),
        offset,
        step,
        dims: array.unwrap_or_default(),
        size,
    })
}

/// `#[regfile(block = ..)]`: the block its registers' references start
/// from, if they have any.
fn regfile_args(attr: TokenStream2) -> syn::Result<Option<Type>> {
    let mut block = None;
    let parser = syn::meta::parser(|meta| {
        if meta.path.is_ident("block") {
            block = Some(meta.value()?.parse::<Type>()?);
            Ok(())
        } else {
            Err(meta.error("expected `block = ..`"))
        }
    });
    syn::parse::Parser::parse2(parser, attr)?;
    Ok(block)
}

pub(crate) fn mapped(
    kind: Kind,
    attr: TokenStream2,
    item: TokenStream2,
) -> syn::Result<TokenStream2> {
    let block = match kind {
        Kind::Block if !attr.is_empty() => {
            return Err(syn::Error::new(
                attr.span(),
                "`#[block]` takes no arguments yet",
            ));
        }
        Kind::Block => None,
        Kind::Regfile => regfile_args(attr)?,
    };
    let item: ItemStruct = syn::parse2(item)?;
    if kind == Kind::Regfile && !item.generics.params.is_empty() {
        return Err(syn::Error::new(
            item.generics.span(),
            "a register file has no type parameters: a block's are its external registers",
        ));
    }
    let Fields::Named(named) = &item.fields else {
        return Err(syn::Error::new(
            item.span(),
            "a block or a register file is a struct with named members",
        ));
    };
    let members: Vec<Member> = named.named.iter().map(member).collect::<syn::Result<_>>()?;

    let ral = ral();
    let vis = &item.vis;
    let name = &item.ident;
    let attrs = &item.attrs;
    // the struct keeps its parameters' defaults; its impls do not
    let generics = &item.generics;
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
    let mut with_top = generics.clone();
    with_top.params.push(syn::parse_quote!(VeraldTop: ?Sized));
    let (top_generics, _, _) = with_top.split_for_impl();
    let mut with_static = generics.clone();
    with_static
        .make_where_clause()
        .predicates
        .push(syn::parse_quote!(Self: 'static));
    let static_where = &with_static.where_clause;

    let mut decls = Vec::new();
    let mut ends = Vec::new();
    let mut builds = Vec::new();
    let mut checks = Vec::new();
    for m in &members {
        let Member {
            attrs: mattrs,
            vis: mvis,
            name: mname,
            ty,
            offset,
            ..
        } = m;
        let label = mname.to_string();
        let size = quote!(<#ty as #ral::Mapped>::SIZE);
        if let Some(region) = &m.size {
            // its region its own, whatever is integrated in it
            decls.push(quote!(#(#mattrs)* #mvis #mname: #ty));
            ends.push(quote!((#offset) as u64 + (#region) as u64));
            let message = format!("`{label}`: the integrated model spans more than its `size`");
            checks.push(quote! {
                #ral::__private::integrated::<#ty>();
                const { ::core::assert!(#size <= (#region) as u64, #message) };
            });
            builds.push(quote! {
                #mname: #ral::Mapped::__build(
                    &at.external(#label, (#offset) as u64, (#region) as u64),
                )?
            });
            continue;
        }
        if m.dims.is_empty() {
            decls.push(quote!(#(#mattrs)* #mvis #mname: #ty));
            ends.push(quote!((#offset) as u64 + #size));
            builds.push(quote! {
                #mname: #ral::Mapped::__build(&at.member(#label, (#offset) as u64))?
            });
            continue;
        }
        checks.push(quote!(const { <#ty as #ral::Mapped>::CHECK_ARRAY };));
        let member_ty = array_type(quote!(#ty), &m.dims);
        let shape = m.dims.iter().map(|d| format!("[{d}]")).collect::<String>();
        let doc = format!(
            "An array{shape} of `{}`, the element `{label}[i]..` at the offset plus the indices \
             flattened (the last fastest) times the step.",
            quote!(#ty)
        );
        decls.push(quote!(#(#mattrs)* #[doc = #doc] #mvis #mname: #member_ty));
        let step = m
            .step
            .as_ref()
            .map_or_else(|| size.clone(), |s| quote!((#s) as u64));
        let count: u64 = m.dims.iter().map(|d| *d as u64).product();
        let last = count - 1;
        ends.push(quote!((#offset) as u64 + #last * #step + #size));
        let indices: Vec<Ident> = (0..m.dims.len()).map(|i| format_ident!("i{i}")).collect();
        let dims = &m.dims;
        let mut build = quote! {
            #ral::Mapped::__build(&at.element(
                #label,
                (#offset) as u64,
                #step,
                &[#(#indices),*],
                &[#(#dims),*],
            ))
        };
        for i in indices.iter().rev() {
            build = quote!(#ral::__private::try_array(|#i| #build));
        }
        builds.push(quote!(#mname: #build?));
    }

    let (enter, map_member, map_init) = match kind {
        Kind::Block => (
            quote!(at.enter_block()),
            quote!(#[doc(hidden)] __verald_map: ::std::rc::Rc<#ral::__private::AddressMap>,),
            quote!(__verald_map: ::std::rc::Rc::clone(at.map()),),
        ),
        Kind::Regfile => (quote!(at.enter_regfile()), quote!(), quote!()),
    };
    // References: a block binds its members' at the end of its build, with
    // itself as their top; a register file passes its block on. A model
    // integrated as an external register binds its own in its build: it
    // cannot refer to its parent.
    let bound: Vec<&Member> = members.iter().filter(|m| m.size.is_none()).collect();
    let names: Vec<&Ident> = bound.iter().map(|m| &m.name).collect();
    let types: Vec<TokenStream2> = bound
        .iter()
        .map(|m| {
            let ty = &m.ty;
            array_type(quote!(#ty), &m.dims)
        })
        .collect();
    let finish = match kind {
        Kind::Block => quote! {
            #(#ral::__private::Bind::<Self>::__bind(&built.#names, &built)?;)*
        },
        Kind::Regfile => quote!(),
    };
    let bind = match (kind, &block) {
        (Kind::Regfile, Some(block)) => {
            let (block, generics) = block_type(block);
            quote! {
            impl<#generics> #ral::__private::Bind<#block> for #name {
                fn __bind(&self, top: &#block) -> ::core::result::Result<(), #ral::BuildError> {
                    #(#ral::__private::Bind::<#block>::__bind(&self.#names, top)?;)*
                    ::core::result::Result::Ok(())
                }
            }
            }
        }
        _ => {
            if kind == Kind::Regfile {
                checks.extend(
                    types
                        .iter()
                        .map(|ty| quote!(#ral::__private::ref_free::<#ty>();)),
                );
            }
            quote! {
                impl #impl_generics #ral::__private::RefFree for #name #ty_generics #where_clause {}

                impl #top_generics #ral::__private::Bind<VeraldTop> for #name #ty_generics
                #where_clause
                {
                    fn __bind(&self, _: &VeraldTop) -> ::core::result::Result<(), #ral::BuildError> {
                        ::core::result::Result::Ok(())
                    }
                }
            }
        }
    };
    let root = (kind == Kind::Block).then(|| {
        let label = name.to_string();
        quote! {
            impl #impl_generics #name #ty_generics #where_clause {
                /// The model with this block as its root, at `base_address`:
                /// its prediction, its read checks.
                pub fn new(
                    base_address: u64,
                    prediction: #ral::Prediction,
                    read_check: #ral::ReadCheck,
                ) -> ::core::result::Result<Self, #ral::BuildError> {
                    #ral::__private::build_root(
                        #label,
                        base_address,
                        prediction,
                        read_check,
                        <Self as #ral::Mapped>::__build,
                    )
                }
            }

            impl #impl_generics #ral::Block for #name #ty_generics #where_clause {}

            impl #impl_generics #ral::RalModel for #name #ty_generics #static_where {
                fn __map(&self) -> &::std::rc::Rc<#ral::__private::AddressMap> {
                    &self.__verald_map
                }
            }
        }
    });

    // Every member's registers, external registers' models included, in
    // declaration order.
    let all: Vec<&Ident> = members.iter().map(|m| &m.name).collect();
    let visit = quote! {
        impl #impl_generics #ral::HasRegs for #name #ty_generics #where_clause {
            fn __collect<'verald>(
                &'verald self,
                out: &mut ::std::vec::Vec<&'verald dyn #ral::RegView>,
            ) {
                #(#ral::HasRegs::__collect(&self.#all, out);)*
            }
        }
    };

    Ok(quote! {
        #(#attrs)*
        #vis struct #name #generics #where_clause {
            #(#decls,)*
            #map_member
        }

        impl #impl_generics #ral::Mapped for #name #ty_generics #where_clause {
            const SIZE: u64 = #ral::__private::max_end(&[#(#ends),*]);

            fn __build(
                at: &#ral::__private::Placement<'_>,
            ) -> ::core::result::Result<Self, #ral::BuildError> {
                #(#checks)*
                let at = #enter;
                let built = #name {
                    #(#builds,)*
                    #map_init
                };
                #finish
                ::core::result::Result::Ok(built)
            }
        }

        #bind

        #visit

        #root
    })
}
