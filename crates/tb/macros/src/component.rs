//! `#[component(..)]` and `#[sequence(..)]`.

use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{Field, Fields, Ident, ImplItem, Item, ItemImpl, ItemStruct, Meta, Token, Type};

use crate::core;

const KINDS: &[(&str, &str)] = &[
    ("component", "Component"),
    ("test", "Test"),
    ("env", "Env"),
    ("agent", "Agent"),
    ("driver", "Driver"),
    ("monitor", "Monitor"),
    ("sequencer", "Sequencer"),
    ("scoreboard", "Scoreboard"),
    ("subscriber", "Subscriber"),
];

fn kind_variant(name: &Ident) -> syn::Result<Ident> {
    KINDS
        .iter()
        .find(|(k, _)| name == k)
        .map(|(_, v)| Ident::new(v, name.span()))
        .ok_or_else(|| {
            let kinds: Vec<&str> = KINDS.iter().map(|(k, _)| *k).collect();
            syn::Error::new(
                name.span(),
                format!("unknown kind `{name}`; one of {}", kinds.join(", ")),
            )
        })
}

/// The attribute's arguments: a kind, `passive`, or a generator
/// (`sequencer(item = ..)`).
struct Args {
    kind: Option<Ident>,
    passive: bool,
    /// A base test (`#[component(test, base)]`): no `run` needed, not
    /// registered itself.
    base: bool,
    sequencer: Option<SequencerArgs>,
    agent: Option<AgentArgs>,
    test: Option<TestArgs>,
}

/// `test(base = B, pre_run = P, run = R, post_run = Q)`: a test made from a
/// base test and scenarios.
struct TestArgs {
    base: Type,
    pre_run: Option<Step>,
    run: Option<Step>,
    post_run: Option<Step>,
}

/// How a test made from a base does a step, when not as the base does.
enum Step {
    /// `run = S`: the scenario `S`.
    Scenario(Box<Type>),
    /// `run`: the test's own method of the step's name.
    Method,
}

struct SequencerArgs {
    item: Type,
    response: Option<Type>,
    request: Option<Type>,
    /// The configuration's field holding a `DefaultSequence`.
    default_sequence: Option<Ident>,
    /// `default_build`: the `Component` generated too, its context the
    /// fields.
    default_build: bool,
}

struct AgentArgs {
    monitor: Type,
    sequencer: Type,
    driver: Type,
    reactive: bool,
    /// `default_build`: the `Component` generated too, the struct's own
    /// fields at their defaults.
    default_build: bool,
}

impl Parse for Args {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let metas = Punctuated::<Meta, Token![,]>::parse_terminated(input)?;
        let mut args = Args {
            kind: None,
            passive: false,
            base: false,
            sequencer: None,
            agent: None,
            test: None,
        };
        for meta in metas {
            match meta {
                Meta::Path(path) if path.is_ident("passive") => args.passive = true,
                Meta::Path(path) if path.is_ident("base") => args.base = true,
                Meta::Path(path) => {
                    let ident = path
                        .get_ident()
                        .cloned()
                        .ok_or_else(|| syn::Error::new(path.span(), "expected a kind"))?;
                    kind_variant(&ident)?;
                    if args.kind.replace(ident).is_some() {
                        return Err(syn::Error::new(path.span(), "one kind only"));
                    }
                }
                Meta::List(list) if list.path.is_ident("sequencer") => {
                    let mut item = None;
                    let mut response = None;
                    let mut request = None;
                    let mut default_sequence = None;
                    let mut default_build = false;
                    list.parse_nested_meta(|nested| {
                        if nested.path.is_ident("default_build") {
                            default_build = true;
                        } else if nested.path.is_ident("item") {
                            item = Some(nested.value()?.parse::<Type>()?);
                        } else if nested.path.is_ident("response") {
                            response = Some(nested.value()?.parse::<Type>()?);
                        } else if nested.path.is_ident("request") {
                            request = Some(nested.value()?.parse::<Type>()?);
                        } else if nested.path.is_ident("default_sequence") {
                            default_sequence = Some(nested.value()?.parse::<Ident>()?);
                        } else {
                            return Err(nested.error(
                                "expected `item = ..`, `response = ..`, `request = ..`, \
                                 `default_sequence = ..` or `default_build`",
                            ));
                        }
                        Ok(())
                    })?;
                    let item =
                        item.ok_or_else(|| syn::Error::new(list.span(), "`item = ..` is needed"))?;
                    args.kind = Some(Ident::new("sequencer", list.path.span()));
                    args.sequencer = Some(SequencerArgs {
                        item,
                        response,
                        request,
                        default_sequence,
                        default_build,
                    });
                }
                Meta::List(list) if list.path.is_ident("agent") => {
                    let (mut monitor, mut sequencer, mut driver) = (None, None, None);
                    let mut reactive = false;
                    let mut default_build = false;
                    list.parse_nested_meta(|nested| {
                        if nested.path.is_ident("monitor") {
                            monitor = Some(nested.value()?.parse::<Type>()?);
                        } else if nested.path.is_ident("sequencer") {
                            sequencer = Some(nested.value()?.parse::<Type>()?);
                        } else if nested.path.is_ident("driver") {
                            driver = Some(nested.value()?.parse::<Type>()?);
                        } else if nested.path.is_ident("reactive") {
                            reactive = true;
                        } else if nested.path.is_ident("default_build") {
                            default_build = true;
                        } else {
                            return Err(nested.error(
                                "expected `monitor = ..`, `sequencer = ..`, `driver = ..`, \
                                 `reactive` or `default_build`",
                            ));
                        }
                        Ok(())
                    })?;
                    let need = |t: Option<Type>, what: &str| {
                        t.ok_or_else(|| {
                            syn::Error::new(list.span(), format!("`{what} = ..` is needed"))
                        })
                    };
                    args.kind = Some(Ident::new("agent", list.path.span()));
                    args.agent = Some(AgentArgs {
                        monitor: need(monitor, "monitor")?,
                        sequencer: need(sequencer, "sequencer")?,
                        driver: need(driver, "driver")?,
                        reactive,
                        default_build,
                    });
                }
                Meta::List(list) if list.path.is_ident("test") => {
                    let mut base = None;
                    let (mut pre_run, mut run, mut post_run) = (None, None, None);
                    list.parse_nested_meta(|nested| {
                        if nested.path.is_ident("base") {
                            base = Some(nested.value()?.parse::<Type>()?);
                            return Ok(());
                        }
                        let slot = if nested.path.is_ident("pre_run") {
                            &mut pre_run
                        } else if nested.path.is_ident("run") {
                            &mut run
                        } else if nested.path.is_ident("post_run") {
                            &mut post_run
                        } else {
                            return Err(nested.error(
                                "expected `base = ..`, and `pre_run`, `run` or `post_run`, \
                                 each `= Scenario` or alone (the test's own method)",
                            ));
                        };
                        *slot = Some(if nested.input.peek(Token![=]) {
                            Step::Scenario(Box::new(nested.value()?.parse::<Type>()?))
                        } else {
                            Step::Method
                        });
                        Ok(())
                    })?;
                    let base =
                        base.ok_or_else(|| syn::Error::new(list.span(), "`base = ..` is needed"))?;
                    args.kind = Some(Ident::new("test", list.path.span()));
                    args.test = Some(TestArgs {
                        base,
                        pre_run,
                        run,
                        post_run,
                    });
                }
                other => return Err(syn::Error::new(other.span(), "unexpected argument")),
            }
        }
        Ok(args)
    }
}

