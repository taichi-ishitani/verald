//! `#[clocking]` and the wait macros. The field parsing is
//! `verald-macros-codegen`'s; modport fields are the component SDK's
//! `Modport`s (`#[modport]`).

use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::spanned::Spanned;
use syn::visit::Visit;
use syn::visit_mut::VisitMut;
use syn::{Expr, Ident, ItemStruct};
use verald_macros_codegen::fields::{
    FieldSpec, HIDDEN, Role, check_plain, init_body, initial_values, load_method,
    push_hidden_field, take_fields,
};

use crate::runtime;

pub(crate) fn clocking(attr: TokenStream2, item: TokenStream2) -> syn::Result<TokenStream2> {
    let mut item: ItemStruct = syn::parse2(item)?;
    check_plain(&attr, &item, "clocking")?;
    // Nothing in a clocking block uses a reset; a component follows one
    // with `scope.reset`.
    if let Some(attr) = item
        .fields
        .iter()
        .flat_map(|f| &f.attrs)
        .find(|a| a.path().is_ident("reset"))
    {
        return Err(syn::Error::new(
            attr.span(),
            "a clocking block has no `#[reset]` field: a component follows a reset with \
             `scope.reset(..)`, and keeps a handle (`reset_handle`) as a field of its own",
        ));
    }
    let specs = take_fields(
        &mut item,
        &[Role::Input, Role::Output, Role::Modport, Role::Clock],
    )?;
    let name = item.ident.clone();
    let clocks: Vec<&FieldSpec> = specs.iter().filter(|f| f.role == Role::Clock).collect();
    let clock = match clocks.as_slice() {
        [clock] => &clock.ident,
        [] => {
            return Err(syn::Error::new(
                name.span(),
                "a clocking block needs a `#[clock]` field: `#[clock] clk: Clock`",
            ));
        }
        [_, second, ..] => {
            return Err(syn::Error::new(
                second.ident.span(),
                "a clocking block has one `#[clock]` field",
            ));
        }
    };
    let vis = item.vis.clone();
    let state = format_ident!("__VeraldClocking{}", name);
    push_hidden_field(&mut item, &state);
    let hidden = Ident::new(HIDDEN, Span::call_site());

    let rt = runtime();
    let ck = quote!(#rt::clocking);
    let signals: Vec<&FieldSpec> = specs
        .iter()
        .filter(|f| matches!(f.role, Role::Input | Role::Output))
        .collect();
    let state_fields = signals.iter().map(|f| {
        let (ident, ty) = (&f.ident, &f.ty);
        if f.role == Role::Input {
            quote!(#ident: #ck::__private::InputVariable<#ty>)
        } else {
            quote!(#ident: #ck::__private::OutputVariable<#ty>)
        }
    });
    let paths = format_ident!("{}Paths", name);
    let path_fields = specs.iter().map(|f| {
        let ident = &f.ident;
        let doc = format!("Path of `{}`; defaults to `\"{}\"`.", f.name, f.name);
        quote!(#[doc = #doc] pub #ident: ::core::option::Option<&'a str>)
    });
    let path_of = |f: &FieldSpec| {
        let (ident, default) = (&f.ident, &f.name);
        quote!(paths.#ident.unwrap_or(#default))
    };
    let member_binds = signals.iter().map(|f| {
        let (ident, ty) = (&f.ident, &f.ty);
        let path = path_of(f);
        let (signal, lookup) = if f.role == Role::Input {
            (
                quote!(#ck::__private::InputVariable::<#ty>),
                quote!(input_port),
            )
        } else {
            (
                quote!(#ck::__private::OutputVariable::<#ty>),
                quote!(output_port),
            )
        };
        quote! {
            #ident: {
                let path = #path;
                #signal::bind(
                    #ck::__private::Ports::#lookup(signals, path)?,
                    path,
                )
                .map_err(#ck::__private::HostError::from)?
            }
        }
    });
    let signal_initials = initial_values(&signals);
    let signal_inits = init_body(&signals, &hidden, &quote!(#ck::__private::force_variable));
    // A modport's members' initial values (`#[modport(init(valid = false))]`):
    // assigned and taken as last driven at binding (not driven until
    // `init`), assigned and driven at once by `init`.
    let modport_inits: Vec<TokenStream2> = specs
        .iter()
        .filter(|f| f.role == Role::Modport)
        .flat_map(|f| f.modport_init.iter().map(move |init| (&f.ident, init)))
        .map(|(ident, (member, expr))| {
            let force = format_ident!("force_{}", member.unraw());
            quote! {
                self.#ident.#member = #expr;
                #ck::__private::with_sim(|ctx| self.#ident.#force(ctx));
            }
        })
        .collect();
    let binds = specs.iter().map(|f| {
        let (ident, ty) = (&f.ident, &f.ty);
        let path = path_of(f);
        match f.role {
            Role::Modport => {
                let assumes = f.modport_init.iter().map(|(member, expr)| {
                    let assume = format_ident!("assume_{}", member.unraw());
                    quote! {
                        modport.#member = #expr;
                        modport.#assume();
                    }
                });
                quote! {
                    #ident: {
                        #[allow(unused_mut)]
                        let mut modport = <#ty as #ck::__private::Modport>::bind(
                            &#ck::__private::Ports::modport(signals, #path)?,
                        )
                        .map_err(#ck::__private::HostError::from)?;
                        #(#assumes)*
                        modport
                    }
                }
            }
            Role::Clock => quote!(#ident: #ck::Clocks::clock(signals, #path)?),
            Role::Reset | Role::Constant => unreachable!("not a clocking block's role"),
            Role::Input | Role::Output => {
                let local = format_ident!("__verald_v_{}", ident.unraw());
                quote!(#ident: #local)
            }
        }
    });
    let paths_doc = format!(
        "Paths the fields of [`{name}`] bind to, among the clocks, resets, interfaces \
         and signals the test module registered; a field left `None` binds to its own \
         name. A path may name an interface's member (`\"bus.done\"`, `\"bus.clk\"`)."
    );
    let loads = specs.iter().filter_map(|f| {
        let ident = &f.ident;
        match f.role {
            Role::Modport => {
                let name = &f.name;
                Some(quote!(#ck::__private::load_modport(&mut self.#ident, #name);))
            }
            Role::Input => {
                let name = &f.name;
                Some(quote!(#ck::__private::load_variable(&self.#hidden.#ident, &mut self.#ident, #name);))
            }
            Role::Output | Role::Clock | Role::Reset | Role::Constant => None,
        }
    });
    let stores = specs.iter().filter_map(|f| {
        let ident = &f.ident;
        match f.role {
            Role::Modport => Some(quote!(#ck::__private::store_modport(&mut self.#ident);)),
            Role::Output => Some(
                quote!(#ck::__private::store_variable(&mut self.#hidden.#ident, &self.#ident);),
            ),
            Role::Input | Role::Clock | Role::Reset | Role::Constant => None,
        }
    });
    let load_methods = specs.iter().map(|f| {
        let ident = &f.ident;
        let method = load_method(&f.name);
        let name = &f.name;
        let body = match f.role {
            Role::Modport => quote!(#ck::__private::load_modport(&mut self.#ident, #name);),
            Role::Input => quote!(
                #ck::__private::load_variable(&self.#hidden.#ident, &mut self.#ident, #name);
            ),
            Role::Output | Role::Clock | Role::Reset | Role::Constant => quote!(),
        };
        quote! {
            #[doc(hidden)]
            #[inline]
            pub fn #method(&mut self) {
                #body
            }
        }
    });

    Ok(quote! {
        #item

        #[doc(hidden)]
        #[allow(non_camel_case_types)]
        #[derive(Debug)]
        struct #state {
            #(#state_fields,)*
        }

        #[doc = #paths_doc]
        #[derive(Clone, Copy, Debug, Default)]
        #vis struct #paths<'a> {
            #(#path_fields,)*
            #[doc(hidden)]
            pub __marker: ::core::marker::PhantomData<&'a ()>,
        }

        impl #name {
            /// Binds the fields among the clocks, resets, interfaces and
            /// signals `signals` holds, at the paths `paths` gives or their
            /// own names; the block is synchronized with the edges of its
            /// `#[clock]` field. Fails if a signal is missing, has the wrong
            /// direction or does not fit its field's type.
            #vis fn new(
                signals: &(impl #ck::Clocks + ?::core::marker::Sized),
                paths: #paths<'_>,
            ) -> ::core::result::Result<Self, #ck::__private::TestError> {
                #[allow(unused_mut)]
                let mut members = #state { #(#member_binds,)* };
                #(#signal_initials)*
                ::core::result::Result::Ok(Self {
                    #(#binds,)*
                    #hidden: members,
                })
            }

            #(#load_methods)*

            /// Assigns the outputs that declare an initial value
            /// (`#[output(init = ..)]`, and a modport's
            /// `#[modport(init(..))]`) their value and drives them now,
            /// whatever was last driven: at a reset, to bring the bus to
            /// idle.
            #vis fn init(&mut self) {
                #(#signal_inits)*
                #(#modport_inits)*
            }

            /// The clock the block is synchronized with.
            #vis fn clock(&self) -> #ck::__private::Clock {
                self.#clock
            }

            /// Drives the outputs changed since the last tick, waits for the
            /// clock's next edge, and samples every input.
            #vis async fn tick(&mut self) {
                #ck::tick(self).await
            }

            /// `tick` `n` times (`repeat (n) @(cb)`): drives the changed
            /// outputs, waits for `n` edges, and samples every input at the
            /// last. Returns at once for 0.
            #vis async fn ticks(&mut self, n: u64) {
                #ck::ticks(self, n).await
            }

            /// Drives the outputs changed since the last tick now, without
            /// waiting for an edge: in a hook they reach the design when it
            /// ends (at a reset, to bring a bus to idle).
            #vis fn drive(&mut self) {
                #ck::drive(self)
            }

            /// Waits until `f` goes from false to true at a clock edge.
            #vis fn posedge<'a>(
                &'a mut self,
                f: impl FnMut(&Self) -> bool + 'a,
            ) -> #ck::Wait<'a, Self> {
                #ck::waits::posedge(self, f)
            }

            /// Waits until `f` goes from true to false at a clock edge.
            #vis fn negedge<'a>(
                &'a mut self,
                f: impl FnMut(&Self) -> bool + 'a,
            ) -> #ck::Wait<'a, Self> {
                #ck::waits::negedge(self, f)
            }

            /// Waits until `f` changes at a clock edge, either way.
            #vis fn edge<'a>(
                &'a mut self,
                f: impl FnMut(&Self) -> bool + 'a,
            ) -> #ck::Wait<'a, Self> {
                #ck::waits::edge(self, f)
            }

            /// Waits until the value of `f` changes at a clock edge.
            #vis fn changed<'a, T: ::core::cmp::PartialEq + 'a>(
                &'a mut self,
                f: impl FnMut(&Self) -> T + 'a,
            ) -> #ck::Wait<'a, Self> {
                #ck::waits::changed(self, f)
            }

            /// Waits until `f` holds; returns at once if it already does.
            #vis fn wait<'a>(
                &'a mut self,
                f: impl FnMut(&Self) -> bool + 'a,
            ) -> #ck::Wait<'a, Self> {
                #ck::waits::wait(self, f)
            }

            /// Ticks, and goes on ticking until `f` holds at an edge
            /// (`@(cb iff f)`): at least one tick.
            #vis fn tick_until<'a>(
                &'a mut self,
                f: impl FnMut(&Self) -> bool + 'a,
            ) -> #ck::Wait<'a, Self> {
                #ck::waits::tick_until(self, f)
            }

            /// Ticks, and goes on ticking while `f` holds at an edge
            /// (`do @(cb); while (f)`): at least one tick.
            #vis fn tick_while<'a>(
                &'a mut self,
                f: impl FnMut(&Self) -> bool + 'a,
            ) -> #ck::Wait<'a, Self> {
                #ck::waits::tick_while(self, f)
            }
        }

        impl #ck::Clocking for #name {
            type Paths<'a> = #paths<'a>;

            fn bind<S: #ck::Clocks + ?::core::marker::Sized>(
                signals: &S,
                paths: #paths<'_>,
            ) -> ::core::result::Result<Self, #ck::__private::TestError> {
                Self::new(signals, paths)
            }
        }

        impl<'a> #ck::ClockingPaths for #paths<'a> {
            type Block = #name;

            fn bind<S: #ck::Clocks + ?::core::marker::Sized>(
                self,
                signals: &S,
            ) -> ::core::result::Result<#name, #ck::__private::TestError> {
                #name::new(signals, self)
            }
        }

        impl #ck::ClockingBlock for #name {
            fn __clock(&self) -> #ck::__private::Clock {
                self.#clock
            }

            fn __load(&mut self) {
                #(#loads)*
            }

            fn __store(&mut self) {
                #(#stores)*
            }
        }
    })
}

