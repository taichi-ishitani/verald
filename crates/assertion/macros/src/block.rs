//! The expansions of `#[assertions]` on a struct and on an impl.

use std::collections::HashMap;

use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{FnArg, Ident, ImplItem, ImplItemFn, Item, ItemImpl, ItemStruct, Token, Type};
use verald_macros_codegen::fields::{FieldSpec, Role, member_ranges, take_tagged_fields};

use crate::assertion_crate;
use crate::count::Constants;
use crate::named::{Item as NamedItem, Named, takes_time};
use crate::property;
use crate::rewrite;

/// The name of the signals struct of the block `name`.
fn signals_struct(name: &Ident) -> Ident {
    format_ident!("__VeraldAssertionSignals{}", name)
}

/// The name of the macro carrying the block's signal names.
fn names_macro(name: &Ident) -> Ident {
    format_ident!("__verald_assertions_{}", name)
}

/// The parameter giving a method the sampled signals.
pub(crate) fn signals_param() -> Ident {
    Ident::new("__verald_s", Span::call_site())
}

/// The parameter giving a method the samples, current and earlier.
pub(crate) fn history_param() -> Ident {
    Ident::new("__verald_h", Span::call_site())
}

/// The parameter giving a hook the report.
pub(crate) fn report_param() -> Ident {
    Ident::new("__verald_r", Span::call_site())
}