pub(crate) fn component(attr: TokenStream2, item: TokenStream2) -> syn::Result<TokenStream2> {
    let args: Args = syn::parse2(attr)?;
    match syn::parse2::<Item>(item)? {
        Item::Struct(item) => on_struct(args, item),
        Item::Impl(item) => on_impl(args, item),
        other => Err(syn::Error::new(
            other.span(),
            "`#[component]` goes on a component's struct and on its `impl Component`",
        )),
    }
}

/// Removes `#[context]` from the fields; returns the field it marked.
fn take_context(item: &mut ItemStruct) -> syn::Result<Option<(Ident, Type)>> {
    let mut found = None;
    if let Fields::Named(fields) = &mut item.fields {
        for field in fields.named.iter_mut() {
            let before = field.attrs.len();
            field.attrs.retain(|a| !a.path().is_ident("context"));
            if field.attrs.len() != before {
                let ident = field.ident.clone().expect("named");
                if found.replace((ident, field.ty.clone())).is_some() {
                    return Err(syn::Error::new(field.span(), "one `#[context]` field only"));
                }
            }
        }
    }
    Ok(found)
}

/// `HasContext` for the `#[context]` field, an `InstanceContext<C, S>` (or an
/// alias of one).
fn has_context(
    name: &Ident,
    generics: &syn::Generics,
    context: &Option<(Ident, Type)>,
) -> syn::Result<TokenStream2> {
    let Some((field, ty)) = context else {
        return Ok(quote!());
    };
    let core = core();
    let parts = quote!(<#ty as #core::__private::ContextParts>);
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
    Ok(quote! {
        impl #impl_generics #core::HasContext for #name #ty_generics #where_clause {
            type Config = #parts::Config;
            type Status = #parts::Status;
            fn context(&self) -> &#core::InstanceContext<Self::Config, Self::Status> {
                &self.#field
            }
        }
    })
}