/// The argument of a wait macro: an expression rooted at the clocking block
/// variable, then, for the `_within` forms, the edge limit.
struct WaitArgs {
    expr: Expr,
    edges: Option<Expr>,
}

impl Parse for WaitArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let expr: Expr = input.parse()?;
        let edges = if input.is_empty() {
            None
        } else {
            input.parse::<syn::Token![,]>()?;
            Some(input.parse()?)
        };
        if !input.is_empty() {
            return Err(input.error("expected `(expression)` or `(expression, edges)`"));
        }
        Ok(WaitArgs { expr, edges })
    }
}

/// The variable an expression over a clocking block starts from: `cb` in
/// `cb.bus.done`, `cb.bus.cnt % 4 == 0` or `(cb.bus.a, cb.bus.b)`.
fn root_ident(expr: &Expr) -> Option<Ident> {
    match expr {
        Expr::Path(p) => p.path.get_ident().cloned(),
        Expr::Field(x) => root_ident(&x.base),
        Expr::MethodCall(x) => root_ident(&x.receiver),
        Expr::Index(x) => root_ident(&x.expr),
        Expr::Binary(x) => root_ident(&x.left),
        Expr::Unary(x) => root_ident(&x.expr),
        Expr::Paren(x) => root_ident(&x.expr),
        Expr::Cast(x) => root_ident(&x.expr),
        Expr::Tuple(x) => x.elems.first().and_then(root_ident),
        _ => None,
    }
}