pub(crate) fn assertions(attr: TokenStream2, item: TokenStream2) -> syn::Result<TokenStream2> {
    if !attr.is_empty() {
        return Err(syn::Error::new(
            attr.span(),
            "`#[assertions]` takes no arguments: the clock and the reset are \
             `#[clock]` and `#[reset]` fields",
        ));
    }
    match syn::parse2::<Item>(item)? {
        Item::Struct(item) => block_struct(item),
        Item::Impl(item) => {
            let Type::Path(ty) = &*item.self_ty else {
                return Err(syn::Error::new(
                    item.self_ty.span(),
                    "expected the assertion block's type",
                ));
            };
            let name = &ty.path.segments.last().expect("a path").ident;
            let mac = names_macro(name);
            Ok(quote!(#mac! { #item }))
        }
        other => Err(syn::Error::new(
            other.span(),
            "`#[assertions]` goes on an assertion block's struct and its impl",
        )),
    }
}

/// Checks that a clock or reset field is declared with its type
/// (`Clock`, `Reset`), which the expansion replaces with a port.
fn check_port_type(field: &FieldSpec, expected: &str) -> syn::Result<()> {
    let ok = match &field.ty {
        Type::Path(ty) => ty.path.segments.last().is_some_and(|s| s.ident == expected),
        _ => false,
    };
    if ok {
        Ok(())
    } else {
        Err(syn::Error::new(
            field.ty.span(),
            format!("a `#[{}]` field is a `{expected}`", expected.to_lowercase()),
        ))
    }
}

fn block_struct(mut item: ItemStruct) -> syn::Result<TokenStream2> {
    if !item.generics.params.is_empty() {
        return Err(syn::Error::new(
            item.generics.span(),
            "an assertion block cannot be generic",
        ));
    }
    let specs = take_tagged_fields(
        &mut item,
        &[
            Role::Clock,
            Role::Reset,
            Role::Input,
            Role::Modport,
            Role::Constant,
        ],
    )?;
    let name = item.ident.clone();
    let vis = item.vis.clone();
    let a = assertion_crate();
    let p = quote!(#a::__private);

    let clocks: Vec<&FieldSpec> = specs.iter().filter(|f| f.role == Role::Clock).collect();
    let clock = match clocks.as_slice() {
        [clock] => *clock,
        [] => {
            return Err(syn::Error::new(
                name.span(),
                "an assertion block needs a `#[clock]` field: `#[clock] clk: Clock`",
            ));
        }
        [_, second, ..] => {
            return Err(syn::Error::new(
                second.ident.span(),
                "an assertion block has one `#[clock]` field; another clock's \
                 properties go in another block",
            ));
        }
    };
    check_port_type(clock, "Clock")?;
    let resets: Vec<&FieldSpec> = specs.iter().filter(|f| f.role == Role::Reset).collect();
    let reset = match resets.as_slice() {
        [] => None,
        [reset] => Some(*reset),
        [_, second, ..] => {
            return Err(syn::Error::new(
                second.ident.span(),
                "an assertion block has at most one `#[reset]` field",
            ));
        }
    };
    if let Some(reset) = reset {
        check_port_type(reset, "Reset")?;
    }
    let inputs: Vec<&FieldSpec> = specs.iter().filter(|f| f.role == Role::Input).collect();
    let modports: Vec<&FieldSpec> = specs.iter().filter(|f| f.role == Role::Modport).collect();
    let constants: Vec<&FieldSpec> = specs.iter().filter(|f| f.role == Role::Constant).collect();

    let sig = signals_struct(&name);
    let bind = format_ident!("__VeraldAssertionBind{}", name);
    let mac = names_macro(&name);
    let block_name = name.to_string();

    let input_fields = inputs.iter().map(|f| {
        let (ident, ty) = (&f.ident, &f.ty);
        quote!(#ident: #ty)
    });
    let modport_fields = modports.iter().map(|f| {
        let (ident, ty) = (&f.ident, &f.ty);
        quote!(#ident: #ty)
    });
    let constant_fields = constants.iter().map(|f| {
        let (ident, ty) = (&f.ident, &f.ty);
        quote!(#ident: #ty)
    });
    let constant_reads = constants.iter().map(|f| {
        let (ident, ty, name) = (&f.ident, &f.ty, &f.name);
        let read = match &f.init {
            Some(default) => quote! {
                match #p::constants::find::<#ty>(&path)? {
                    ::core::option::Option::Some(value) => value,
                    ::core::option::Option::None => #default,
                }
            },
            None => quote!(#p::constants::get::<#ty>(&path)?),
        };
        let checks = f.ranges.iter().map(|r| {
            let (member, min, max) = (&r.member, &r.min, &r.max);
            let suffix: String = member.iter().map(|m| format!(".{}", m.unraw())).collect();
            quote! {
                #p::constants::check_range(
                    &::std::format!("{path}{}", #suffix),
                    &value #(.#member)*,
                    #min..=#max,
                )?;
            }
        });
        quote! {
            #ident: {
                let path = at(#name);
                let value: #ty = #read;
                #(#checks)*
                value
            }
        }
    });
    let bind_fields = inputs.iter().map(|f| {
        let (ident, ty) = (&f.ident, &f.ty);
        quote!(#ident: #p::InputVariable<#ty>)
    });
    let clock_name = &clock.name;
    let reset_bind = match reset {
        Some(reset) => {
            let name = &reset.name;
            quote!(::core::option::Option::Some(#p::Ports::reset_port(signals, &at(#name))?))
        }
        None => quote!(::core::option::Option::None),
    };
    let input_binds = inputs.iter().map(|f| {
        let (ident, ty, name) = (&f.ident, &f.ty, &f.name);
        quote! {
            #ident: {
                let path = at(#name);
                #p::InputVariable::<#ty>::bind(#p::Ports::input_port(signals, &path)?, &path)
                    .map_err(#p::HostError::from)?
            }
        }
    });
    let input_zeros = inputs.iter().map(|f| {
        let ident = &f.ident;
        quote!(#ident: ::core::default::Default::default())
    });
    let modport_binds = modports.iter().map(|f| {
        let (ident, ty, name) = (&f.ident, &f.ty, &f.name);
        quote! {
            #ident: <#ty as #p::Modport>::bind(&#p::Ports::modport(signals, &at(#name))?)
                .map_err(#p::HostError::from)?
        }
    });
    let samples = inputs
        .iter()
        .map(|f| {
            let (ident, name) = (&f.ident, &f.name);
            quote!(#p::load_variable(&self.__verald.#ident, &mut self.#ident, #name);)
        })
        .chain(modports.iter().map(|f| {
            let (ident, name) = (&f.ident, &f.name);
            quote!(#p::load_modport(&mut self.#ident, #name);)
        }));
    let input_only = modports.iter().map(|f| {
        let ty = &f.ty;
        quote! {
            const _: () = {
                fn __verald_input_only<T: #p::InputOnly>() {}
                let _ = __verald_input_only::<#ty>;
            };
        }
    });
    let names = inputs
        .iter()
        .chain(modports.iter())
        .chain(constants.iter())
        .map(|f| &f.ident)
        .collect::<Vec<_>>();
    // The constants and their ranges, for the impl's counts.
    let constant_names = constants.iter().map(|f| &f.ident);
    let constant_ranges = constants.iter().flat_map(|f| {
        f.ranges.iter().map(|r| {
            let (ident, member, min, max) = (&f.ident, &r.member, &r.min, &r.max);
            quote!(#ident #(.#member)* = #min..=#max)
        })
    });
    let sig_doc = format!("The signals of the assertion block [`{name}`], bound and sampled.");

    Ok(quote! {
        #item

        #[doc = #sig_doc]
        #[doc(hidden)]
        #vis struct #sig {
            #(#input_fields,)*
            #(#modport_fields,)*
            #(#constant_fields,)*
            __verald: #bind,
        }

        #[doc(hidden)]
        struct #bind {
            clock: #p::ClockPort,
            reset: ::core::option::Option<#p::ResetPort>,
            #(#bind_fields,)*
        }

        #(#input_only)*

        impl #a::AssertionSignals for #sig {
            const NAME: &'static str = #block_name;

            fn bind<S: #p::Ports + ?::core::marker::Sized>(
                signals: &S,
                path: &str,
            ) -> ::core::result::Result<Self, #p::HostError> {
                let at = |member: &str| -> ::std::string::String {
                    if path.is_empty() {
                        member.to_string()
                    } else {
                        ::std::format!("{path}.{member}")
                    }
                };
                let members = #bind {
                    clock: #p::Ports::clock_port(signals, &at(#clock_name))?,
                    reset: #reset_bind,
                    #(#input_binds,)*
                };
                ::core::result::Result::Ok(Self {
                    #(#input_zeros,)*
                    #(#modport_binds,)*
                    #(#constant_reads,)*
                    __verald: members,
                })
            }

            fn clock(&self) -> #p::ClockPort {
                self.__verald.clock
            }

            fn reset(&self) -> ::core::option::Option<#p::ResetPort> {
                self.__verald.reset
            }

            #[inline]
            fn sample(&mut self) {
                #(#samples)*
            }
        }

        #[doc(hidden)]
        #[allow(unused_macros)]
        macro_rules! #mac {
            ($($t:tt)*) => {
                #[#p::__assertions_impl(
                    signals(#(#names),*),
                    constants(#(#constant_names),*),
                    ranges(#(#constant_ranges),*)
                )]
                $($t)*
            };
        }
    })
}

/// What a method of the impl is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Helper,
    /// `#[check]`: a helper that may `check!`, called from hooks and other
    /// `#[check]` helpers.
    Check,
    Assert,
    OnClock,
    OnReset,
    /// `#[sequence]`: expanded where used, not a method.
    Sequence,
    /// `#[property]`: expanded where used, not a method.
    Property,
}

/// Removes the method's marker attribute and returns its kind.
fn take_kind(method: &mut ImplItemFn) -> syn::Result<Kind> {
    let mut kind = Kind::Helper;
    let mut rest = Vec::new();
    for attr in method.attrs.drain(..) {
        let this = if attr.path().is_ident("assert") {
            Some(Kind::Assert)
        } else if attr.path().is_ident("on_clock") {
            Some(Kind::OnClock)
        } else if attr.path().is_ident("on_reset") {
            Some(Kind::OnReset)
        } else if attr.path().is_ident("check") {
            Some(Kind::Check)
        } else if attr.path().is_ident("sequence") {
            Some(Kind::Sequence)
        } else if attr.path().is_ident("property") {
            Some(Kind::Property)
        } else if attr.path().is_ident("cover") {
            return Err(syn::Error::new(
                attr.span(),
                "`#[cover]` is not supported yet",
            ));
        } else {
            None
        };
        match this {
            Some(this) => {
                attr.meta.require_path_only()?;
                if kind != Kind::Helper {
                    return Err(syn::Error::new(attr.span(), "a method takes one marker"));
                }
                kind = this;
            }
            None => rest.push(attr),
        }
    }
    method.attrs = rest;
    Ok(kind)
}

/// Checks that a property or hook takes `&self` (`&mut self` for a hook)
/// and nothing else.
fn check_signature(method: &ImplItemFn, kind: Kind) -> syn::Result<()> {
    let (what, mutable) = match kind {
        Kind::Assert => ("a property takes `&self`", false),
        Kind::OnClock | Kind::OnReset => ("a hook takes `&mut self`", true),
        Kind::Helper | Kind::Check => return Ok(()),
        Kind::Sequence | Kind::Property => return check_named(method, kind),
    };
    let sig = &method.sig;
    let receiver_ok = matches!(
        sig.inputs.first(),
        Some(FnArg::Receiver(r)) if r.reference.is_some() && r.mutability.is_some() == mutable
    );
    if !receiver_ok || sig.inputs.len() != 1 {
        return Err(syn::Error::new(
            sig.span(),
            format!("{what} and nothing else"),
        ));
    }
    if !matches!(sig.output, syn::ReturnType::Default) {
        return Err(syn::Error::new(sig.output.span(), "it returns nothing"));
    }
    if sig.asyncness.is_some() || !sig.generics.params.is_empty() {
        return Err(syn::Error::new(sig.span(), "it is a plain method"));
    }
    Ok(())
}

/// Checks that a named sequence or property takes named parameters (no
/// `self`) and returns nothing, and that a sequence's body is one `seq!`.
fn check_named(method: &ImplItemFn, kind: Kind) -> syn::Result<()> {
    let sig = &method.sig;
    let what = if kind == Kind::Sequence {
        "a `#[sequence]`"
    } else {
        "a `#[property]`"
    };
    for input in &sig.inputs {
        match input {
            FnArg::Receiver(r) => {
                return Err(syn::Error::new(
                    r.span(),
                    format!("{what} takes no `self`: it is expanded where it is used"),
                ));
            }
            FnArg::Typed(t) => {
                if !matches!(&*t.pat, syn::Pat::Ident(i) if i.by_ref.is_none() && i.subpat.is_none())
                {
                    return Err(syn::Error::new(
                        t.pat.span(),
                        format!("{what}'s parameter is a name: `valid: bool`"),
                    ));
                }
            }
        }
    }
    if !matches!(sig.output, syn::ReturnType::Default) {
        return Err(syn::Error::new(sig.output.span(), "it returns nothing"));
    }
    if sig.asyncness.is_some() || !sig.generics.params.is_empty() {
        return Err(syn::Error::new(sig.span(), "it is a plain function"));
    }
    if kind == Kind::Sequence && sequence_body(method).is_none() {
        return Err(syn::Error::new(
            method.block.span(),
            "a `#[sequence]`'s body is one `seq!(..)`",
        ));
    }
    Ok(())
}

/// The tokens of a `#[sequence]`'s `seq!`.
fn sequence_body(method: &ImplItemFn) -> Option<TokenStream2> {
    let [stmt] = method.block.stmts.as_slice() else {
        return None;
    };
    let mac = match stmt {
        syn::Stmt::Macro(m) => &m.mac,
        syn::Stmt::Expr(syn::Expr::Macro(m), _) => &m.mac,
        _ => return None,
    };
    mac.path.is_ident("seq").then(|| mac.tokens.clone())
}

/// The impl's named sequences and properties, taken out of it.
fn take_named(item: &mut ItemImpl, kinds: &HashMap<String, Kind>) -> Named {
    let mut named = Named::default();
    item.items.retain(|impl_item| {
        let ImplItem::Fn(method) = impl_item else {
            return true;
        };
        let kind = kinds[&method.sig.ident.to_string()];
        if !matches!(kind, Kind::Sequence | Kind::Property) {
            return true;
        }
        let params: Vec<(Ident, Type)> = method
            .sig
            .inputs
            .iter()
            .filter_map(|input| match input {
                FnArg::Typed(t) => match &*t.pat {
                    syn::Pat::Ident(i) => Some((i.ident.clone(), (*t.ty).clone())),
                    _ => None,
                },
                FnArg::Receiver(_) => None,
            })
            .collect();
        let (body, map) = if kind == Kind::Sequence {
            (
                sequence_body(method).expect("checked"),
                &mut named.sequences,
            )
        } else {
            let block = &method.block;
            (quote!(#block), &mut named.properties)
        };
        let named_item = NamedItem {
            name: method.sig.ident.clone(),
            params,
            body,
        };
        map.insert(method.sig.ident.to_string(), named_item);
        false
    });
    // The properties taking time, to a fixed point (a call of one that
    // does takes time too).
    loop {
        let before = named.temporal.len();
        let found: Vec<String> = named
            .properties
            .iter()
            .filter(|(n, it)| {
                !named.temporal.contains(*n) && takes_time(it.body.clone(), &named.temporal)
            })
            .map(|(n, _)| n.clone())
            .collect();
        named.temporal.extend(found);
        if named.temporal.len() == before {
            break;
        }
    }
    named
}

/// What the struct's expansion tells the impl's: the bare names that are
/// signals or constants, the constants among them, and their ranges.
struct ImplArgs {
    names: Vec<String>,
    constants: Constants,
}

impl Parse for ImplArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut args = ImplArgs {
            names: Vec::new(),
            constants: Constants::default(),
        };
        while !input.is_empty() {
            let key: Ident = input.parse()?;
            let content;
            syn::parenthesized!(content in input);
            if key == "ranges" {
                let mut ranges = Vec::new();
                member_ranges(&content, &mut ranges)?;
                for r in ranges {
                    // One too wide for a count can be no count's.
                    if let (Ok(min), Ok(max)) = (r.min.base10_parse(), r.max.base10_parse()) {
                        args.constants.insert_range(&r.member, min, max);
                    }
                }
            } else {
                let names = Punctuated::<Ident, Token![,]>::parse_terminated(&content)?;
                for name in names {
                    if key == "constants" {
                        args.constants.insert(&name);
                    } else {
                        args.names.push(name.to_string());
                    }
                }
            }
            if !input.is_empty() {
                input.parse::<Token![,]>()?;
            }
        }
        Ok(args)
    }
}

pub(crate) fn assertions_impl(attr: TokenStream2, item: TokenStream2) -> syn::Result<TokenStream2> {
    let ImplArgs {
        names: signals,
        constants,
    } = syn::parse2(attr)?;
    let mut item: ItemImpl = syn::parse2(item)?;
    if let Some((_, path, _)) = &item.trait_ {
        return Err(syn::Error::new(
            path.span(),
            "`#[assertions]` goes on the block's own impl, not a trait's",
        ));
    }
    let Type::Path(ty) = &*item.self_ty else {
        return Err(syn::Error::new(
            item.self_ty.span(),
            "expected the block's type",
        ));
    };
    let name = ty.path.segments.last().expect("a path").ident.clone();
    let self_ty = item.self_ty.clone();
    let sig = signals_struct(&name);
    let a = assertion_crate();
    let s = signals_param();
    let h = history_param();
    let r = report_param();
    let state_ty = format_ident!("__VeraldState_{}", name);

    // The methods and their kinds, for calls between them.
    let mut kinds: HashMap<String, Kind> = HashMap::new();
    let mut methods: Vec<(Ident, Kind)> = Vec::new();
    for impl_item in &mut item.items {
        if let ImplItem::Fn(method) = impl_item {
            let kind = take_kind(method)?;
            check_signature(method, kind)?;
            kinds.insert(method.sig.ident.to_string(), kind);
            methods.push((method.sig.ident.clone(), kind));
        }
    }
    let mut named = take_named(&mut item, &kinds);
    named.constants = constants;

    let mut generated: Vec<ImplItemFn> = Vec::new();
    let mut items = TokenStream2::new();
    let mut states: Vec<(Ident, Ident, Ident)> = Vec::new();
    for impl_item in &mut item.items {
        let ImplItem::Fn(method) = impl_item else {
            continue;
        };
        let kind = kinds[&method.sig.ident.to_string()];
        match kind {
            Kind::Assert => {
                let Some(FnArg::Receiver(receiver)) = method.sig.inputs.first() else {
                    unreachable!("checked: a property takes `&self`");
                };
                let sf = receiver.self_token;
                let lowered =
                    property::lower(&name, &sig, &named, sf, &method.sig.ident, &method.block)?;
                let st = &lowered.state;
                method
                    .sig
                    .inputs
                    .push(syn::parse_quote!(#h: &#a::History<#sig>));
                method
                    .sig
                    .inputs
                    .push(syn::parse_quote!(__verald_st: &mut #st));
                method
                    .sig
                    .inputs
                    .push(syn::parse_quote!(#r: &#a::Report<'_>));
                method.block = lowered.block;
                // Arguments of named items are put in parentheses.
                method
                    .attrs
                    .push(syn::parse_quote!(#[allow(unused_parens)]));
                for m in lowered.methods {
                    generated.push(syn::parse2(m)?);
                }
                items.extend(lowered.items);
                states.push((method.sig.ident.clone(), lowered.state, lowered.finish));
            }
            Kind::OnClock | Kind::OnReset | Kind::Check => {
                rewrite::lower_checks(&mut method.block, &r)?;
                method
                    .sig
                    .inputs
                    .push(syn::parse_quote!(#h: &#a::History<#sig>));
                method
                    .sig
                    .inputs
                    .push(syn::parse_quote!(#r: &#a::Report<'_>));
            }
            Kind::Sequence | Kind::Property => unreachable!("taken out of the impl"),
            Kind::Helper => {
                method
                    .sig
                    .inputs
                    .push(syn::parse_quote!(#h: &#a::History<#sig>));
            }
        }
    }
    // The counts' checks when the block is bound.
    let count_checks = named.constants.take_checks();
    generated.push(syn::parse_quote! {
        #[doc(hidden)]
        fn __verald_check_counts(
            #h: &#a::History<#sig>,
        ) -> ::core::result::Result<(), ::std::string::String> {
            #(#count_checks)*
            ::core::result::Result::Ok(())
        }
    });
    let mut depth = 0;
    // A property's generated methods are its own.
    let all = item
        .items
        .iter_mut()
        .filter_map(|i| match i {
            ImplItem::Fn(m) => {
                let kind = kinds[&m.sig.ident.to_string()];
                Some((m, kind))
            }
            _ => None,
        })
        .chain(generated.iter_mut().map(|m| (m, Kind::Assert)));
    for (method, kind) in all {
        depth = depth.max(rewrite::rewrite_names(
            method,
            &signals,
            &named.constants,
            &kinds,
            kind,
        )?);
        // The current samples, as the names were rewritten to read them,
        // in a method given them.
        let takes_samples = method.sig.inputs.iter().any(|input| {
            matches!(input, FnArg::Typed(t) if matches!(&*t.pat, syn::Pat::Ident(i) if i.ident == h))
        });
        if takes_samples {
            method
                .block
                .stmts
                .insert(0, syn::parse_quote!(let #s = #a::History::now(#h);));
        }
    }
    item.items.extend(generated.into_iter().map(ImplItem::Fn));

    let checks = states
        .iter()
        .map(|(m, _, _)| quote!(self.#m(#h, &mut __verald_st.#m, #r);));
    let finishes = states
        .iter()
        .map(|(m, _, f)| quote!(self.#f(&mut __verald_st.#m, #r);));
    let state_fields = states.iter().map(|(m, ty, _)| quote!(#m: #ty));
    let on_clocks = methods
        .iter()
        .filter(|(_, k)| *k == Kind::OnClock)
        .map(|(m, _)| quote!(self.#m(#h, #r);));
    let on_resets = methods
        .iter()
        .filter(|(_, k)| *k == Kind::OnReset)
        .map(|(m, _)| quote!(self.#m(#h, #r);));

    Ok(quote! {
        #item

        #items

        #[doc(hidden)]
        #[allow(non_camel_case_types)]
        #[derive(::core::default::Default)]
        pub struct #state_ty {
            #(#state_fields,)*
        }

        impl #a::AssertionBlock for #self_ty {
            type Signals = #sig;
            type State = #state_ty;
            const PAST: usize = #depth;

            fn check_counts(
                #h: &#a::History<#sig>,
            ) -> ::core::result::Result<(), ::std::string::String> {
                Self::__verald_check_counts(#h)
            }

            #[inline]
            fn check(
                &self,
                __verald_st: &mut #state_ty,
                #h: &#a::History<#sig>,
                #r: &#a::Report<'_>,
            ) {
                #(#checks)*
            }

            #[inline]
            fn on_clock(&mut self, #h: &#a::History<#sig>, #r: &#a::Report<'_>) {
                #(#on_clocks)*
            }

            fn on_reset(&mut self, #h: &#a::History<#sig>, #r: &#a::Report<'_>) {
                #(#on_resets)*
            }

            fn finish(&self, __verald_st: &mut #state_ty, #r: &#a::Report<'_>) {
                #(#finishes)*
            }
        }
    })
}