fn on_struct(args: Args, mut item: ItemStruct) -> syn::Result<TokenStream2> {
    if args.passive {
        return Err(syn::Error::new(
            Span::call_site(),
            "`passive` goes on the `impl Component`, where `run` is",
        ));
    }
    let kind = args
        .kind
        .clone()
        .ok_or_else(|| syn::Error::new(item.ident.span(), "`#[component(..)]` needs a kind"))?;
    let variant = kind_variant(&kind)?;
    if args.base && kind != "test" {
        return Err(syn::Error::new(
            kind.span(),
            "`base` marks a base test: `#[component(test, base)]`",
        ));
    }
    if kind == "sequencer" && args.sequencer.is_none() {
        return Err(syn::Error::new(
            kind.span(),
            "a sequencer's struct takes its items: `#[component(sequencer(item = ..))]`",
        ));
    }
    let core = core();
    let name = item.ident.clone();
    let generics = item.generics.clone();
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
    let context = take_context(&mut item)?;
    let has_context = has_context(&name, &generics, &context)?;
    let ports = port_impls(&name, &generics, &mut item)?;
    let base = args.base;
    let declared = quote! {
        impl #impl_generics #core::__private::DeclaredKind for #name #ty_generics #where_clause {
            const KIND: #core::Kind = #core::Kind::#variant;
            const BASE: bool = #base;
        }
    };
    if let Some(agent) = args.agent {
        return agent_struct(item, agent, declared, quote!(#has_context #ports));
    }
    if let Some(test) = args.test {
        return test_struct(item, test, declared);
    }
    // A test is the target of its own specs; one not a base may be
    // registered.
    let registrable = (kind == "test" && !base).then(|| {
        quote! {
            impl #impl_generics #core::__private::Registrable for #name #ty_generics #where_clause {}
        }
    });
    let spec_target = (kind == "test").then(|| {
        quote! {
            #registrable
            impl #impl_generics #core::__private::SpecTarget for #name #ty_generics #where_clause {
                type Target = Self;
                fn __target(&mut self) -> &mut Self {
                    self
                }
                fn __config(
                    config: &mut <Self as #core::Component>::Context,
                ) -> &mut <Self as #core::Component>::Context {
                    config
                }
            }
        }
    });
    match args.sequencer {
        None => Ok(quote! {
            #item
            #declared
            #has_context
            #ports
            #spec_target
        }),
        Some(sequencer) => sequencer_struct(item, sequencer, declared, quote!(#has_context #ports)),
    }
}

/// The type arguments of a field's type: `[T]` of `AnalysisPort<T>`.
fn type_args(ty: &Type) -> Vec<Type> {
    let Type::Path(p) = ty else { return Vec::new() };
    let Some(seg) = p.path.segments.last() else {
        return Vec::new();
    };
    match &seg.arguments {
        syn::PathArguments::AngleBracketed(a) => a
            .args
            .iter()
            .filter_map(|a| match a {
                syn::GenericArgument::Type(t) => Some(t.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Removes the marker `attr` from the fields; returns the field it marked.
fn take_marked(item: &mut ItemStruct, attr: &str) -> syn::Result<Option<(Ident, Type)>> {
    let mut found = None;
    if let Fields::Named(fields) = &mut item.fields {
        for field in fields.named.iter_mut() {
            let before = field.attrs.len();
            field.attrs.retain(|a| !a.path().is_ident(attr));
            if field.attrs.len() != before {
                let ident = field.ident.clone().expect("named");
                if found.replace((ident, field.ty.clone())).is_some() {
                    return Err(syn::Error::new(
                        field.span(),
                        format!("one `#[{attr}]` field only"),
                    ));
                }
            }
        }
    }
    Ok(found)
}

/// `MonitorPort`, `RequestPort` and `DriverPort` from the fields marked
/// `#[analysis_port]`, `#[request_port]` and `#[seq_item_port]`.
fn port_impls(
    name: &Ident,
    generics: &syn::Generics,
    item: &mut ItemStruct,
) -> syn::Result<TokenStream2> {
    let core = core();
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
    let mut out = TokenStream2::new();
    if let Some((field, ty)) = take_marked(item, "analysis_port")? {
        let t = type_args(&ty).into_iter().next().ok_or_else(|| {
            syn::Error::new(ty.span(), "an `#[analysis_port]` is an `AnalysisPort<T>`")
        })?;
        out.extend(quote! {
            impl #impl_generics #core::MonitorPort for #name #ty_generics #where_clause {
                type Item = #t;
                fn analysis_port(&self) -> #core::AnalysisPort<#t> {
                    self.#field.clone()
                }
            }
        });
    }
    if let Some((field, ty)) = take_marked(item, "request_port")? {
        let t = type_args(&ty).into_iter().next().ok_or_else(|| {
            syn::Error::new(ty.span(), "a `#[request_port]` is an `AnalysisPort<T>`")
        })?;
        out.extend(quote! {
            impl #impl_generics #core::RequestPort for #name #ty_generics #where_clause {
                type Request = #t;
                fn request_port(&self) -> #core::AnalysisPort<#t> {
                    self.#field.clone()
                }
            }
        });
    }
    if let Some((field, ty)) = take_marked(item, "seq_item_port")? {
        let mut args = type_args(&ty).into_iter();
        let req = args.next().ok_or_else(|| {
            syn::Error::new(
                ty.span(),
                "a `#[seq_item_port]` is a `SeqItemPort<Req, Rsp>`",
            )
        })?;
        let rsp = args.next().unwrap_or_else(|| req.clone());
        out.extend(quote! {
            impl #impl_generics #core::DriverPort for #name #ty_generics #where_clause {
                type Item = #req;
                type Response = #rsp;
                fn seq_item_port(&mut self) -> &mut #core::SeqItemPort<#req, #rsp> {
                    &mut self.#field
                }
            }
        });
    }
    Ok(out)
}