/// What a condition reads of the clocking block: the members it names
/// (`cb.bus.done`: modport `bus`, field `done`), whole modports
/// (`cb.bus.is_idle()`), or, when it uses the block itself, everything.
#[derive(Default)]
struct Reads {
    cb: Option<Ident>,
    fields: Vec<(Ident, Ident)>,
    modports: Vec<Ident>,
    everything: bool,
}

impl Reads {
    /// The member chain of a field access rooted at the block: `[bus, done]`
    /// for `cb.bus.done`.
    fn chain(&self, expr: &Expr) -> Option<Vec<Ident>> {
        match expr {
            Expr::Path(p) => {
                let ident = p.path.get_ident()?;
                (Some(ident) == self.cb.as_ref()).then(Vec::new)
            }
            Expr::Field(x) => {
                let mut chain = self.chain(&x.base)?;
                match &x.member {
                    syn::Member::Named(ident) => chain.push(ident.clone()),
                    syn::Member::Unnamed(_) => return None,
                }
                Some(chain)
            }
            _ => None,
        }
    }
}

impl<'ast> Visit<'ast> for Reads {
    fn visit_expr_field(&mut self, node: &'ast syn::ExprField) {
        match self.chain(&Expr::Field(node.clone())) {
            Some(chain) if chain.len() >= 2 => {
                let pair = (chain[0].clone(), chain[1].clone());
                if !self.fields.contains(&pair) {
                    self.fields.push(pair);
                }
            }
            Some(chain) => {
                if !self.modports.contains(&chain[0]) {
                    self.modports.push(chain[0].clone());
                }
            }
            None => syn::visit::visit_expr_field(self, node),
        }
    }