/// An agent's parts and accessors: its fields `monitor`, `sequencer` and
/// `driver`, its `context`, and `create_agent_components`, which makes the
/// driver when active, the sequencer when active or asked for when passive,
/// and the connections. Its `build` is the author's (`#[component(agent)]`
/// on the impl), or with `default_build` generated: the parts and the
/// struct's own fields at their defaults.
fn agent_struct(
    mut item: ItemStruct,
    args: AgentArgs,
    declared: TokenStream2,
    extra: TokenStream2,
) -> syn::Result<TokenStream2> {
    let core = core();
    let name = item.ident.clone();
    let generics = item.generics.clone();
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
    let vis = item.vis.clone();
    let AgentArgs {
        monitor,
        sequencer,
        driver,
        reactive,
        default_build,
    } = args;
    let Fields::Named(fields) = &mut item.fields else {
        return Err(syn::Error::new(
            item.span(),
            "an agent is a struct with named fields",
        ));
    };
    let user: Vec<Ident> = fields
        .named
        .iter()
        .map(|f| f.ident.clone().expect("named"))
        .collect();
    fields.named.push(syn::parse_quote! {
        /// The monitor, always there.
        pub monitor: #core::Instance<#monitor>
    });
    fields.named.push(syn::parse_quote! {
        /// The sequencer, when active (or kept when passive).
        pub sequencer: #core::OptInstance<#sequencer>
    });
    fields.named.push(syn::parse_quote! {
        /// The driver, when active.
        pub driver: #core::OptInstance<#driver>
    });
    fields.named.push(syn::parse_quote! {
        /// The agent's context, which its parts share.
        context: <#monitor as #core::Component>::Context
    });
    let reactive_connect = reactive.then(|| {
        quote! {
            // Only when active, as tue: a passive agent's sequencer has no
            // driver to answer through.
            if let (true, ::core::option::Option::Some(sequencer)) = (active, &sequencer) {
                let fifo = #core::ReactiveSequencer::__requests(&**sequencer).clone();
                #core::RequestPort::request_port(&*monitor).connect_export(&fifo.export());
            }
        }
    });
    let component = default_build.then(|| {
        quote! {
            impl #impl_generics #core::Component for #name #ty_generics #where_clause {
                type Context = <#monitor as #core::Component>::Context;
                const KIND: #core::Kind = #core::Kind::Agent;
                const PASSIVE: bool = true;

                fn build(
                    scope: &#core::Scope,
                    context: Self::Context,
                ) -> ::core::result::Result<Self, #core::__private::TestError> {
                    let (monitor, sequencer, driver) =
                        Self::create_agent_components(scope, &context)?;
                    ::core::result::Result::Ok(#name {
                        #(#user: ::core::default::Default::default(),)*
                        monitor,
                        sequencer,
                        driver,
                        context,
                    })
                }
            }
        }
    });
    Ok(quote! {
        #item
        #declared
        #extra
        #component

        impl #impl_generics #name #ty_generics #where_clause {
            /// Makes the agent's monitor, sequencer and driver from its
            /// context, and connects them: the driver when active, the
            /// sequencer when active or kept when passive.
            #vis fn create_agent_components(
                scope: &#core::Scope,
                context: &<#monitor as #core::Component>::Context,
            ) -> ::core::result::Result<
                (
                    #core::Instance<#monitor>,
                    #core::OptInstance<#sequencer>,
                    #core::OptInstance<#driver>,
                ),
                #core::__private::TestError,
            > {
                use #core::__private::AgentContext as _;
                let active = context.active();
                let monitor = scope.create_instance::<#monitor>("monitor", context.clone())?;
                let sequencer = scope.create_instance_if::<#sequencer>(
                    active || context.passive_sequencer(),
                    "sequencer",
                    context.clone(),
                )?;
                let mut driver =
                    scope.create_instance_if::<#driver>(active, "driver", context.clone())?;
                if let (
                    ::core::option::Option::Some(driver),
                    ::core::option::Option::Some(sequencer),
                ) = (&mut driver, &sequencer)
                {
                    #core::DriverPort::seq_item_port(&mut **driver).connect(&sequencer.handle());
                }
                #reactive_connect
                ::core::result::Result::Ok((monitor, sequencer, driver))
            }

            /// The sequencer's handle, for sequences to start on. Panics on a
            /// passive agent with no sequencer.
            #vis fn sequencer_handle(&self) -> #core::SequencerHandle<#sequencer> {
                self.sequencer
                    .as_ref()
                    .expect("a passive agent has no sequencer")
                    .handle()
            }

            /// The monitor's analysis port.
            #vis fn analysis_port(
                &self,
            ) -> #core::AnalysisPort<<#monitor as #core::MonitorPort>::Item> {
                #core::MonitorPort::analysis_port(&*self.monitor)
            }

            /// The agent's context, which its parts share.
            #vis fn context(&self) -> &<#monitor as #core::Component>::Context {
                &self.context
            }
        }
    })
}

/// The hidden field of a sequencer: its core, and a reactive one's
/// requests.
const SEQUENCER_FIELD: &str = "__verald_sequencer";

/// A sequencer: its core, `Sequencer`, and what its `Component` forwards to
/// (`__verald_attach`, `__verald_default_task`, `__verald_unbound`). Its
/// `build` is the author's (`#[component(sequencer)]` on the impl), or
/// with `default_build` generated from its fields (one field: that field;
/// several: a tuple, in order).
fn sequencer_struct(
    mut item: ItemStruct,
    args: SequencerArgs,
    declared: TokenStream2,
    has_context: TokenStream2,
) -> syn::Result<TokenStream2> {
    let core = core();
    let name = item.ident.clone();
    let generics = item.generics.clone();
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
    let hidden = format_ident!("{SEQUENCER_FIELD}");
    let SequencerArgs {
        item: req,
        response,
        request,
        default_sequence,
        default_build,
    } = args;
    // The default sequence its configuration carries, read through its
    // `#[context]`.
    let default = match &default_sequence {
        Some(field) => quote! {
            ::core::option::Option::Some(
                #core::HasContext::context(&*this.borrow()).config().#field.clone(),
            )
        },
        None => quote!(::core::option::Option::None),
    };
    let rsp = response.map_or(quote!(#req), |r| quote!(#r));
    let Fields::Named(fields) = &mut item.fields else {
        return Err(syn::Error::new(
            item.span(),
            "a sequencer is a struct with named fields",
        ));
    };
    let user: Vec<Field> = fields.named.iter().cloned().collect();
    // One field, so that an author's `build` needs one initializer, which
    // `#[component(sequencer)]` on the impl adds.
    let (hidden_ty, reactive) = match &request {
        Some(request) => (
            quote!((#core::__private::SequencerCore<#req, #rsp>, #core::AnalysisFifo<#request>)),
            quote! {
                impl #impl_generics #core::ReactiveSequencer for #name #ty_generics #where_clause {
                    type Request = #request;
                    fn __requests(&self) -> &#core::AnalysisFifo<#request> {
                        &self.#hidden.1
                    }
                }
            },
        ),
        None => (
            quote!((#core::__private::SequencerCore<#req, #rsp>,)),
            quote!(),
        ),
    };
    fields.named.push(syn::parse_quote! {
        #[doc(hidden)]
        #hidden: #hidden_ty
    });
    let idents: Vec<&Ident> = user.iter().map(|f| f.ident.as_ref().unwrap()).collect();
    let types: Vec<&Type> = user.iter().map(|f| &f.ty).collect();
    let unbound = user.iter().filter_map(|f| {
        let ident = f.ident.as_ref().unwrap();
        let text = ident.to_string();
        let last = match &f.ty {
            Type::Path(p) => p.path.segments.last().map(|s| s.ident.to_string()),
            _ => None,
        };
        (last.as_deref() == Some("SequencerHandle")).then(|| {
            quote! {
                if !self.#ident.is_bound() {
                    unbound.push(#text);
                }
            }
        })
    });
    let component = default_build.then(|| {
        let (context_ty, pattern) = match idents.len() {
            0 => (quote!(()), quote!(())),
            1 => {
                let (t, i) = (types[0], idents[0]);
                (quote!(#t), quote!(#i))
            }
            _ => (quote!((#(#types,)*)), quote!((#(#idents,)*))),
        };
        let forwards = sequencer_forwards();
        quote! {
            impl #impl_generics #core::Component for #name #ty_generics #where_clause {
                type Context = #context_ty;
                const KIND: #core::Kind = #core::Kind::Sequencer;
                const PASSIVE: bool = true;

                fn build(
                    _scope: &#core::Scope,
                    #pattern: #context_ty,
                ) -> ::core::result::Result<Self, #core::__private::TestError> {
                    ::core::result::Result::Ok(#name {
                        #(#idents,)*
                        #hidden: ::core::default::Default::default(),
                    })
                }

                #forwards
            }
        }
    });
    Ok(quote! {
        #item
        #declared
        #has_context

        #reactive

        impl #impl_generics #core::Sequencer for #name #ty_generics #where_clause {
            type Item = #req;
            type Response = #rsp;
            fn __core(&self) -> &#core::__private::SequencerCore<#req, #rsp> {
                &self.#hidden.0
            }
        }

        impl #impl_generics #name #ty_generics #where_clause {
            #[doc(hidden)]
            fn __verald_attach(
                this: &::std::rc::Rc<::core::cell::RefCell<Self>>,
                path: &::std::rc::Rc<str>,
            ) {
                #core::__private::attach_sequencer(this, path, #default);
            }

            #[doc(hidden)]
            fn __verald_default_task(
                &mut self,
            ) -> ::core::option::Option<#core::__private::TaskFuture> {
                self.#hidden.0.take_default()
            }

            #[doc(hidden)]
            fn __verald_unbound(&self) -> ::std::vec::Vec<&'static str> {
                #[allow(unused_mut)]
                let mut unbound = ::std::vec::Vec::new();
                #(#unbound)*
                unbound
            }
        }

        #component
    })
}

/// A sequencer's `Component` methods that forward to what its struct's
/// attribute generated.
fn sequencer_forwards() -> TokenStream2 {
    let core = core();
    quote! {
        fn __attach(
            this: &::std::rc::Rc<::core::cell::RefCell<Self>>,
            path: &::std::rc::Rc<str>,
        ) {
            Self::__verald_attach(this, path);
        }

        fn __default_task(&mut self) -> ::core::option::Option<#core::__private::TaskFuture> {
            self.__verald_default_task()
        }

        fn __unbound(&self) -> ::std::vec::Vec<&'static str> {
            self.__verald_unbound()
        }
    }
}

/// Adds the sequencer's hidden field to the struct expressions of its
/// `build` that name it (`Self { .. }` or `Name { .. }`) and take no
/// `..rest`.
struct FillSequencer<'a> {
    name: &'a Ident,
}

impl syn::visit_mut::VisitMut for FillSequencer<'_> {
    fn visit_expr_struct_mut(&mut self, expr: &mut syn::ExprStruct) {
        syn::visit_mut::visit_expr_struct_mut(self, expr);
        let names_it = expr
            .path
            .segments
            .last()
            .is_some_and(|s| s.ident == "Self" || s.ident == *self.name);
        if names_it && expr.rest.is_none() {
            let hidden = format_ident!("{SEQUENCER_FIELD}");
            if !expr.fields.empty_or_trailing() {
                expr.fields.push_punct(Default::default());
            }
            expr.fields.push(syn::parse_quote! {
                #hidden: ::core::default::Default::default()
            });
        }
    }
}