    fn visit_expr_path(&mut self, node: &'ast syn::ExprPath) {
        if node.qself.is_none() && node.path.get_ident() == self.cb.as_ref() {
            self.everything = true;
        }
    }
}

/// Renames the clocking block variable to the closure argument.
struct Rename {
    from: Ident,
    to: Ident,
}

impl VisitMut for Rename {
    fn visit_expr_path_mut(&mut self, p: &mut syn::ExprPath) {
        if p.qself.is_none() && p.path.is_ident(&self.from) {
            p.path = self.to.clone().into();
        }
    }
}

/// The expression as written, for messages: `cb.bus.done`, not the
/// token-spaced `cb . bus . done`.
fn expr_text(expr: &Expr) -> String {
    let mut text = quote!(#expr).to_string();
    for (spaced, tight) in [
        (" . ", "."),
        (" (", "("),
        ("( ", "("),
        (" )", ")"),
        (" [", "["),
        ("[ ", "["),
        (" ]", "]"),
        (" ,", ","),
    ] {
        text = text.replace(spaced, tight);
    }
    text
}

pub(crate) fn wait(method: &str, input: TokenStream2, within: bool) -> syn::Result<TokenStream2> {
    let WaitArgs { mut expr, edges } = syn::parse2(input)?;
    match (&edges, within) {
        (None, true) => {
            return Err(syn::Error::new(
                expr.span(),
                "a `_within` wait macro takes `(expression, edges)`",
            ));
        }
        (Some(edges), false) => {
            return Err(syn::Error::new(
                edges.span(),
                "a wait macro takes one expression; to limit the wait, use the `_within` \
                 form (`posedge_within!(cb.bus.done, 8)`)",
            ));
        }
        _ => {}
    }
    let cb = root_ident(&expr).ok_or_else(|| {
        syn::Error::new(
            expr.span(),
            "the expression must start from the clocking block variable, e.g. `cb.bus.done`",
        )
    })?;
    let label = expr_text(&expr);

    let mut reads = Reads {
        cb: Some(cb.clone()),
        ..Reads::default()
    };
    reads.visit_expr(&expr);

    let param = Ident::new("__verald_cb", Span::mixed_site());
    Rename {
        from: cb.clone(),
        to: param.clone(),
    }
    .visit_expr_mut(&mut expr);

    let sampling = if reads.everything {
        quote!()
    } else {
        let fields = reads
            .fields
            .iter()
            .filter(|(modport, _)| !reads.modports.contains(modport))
            .map(|(modport, field)| {
                // A modport's member alone: the SDK's `load_<x>`.
                let load = format_ident!("load_{}", field.unraw());
                let what = format!("{}.{}", modport.unraw(), field.unraw());
                let rt = runtime();
                quote! {
                    #rt::clocking::__private::read_modport(#what, |ctx| {
                        #param.#modport.#load(ctx)
                    });
                }
            });
        let modports = reads.modports.iter().map(|field| {
            let method = load_method(&field.unraw().to_string());
            quote!(#param.#method();)
        });
        quote!(.sampling(move |#param| { #(#fields)* #(#modports)* }))
    };
    let method = Ident::new(method, Span::call_site());
    let limit = match edges {
        Some(edges) => quote!(.within(#edges).label(#label)),
        None => quote!(),
    };
    Ok(quote! {
        #cb.#method(move |#param| #expr)#sampling #limit.await
    })
}