/// A test made from a base test and scenarios: the base in a field, and a
/// `Component` and `Test` forwarding to it, except for the steps given a
/// scenario. The struct's own fields start at their defaults.
fn test_struct(
    mut item: ItemStruct,
    args: TestArgs,
    declared: TokenStream2,
) -> syn::Result<TokenStream2> {
    let core = core();
    let name = item.ident.clone();
    let generics = item.generics.clone();
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
    let TestArgs {
        base,
        pre_run,
        run,
        post_run,
    } = args;
    let user: Vec<Ident> = match &mut item.fields {
        Fields::Named(fields) => {
            let user = fields
                .named
                .iter()
                .map(|f| f.ident.clone().expect("named"))
                .collect();
            fields.named.push(syn::parse_quote! {
                /// The base test, which the steps without a scenario run.
                pub base: #base
            });
            user
        }
        _ => {
            return Err(syn::Error::new(
                item.span(),
                "a test made from a base is a struct with named fields (`{}` when none)",
            ));
        }
    };
    // A step's scenario, the test's own method (an inherent method, which
    // `<Name>::step` finds before the trait's), or the base's.
    let step = |given: Option<Step>, method: &str, fallback: TokenStream2| match given {
        Some(Step::Scenario(scenario)) => quote! {
            #core::Scenario::body(
                &mut <#scenario as ::core::default::Default>::default(),
                &mut self.base,
                run_context,
            )
            .await
        },
        Some(Step::Method) => {
            let method = Ident::new(method, Span::call_site());
            quote!(<#name #ty_generics>::#method(self, run_context).await)
        }
        None => fallback,
    };
    let pre_run = step(
        pre_run,
        "pre_run",
        quote!(#core::Test::pre_run(&mut self.base, run_context).await),
    );
    let run = step(
        run,
        "run",
        quote!(#core::Component::run(&mut self.base, run_context).await),
    );
    let post_run = step(
        post_run,
        "post_run",
        quote!(#core::Test::post_run(&mut self.base, run_context).await),
    );
    Ok(quote! {
        #item
        #declared

        impl #impl_generics #core::Component for #name #ty_generics #where_clause {
            type Context = <#base as #core::Component>::Context;
            const KIND: #core::Kind = #core::Kind::Test;

            fn build(
                scope: &#core::Scope,
                context: Self::Context,
            ) -> ::core::result::Result<Self, #core::__private::TestError> {
                ::core::result::Result::Ok(#name {
                    #(#user: ::core::default::Default::default(),)*
                    base: <#base as #core::Component>::build(scope, context)?,
                })
            }

            async fn run(
                &mut self,
                run_context: &mut #core::RunContext,
            ) -> ::core::result::Result<(), #core::__private::TestError> {
                #run
            }

            fn check(&mut self, check_context: &mut #core::CheckContext) {
                #core::Component::check(&mut self.base, check_context)
            }

            fn report(&self, report_context: &#core::ReportContext) {
                #core::Component::report(&self.base, report_context)
            }

            fn __default_task(
                &mut self,
            ) -> ::core::option::Option<#core::__private::TaskFuture> {
                #core::Component::__default_task(&mut self.base)
            }

            fn __unbound(&self) -> ::std::vec::Vec<&'static str> {
                #core::Component::__unbound(&self.base)
            }
        }

        impl #impl_generics #core::Test for #name #ty_generics #where_clause {
            fn setup(
                setup_context: &mut #core::SetupContext,
            ) -> ::core::result::Result<Self::Context, #core::__private::TestError> {
                <#base as #core::Test>::setup(setup_context)
            }

            async fn pre_run(
                &mut self,
                run_context: &mut #core::RunContext,
            ) -> ::core::result::Result<(), #core::__private::TestError> {
                #pre_run
            }

            async fn post_run(
                &mut self,
                run_context: &mut #core::RunContext,
            ) -> ::core::result::Result<(), #core::__private::TestError> {
                #post_run
            }
        }

        impl #impl_generics #core::__private::Registrable for #name #ty_generics #where_clause {}

        /// Its specs are written for the base.
        impl #impl_generics #core::__private::SpecTarget for #name #ty_generics #where_clause {
            type Target = <#base as #core::__private::SpecTarget>::Target;
            fn __target(&mut self) -> &mut Self::Target {
                #core::__private::SpecTarget::__target(&mut self.base)
            }
            fn __config(
                config: &mut <Self as #core::Component>::Context,
            ) -> &mut <Self::Target as #core::Component>::Context {
                <#base as #core::__private::SpecTarget>::__config(config)
            }
        }

        impl #impl_generics ::core::ops::Deref for #name #ty_generics #where_clause {
            type Target = #base;
            fn deref(&self) -> &#base {
                &self.base
            }
        }

        impl #impl_generics ::core::ops::DerefMut for #name #ty_generics #where_clause {
            fn deref_mut(&mut self) -> &mut #base {
                &mut self.base
            }
        }
    })
}

fn has_fn(item: &ItemImpl, name: &str) -> bool {
    item.items
        .iter()
        .any(|i| matches!(i, ImplItem::Fn(f) if f.sig.ident == name))
}

fn on_impl(args: Args, mut item: ItemImpl) -> syn::Result<TokenStream2> {
    if args.test.is_some() {
        return Err(syn::Error::new(
            Span::call_site(),
            "a test made from a base is generated whole: \
             `#[component(test(base = ..))]` goes on its struct only",
        ));
    }
    if args.sequencer.is_some() || args.agent.is_some() {
        return Err(syn::Error::new(
            Span::call_site(),
            "the parts of a sequencer or an agent go on its struct: \
             `#[component(sequencer)]` or `#[component(agent)]` on the impl",
        ));
    }
    let kind = args
        .kind
        .ok_or_else(|| syn::Error::new(Span::call_site(), "`#[component(..)]` needs a kind"))?;
    let variant = kind_variant(&kind)?;
    let core = core();
    let self_ty = item.self_ty.clone();
    let has_run = has_fn(&item, "run");
    // A sequencer is passive: sequences reach it during the run phase.
    let sequencer = kind == "sequencer";
    if sequencer && has_run {
        return Err(syn::Error::new(
            item.span(),
            "a sequencer has no `run`: its sequences reach it during the run phase",
        ));
    }
    if args.passive && has_run {
        return Err(syn::Error::new(
            item.span(),
            "a passive component has no `run`: ports write to it during the run phase",
        ));
    }
    if args.base && kind != "test" {
        return Err(syn::Error::new(
            kind.span(),
            "`base` marks a base test: `#[component(test, base)]`",
        ));
    }
    if kind == "test" && !has_run && !args.base {
        return Err(syn::Error::new(
            item.self_ty.span(),
            "a test needs a `run`: the run phase ends when it returns \
             (a base test, which tests made from it give one, is `#[component(test, base)]`)",
        ));
    }
    if !args.passive && !has_run && !args.base && !sequencer {
        return Err(syn::Error::new(
            item.self_ty.span(),
            format!("a component with no `run` is passive: write `#[component({kind}, passive)]`"),
        ));
    }
    // A test's own steps (`setup`, `pre_run`, `post_run`) written in the
    // same impl go to a generated `impl Test`, so the whole test reads in
    // one place.
    let test_impl = if kind == "test" {
        let steps = ["setup", "pre_run", "post_run"];
        let (moved, kept): (Vec<ImplItem>, Vec<ImplItem>) = item
            .items
            .drain(..)
            .partition(|i| matches!(i, ImplItem::Fn(f) if steps.iter().any(|s| f.sig.ident == s)));
        item.items = kept;
        let has_setup = moved
            .iter()
            .any(|i| matches!(i, ImplItem::Fn(f) if f.sig.ident == "setup"));
        if !moved.is_empty() && !has_setup {
            return Err(syn::Error::new(
                item.self_ty.span(),
                "a test with `pre_run` or `post_run` in its impl needs its `setup` there too",
            ));
        }
        (!moved.is_empty()).then(|| {
            let (impl_generics, _, where_clause) = item.generics.split_for_impl();
            quote! {
                impl #impl_generics #core::Test for #self_ty #where_clause {
                    #(#moved)*
                }
            }
        })
    } else {
        None
    };
    // A sequencer's `build` is given its hidden field, and its `Component`
    // the methods its struct's attribute generated.
    if sequencer {
        let Type::Path(path) = &*self_ty else {
            return Err(syn::Error::new(
                self_ty.span(),
                "a sequencer is named by a path",
            ));
        };
        let name = path.path.segments.last().expect("a path").ident.clone();
        for impl_item in &mut item.items {
            if let ImplItem::Fn(f) = impl_item
                && f.sig.ident == "build"
            {
                syn::visit_mut::VisitMut::visit_block_mut(
                    &mut FillSequencer { name: &name },
                    &mut f.block,
                );
            }
        }
        let forwards = sequencer_forwards();
        let forwards: ItemImpl = syn::parse_quote!(impl X { #forwards });
        item.items.extend(forwards.items);
    }
    let passive = args.passive || sequencer;
    let message = format!("the kind on the impl (`{kind}`) differs from the one on the struct");
    let declared = quote!(<#self_ty as #core::__private::DeclaredKind>);
    let kind_check = quote! {
        ::core::assert!(#declared::KIND as u8 == #core::Kind::#variant as u8, #message)
    };
    let base = args.base;
    let base_message = "`base` is on one of the struct and the impl only: mark both";
    let base_check = quote!(::core::assert!(#declared::BASE == #base, #base_message));
    let generic = !item.generics.params.is_empty();
    // A generic component's kinds are checked where its `KIND` is evaluated,
    // since a free constant cannot name its parameters.
    let kind_value = if generic {
        quote!({ #kind_check; #base_check; #core::Kind::#variant })
    } else {
        quote!(#core::Kind::#variant)
    };
    item.items.push(syn::parse_quote! {
        const KIND: #core::Kind = #kind_value;
    });
    item.items.push(syn::parse_quote! {
        const PASSIVE: bool = #passive;
    });
    let checks = (!generic).then(|| {
        let check = format_ident!("__VERALD_KIND_CHECK");
        let base_check_name = format_ident!("__VERALD_BASE_CHECK");
        quote! {
            const _: () = {
                #[allow(non_upper_case_globals, dead_code)]
                const #check: () = #kind_check;
                #[allow(non_upper_case_globals, dead_code)]
                const #base_check_name: () = #base_check;
            };
        }
    });
    Ok(quote! {
        #item

        #test_impl

        #checks
    })
}

/// `#[sequence(sequencer = S, base = B, proxy)]`.
struct SequenceArgs {
    sequencer: Type,
    base: Option<Type>,
    /// A sequence with no body, started when made.
    proxy: bool,
}

/// The types are parsed as types, not as a `Meta`'s expressions, so that
/// they may have arguments (`sequencer = BusSequencer<P>`).
fn sequence_args(attr: TokenStream2) -> syn::Result<SequenceArgs> {
    let (mut sequencer, mut base, mut proxy) = (None, None, false);
    let parser = syn::meta::parser(|meta| {
        if meta.path.is_ident("proxy") {
            proxy = true;
        } else if meta.path.is_ident("sequencer") {
            sequencer = Some(meta.value()?.parse::<Type>()?);
        } else if meta.path.is_ident("base") {
            base = Some(meta.value()?.parse::<Type>()?);
        } else {
            return Err(meta.error("expected `sequencer = ..`, `base = ..` or `proxy`"));
        }
        Ok(())
    });
    syn::parse::Parser::parse2(parser, attr)?;
    let sequencer = sequencer.ok_or_else(|| {
        syn::Error::new(Span::call_site(), "`#[sequence]` needs `sequencer = ..`")
    })?;
    Ok(SequenceArgs {
        sequencer,
        base,
        proxy,
    })
}

pub(crate) fn sequence(attr: TokenStream2, item: TokenStream2) -> syn::Result<TokenStream2> {
    let SequenceArgs {
        sequencer,
        base,
        proxy,
    } = sequence_args(attr)?;
    let mut item: ItemStruct = syn::parse2(item)?;
    let core = core();
    let name = item.ident.clone();
    let text = name.to_string();
    let vis = item.vis.clone();
    let Fields::Named(fields) = &mut item.fields else {
        return Err(syn::Error::new(
            item.span(),
            "a sequence is a struct with named fields",
        ));
    };
    let user: Vec<Field> = fields.named.iter().cloned().collect();
    fields.named.push(syn::parse_quote! {
        #[doc(hidden)]
        __verald_sequence: #core::__private::SequenceFields<#sequencer>
    });
    if let Some(base) = &base {
        fields.named.push(syn::parse_quote! {
            #[doc(hidden)]
            __verald_base: #base
        });
    }
    let idents: Vec<&Ident> = user.iter().map(|f| f.ident.as_ref().unwrap()).collect();
    let types: Vec<&Type> = user.iter().map(|f| &f.ty).collect();
    let base_init = base
        .as_ref()
        .map(|_| quote!(__verald_base: ::core::default::Default::default(),));
    let has_base = base.as_ref().map(|base| {
        quote! {
            impl #core::HasBase<#base> for #name {
                fn base(&self) -> &#base {
                    &self.__verald_base
                }
                fn base_mut(&mut self) -> &mut #base {
                    &mut self.__verald_base
                }
            }
        }
    });
    let new = if proxy {
        quote! {
            /// Makes the proxy from its fields, started on `sequencer`: the
            /// protocol's methods are called on it from then on. The base
            /// starts at its default. Panics on an unbound handle.
            #[allow(clippy::too_many_arguments)]
            #vis fn new(
                sequencer: &#core::SequencerHandle<#sequencer>,
                #(#idents: #types),*
            ) -> Self {
                #name {
                    #(#idents,)*
                    __verald_sequence: #core::__private::SequenceFields::__started(sequencer),
                    #base_init
                }
            }
        }
    } else {
        quote! {
            /// Makes the sequence from its fields; the core's and the base's
            /// start at their defaults.
            #[allow(clippy::too_many_arguments)]
            #vis fn new(#(#idents: #types),*) -> Self {
                #name {
                    #(#idents,)*
                    __verald_sequence: ::core::default::Default::default(),
                    #base_init
                }
            }
        }
    };
    Ok(quote! {
        #item

        impl #name {
            #new
        }

        impl #core::SequenceCore for #name {
            type Sequencer = #sequencer;
            const NAME: &'static str = #text;

            fn __fields(&self) -> &#core::__private::SequenceFields<#sequencer> {
                &self.__verald_sequence
            }

            fn __fields_mut(&mut self) -> &mut #core::__private::SequenceFields<#sequencer> {
                &mut self.__verald_sequence
            }
        }

        #has_base
    })
}

/// `#[sequence_item]`: the alias of the item's handle, `<Name>Handle`
/// (`#[sequence_item(handle = Other)]` to name it otherwise), as visible as
/// the item, after the item left as it is.
pub(crate) fn sequence_item(attr: TokenStream2, item: TokenStream2) -> syn::Result<TokenStream2> {
    let core = core();
    let input: syn::DeriveInput = syn::parse2(item.clone())?;
    let mut alias = format_ident!("{}Handle", input.ident);
    let parser = syn::meta::parser(|nested| {
        if nested.path.is_ident("handle") {
            alias = nested.value()?.parse::<Ident>()?;
            Ok(())
        } else {
            Err(nested.error("expected `handle = Name`"))
        }
    });
    syn::parse::Parser::parse2(parser, attr)?;
    let vis = &input.vis;
    let name = &input.ident;
    let doc = format!("The handle of a shared `{name}` (an `ItemHandle`).");
    let params: Vec<TokenStream2> = input
        .generics
        .params
        .iter()
        .map(|p| match p {
            syn::GenericParam::Type(t) => {
                let i = &t.ident;
                quote!(#i)
            }
            syn::GenericParam::Lifetime(l) => {
                let l = &l.lifetime;
                quote!(#l)
            }
            syn::GenericParam::Const(c) => {
                let i = &c.ident;
                let ty = &c.ty;
                quote!(const #i: #ty)
            }
        })
        .collect();
    let args: Vec<TokenStream2> = input
        .generics
        .params
        .iter()
        .map(|p| match p {
            syn::GenericParam::Type(t) => {
                let i = &t.ident;
                quote!(#i)
            }
            syn::GenericParam::Lifetime(l) => {
                let l = &l.lifetime;
                quote!(#l)
            }
            syn::GenericParam::Const(c) => {
                let i = &c.ident;
                quote!(#i)
            }
        })
        .collect();
    let (params, args) = if params.is_empty() {
        (quote!(), quote!())
    } else {
        (quote!(<#(#params),*>), quote!(<#(#args),*>))
    };
    Ok(quote! {
        #item

        #[doc = #doc]
        #vis type #alias #params = #core::ItemHandle<#name #args>;
    })
}
