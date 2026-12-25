//! Macros of `verald_random`: `#[randomize]`, `#[constraints]`,
//! `#[constraint_fn]`, `#[derive(RandEnum)]`, `randomize_with!`,
//! `std_randomize!` and `randcase!`.
//!
//! Constraint bodies are parsed as Rust and turned into code that builds
//! the constraint IR at run time through `random::__rt::Builder`.

use proc_macro2::{Span, TokenStream as TokenStream2, TokenTree};
use quote::{format_ident, quote, quote_spanned};
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{
    BinOp, Block, Expr, ExprLit, Fields, FnArg, Ident, ImplItem, ItemEnum, ItemFn, ItemImpl,
    ItemStruct, Lit, Pat, Path, RangeLimits, ReturnType, Stmt, Token, Type, UnOp,
};

fn rt() -> TokenStream2 {
    let random = crate::random();
    quote!(#random::__rt)
}

/// The builder variable of generated code.
fn bv() -> Ident {
    Ident::new("__rv_b", Span::call_site())
}

fn err(span: Span, msg: impl std::fmt::Display) -> syn::Error {
    syn::Error::new(span, msg)
}

fn upper(name: &str) -> String {
    name.to_uppercase()
}

fn text_of(tokens: &TokenStream2) -> String {
    let mut text = tokens.to_string();
    for (spaced, tight) in [
        (" . ", "."),
        (" (", "("),
        ("( ", "("),
        (" )", ")"),
        (" [", "["),
        ("[ ", "["),
        (" ]", "]"),
        (" ,", ","),
        (" ;", ";"),
        (" :: ", "::"),
        (" !", "!"),
        ("! ", "!"),
    ] {
        text = text.replace(spaced, tight);
    }
    text.trim_end_matches(';').to_string()
}

// ===========================================================================
// Constraint bodies
// ===========================================================================

#[derive(Clone, PartialEq, Eq)]
enum Mode {
    /// `#[constraints] impl T`: single identifiers are fields of `T`.
    Type,
    /// `#[constraints(for T)] impl Set`: as `Type`; `self.x` is the set's.
    Set,
    /// `#[constraint_fn]`: single identifiers are parameters; `consts` are
    /// the `#[constant]` ones, Rust values.
    Fn {
        name: String,
        params: Vec<String>,
        consts: Vec<String>,
    },
    /// `randomize_with!`: fields, checked at run time; `local::x`.
    Inline,
    /// `std_randomize!`: the randomized locals.
    Std,
    /// A `#[rand_fn]` function's own constraints: single identifiers are
    /// its arguments, the `#[rand]` ones random, the others (`consts`) Rust
    /// values; `self.x` is the value a method is called on.
    RandFn {
        rand: Vec<String>,
        consts: Vec<String>,
    },
}

struct Cg {
    mode: Mode,
    /// Whether the body reads the randomization's context (`context.x`).
    uses_context: bool,
    loop_vars: Vec<String>,
    /// Names given by `let`, in scope: each an expression (an `Operand`).
    lets: Vec<String>,
    /// The indices of loops over elements (`for (i, x) in a.iter().enumerate()`)
    /// in scope, bound as expressions (and in `lets`), and whether one is
    /// read in `{ }` (as a Rust value, which unrolls the loop).
    each_index: Vec<String>,
    each_index_read: bool,
    /// Field names used, for the compile-time check.
    fields: Vec<(String, Span)>,
    /// Whether the constraints hold a `solve_order`, and the paths of the
    /// constraint functions they call, whose own may.
    has_order: bool,
    fn_calls: Vec<TokenStream2>,
    tmp: usize,
}

impl Cg {
    fn new(mode: Mode) -> Cg {
        Cg {
            mode,
            uses_context: false,
            loop_vars: Vec::new(),
            lets: Vec::new(),
            each_index: Vec::new(),
            each_index_read: false,
            fields: Vec::new(),
            has_order: false,
            fn_calls: Vec::new(),
            tmp: 0,
        }
    }

    /// Whether the constraints hold a `solve_order`, as a `const`
    /// expression: theirs, or one of the constraint functions they call.
    fn order_expr(&self) -> TokenStream2 {
        let own = self.has_order;
        let calls = &self.fn_calls;
        quote!(#own #(|| #calls::__RV_ORDER)*)
    }

    fn tmp(&mut self) -> Ident {
        self.tmp += 1;
        format_ident!("__rv_t{}", self.tmp)
    }

    // ---- statements ----

    fn block(&mut self, block: &Block) -> syn::Result<TokenStream2> {
        // A `let` is seen to the end of its block, as in Rust.
        let mark = self.lets.len();
        let mut out = TokenStream2::new();
        for s in &block.stmts {
            match self.stmt(s, true) {
                Ok(ts) => out.extend(ts),
                Err(e) => {
                    self.lets.truncate(mark);
                    return Err(e);
                }
            }
        }
        self.lets.truncate(mark);
        Ok(out)
    }

    /// Statements of a constraint body. A tail expression (no `;`) is a
    /// constraint too, except where the caller takes it.
    fn stmt(&mut self, s: &Stmt, tail_ok: bool) -> syn::Result<TokenStream2> {
        match s {
            Stmt::Expr(e, semi) => {
                let block_like = matches!(e, Expr::If(_) | Expr::ForLoop(_) | Expr::Block(_));
                if semi.is_none() && !tail_ok && !block_like {
                    return Err(err(e.span(), "expected `;`"));
                }
                self.stmt_expr(e)
            }
            Stmt::Macro(m) => self.stmt_macro(&m.mac),
            Stmt::Local(l) => self.stmt_let(l),
            Stmt::Item(i) => Err(err(i.span(), "items are not allowed in constraints")),
        }
    }

    fn stmt_expr(&mut self, e: &Expr) -> syn::Result<TokenStream2> {
        let b = bv();
        match e {
            Expr::If(i) => self.stmt_if(i),
            Expr::ForLoop(f) => self.stmt_for(f),
            Expr::Macro(m) => self.stmt_macro(&m.mac),
            Expr::Call(c) if is_ident(&c.func, "soft") => {
                let [arg] = args::<1>(c)?;
                let v = self.expr(arg)?;
                let loc = loc(e.span());
                let text = text_of(&quote!(#e));
                Ok(quote! { { let __rv_c = #v; #b.soft(__rv_c, #loc, #text); } })
            }
            Expr::Call(c) if is_ident(&c.func, "unique") => {
                let [arg] = args::<1>(c)?;
                let list = self.operand_list(arg)?;
                let loc = loc(e.span());
                let text = text_of(&quote!(#e));
                Ok(quote! { { let __rv_l = #list; #b.unique(__rv_l, #loc, #text); } })
            }
            Expr::Call(c) if is_ident(&c.func, "solve_order") => {
                if c.args.len() < 2 {
                    return Err(err(c.span(), "expected two groups or more"));
                }
                let mut groups = quote!(let mut __rv_g = ::std::vec::Vec::new(););
                for g in &c.args {
                    let g = self.operand_list(g)?;
                    groups.extend(quote!(__rv_g.push(#g);));
                }
                self.has_order = true;
                Ok(quote! { { #groups #b.solve_order(__rv_g); } })
            }
            _ => {
                // A condition, or a call of a constraint function returning
                // nothing, whose items are already the caller's.
                let v = match e {
                    Expr::Call(c) => self.call(c)?,
                    _ => self.expr(e)?,
                };
                let loc = loc(e.span());
                let text = text_of(&quote!(#e));
                let rt = rt();
                Ok(quote! { {
                    let __rv_c = #v;
                    #rt::ConstraintStmt::add(__rv_c, #b, #loc, #text);
                } })
            }
        }
    }

    /// `let name = expr;` or `let name: T = expr;`: a name for an
    /// expression, not a variable of its own. The expression is built once
    /// and stands wherever the name is used; with a type, it is resized to
    /// it, as an argument is to a parameter.
    fn stmt_let(&mut self, l: &syn::Local) -> syn::Result<TokenStream2> {
        let b = bv();
        let rt = rt();
        let (pat, ty) = match &l.pat {
            Pat::Type(pt) => (&*pt.pat, Some(&*pt.ty)),
            p => (p, None),
        };
        let Pat::Ident(pi) = pat else {
            return Err(err(pat.span(), "expected a name: `let name = expr;`"));
        };
        if pi.by_ref.is_some() || pi.mutability.is_some() || pi.subpat.is_some() {
            return Err(err(pi.span(), "expected a name: `let name = expr;`"));
        }
        let Some(init) = &l.init else {
            return Err(err(l.span(), "a `let` in constraints needs a value"));
        };
        if init.diverge.is_some() {
            return Err(err(l.span(), "`let .. else` is not allowed in constraints"));
        }
        let v = self.expr(&init.expr)?;
        let id = &pi.ident;
        // The name is seen from the next statement on, so the value may
        // still read what it shadows.
        self.lets.push(id.unraw().to_string());
        let value = match ty {
            Some(ty) => quote!(#b.cast::<#ty>(__rv_l)),
            None => quote!(__rv_l),
        };
        Ok(quote! {
            let #id: #rt::Operand = { let __rv_l = #v; #value };
        })
    }

    fn stmt_if(&mut self, i: &syn::ExprIf) -> syn::Result<TokenStream2> {
        let b = bv();
        let c = self.expr(&i.cond)?;
        let then = self.block(&i.then_branch)?;
        let els = match &i.else_branch {
            None => TokenStream2::new(),
            Some((_, e)) => match &**e {
                Expr::Block(bl) => self.block(&bl.block)?,
                Expr::If(ei) => self.stmt_if(ei)?,
                other => return Err(err(other.span(), "expected a block")),
            },
        };
        Ok(quote! { {
            let __rv_c = #c;
            let __rv_k = #b.if_begin(__rv_c);
            if __rv_k != ::core::option::Option::Some(false) { #then }
            #b.if_else(__rv_k);
            if __rv_k != ::core::option::Option::Some(true) { #els }
            #b.if_end(__rv_k);
        } })
    }

    fn stmt_for(&mut self, f: &syn::ExprForLoop) -> syn::Result<TokenStream2> {
        let b = bv();
        let Expr::Range(r) = &*f.expr else {
            return self.stmt_each(f);
        };
        let Pat::Ident(pi) = &*f.pat else {
            return Err(err(f.pat.span(), "expected a loop variable"));
        };
        let var = pi.ident.clone();
        let (Some(lo), Some(hi)) = (&r.start, &r.end) else {
            return Err(err(r.span(), "the range needs both bounds"));
        };
        let (lo, hi) = (self.expr(lo)?, self.expr(hi)?);
        let inclusive = matches!(r.limits, RangeLimits::Closed(_));
        self.loop_vars.push(var.to_string());
        let body = self.block(&f.body);
        self.loop_vars.pop();
        let body = body?;
        Ok(quote! { {
            let __rv_lo = #lo;
            let __rv_hi = #hi;
            for #var in #b.range(__rv_lo, __rv_hi, #inclusive) {
                let _ = #var;
                #body
            }
        } })
    }

    /// `for x in a.iter()..`: a loop over arrays' elements (see "Loops in
    /// the IR" in `random-design.md`).
    fn stmt_each(&mut self, f: &syn::ExprForLoop) -> syn::Result<TokenStream2> {
        let b = bv();
        let rt = rt();
        let (iter, shape) = self.each_iter(&f.expr, true)?;
        let mut binds = Vec::new();
        bind_pattern(&f.pat, &shape, quote!(__rv_p), &mut binds)?;
        let gen_body = |cg: &mut Cg, rust_index: bool| -> syn::Result<TokenStream2> {
            let (lets, loops, idx) = (cg.lets.len(), cg.loop_vars.len(), cg.each_index.len());
            let mut out = TokenStream2::new();
            for (id, path, is_index) in &binds {
                let name = id.unraw().to_string();
                if *is_index && rust_index {
                    out.extend(quote!(let #id: usize = #path.index();));
                    cg.loop_vars.push(name);
                } else {
                    out.extend(quote!(let #id: #rt::Operand = #path.operand();));
                    if *is_index {
                        cg.each_index.push(name.clone());
                    }
                    cg.lets.push(name);
                }
            }
            let body = cg.block(&f.body);
            cg.lets.truncate(lets);
            cg.loop_vars.truncate(loops);
            cg.each_index.truncate(idx);
            let body = body?;
            Ok(quote! { #out #body })
        };
        let read = std::mem::replace(&mut self.each_index_read, false);
        let mut body = gen_body(self, false)?;
        let rust_index = self.each_index_read;
        self.each_index_read = read;
        if rust_index {
            body = gen_body(self, true)?;
        }
        let template = !rust_index;
        Ok(quote! { {
            let __rv_it = #iter;
            #b.each(__rv_it, #template, &|#b: &mut #rt::Builder, __rv_p: &#rt::PassVal| {
                let _ = __rv_p;
                #body
            });
        } })
    }

    /// The iterator of a loop over elements and the shape of its passes.
    /// `top` is where an array alone may stand for its `.iter()` (`for x in
    /// a`, `a.zip(b)`'s argument).
    fn each_iter(&mut self, e: &Expr, top: bool) -> syn::Result<(TokenStream2, Shape)> {
        let b = bv();
        const METHODS: &str = "the iterator methods supported are `zip`, `enumerate` and `rev`";
        match e {
            Expr::Reference(r) => Err(err(
                r.span(),
                "no `&` in constraints: an array is not borrowed there (`for x in a`)",
            )),
            Expr::Paren(p) => self.each_iter(&p.expr, top),
            Expr::MethodCall(m) if is_iterator(&m.receiver) || m.method == "iter" => {
                let name = m.method.to_string();
                let nargs = m.args.len();
                match (name.as_str(), nargs) {
                    ("iter", 0) => {
                        let a = &m.receiver;
                        let text = quote!(#a).to_string().replace(' ', "");
                        let a = self.expr(a)?;
                        Ok((
                            quote!({ let __rv_a = #a; #b.iter(__rv_a, #text) }),
                            Shape::Elem,
                        ))
                    }
                    ("zip", 1) => {
                        let (x, xs) = self.each_iter(&m.receiver, false)?;
                        let (y, ys) = self.each_iter(&m.args[0], true)?;
                        Ok((
                            quote!({ let __rv_x = #x; let __rv_y = #y; #b.iter_zip(__rv_x, __rv_y) }),
                            Shape::Pair(Box::new(xs), Box::new(ys)),
                        ))
                    }
                    ("enumerate", 0) => {
                        let (x, xs) = self.each_iter(&m.receiver, false)?;
                        Ok((
                            quote!({ let __rv_x = #x; #b.iter_enumerate(__rv_x) }),
                            Shape::Pair(Box::new(Shape::Index), Box::new(xs)),
                        ))
                    }
                    ("rev", 0) => {
                        let (x, xs) = self.each_iter(&m.receiver, false)?;
                        Ok((quote!({ let __rv_x = #x; #b.iter_rev(__rv_x) }), xs))
                    }
                    ("iter" | "zip" | "enumerate" | "rev", _) => Err(err(
                        m.span(),
                        format!("wrong number of arguments to `{name}`"),
                    )),
                    _ => Err(err(m.method.span(), METHODS)),
                }
            }
            Expr::MethodCall(m)
                if matches!(m.method.to_string().as_str(), "zip" | "enumerate" | "rev") =>
            {
                Err(err(
                    m.method.span(),
                    format!("call `.iter()` before `.{}()`", m.method),
                ))
            }
            _ if top => {
                let text = quote!(#e).to_string().replace(' ', "");
                let a = self.expr(e)?;
                Ok((
                    quote!({ let __rv_a = #a; #b.iter(__rv_a, #text) }),
                    Shape::Elem,
                ))
            }
            _ => Err(err(e.span(), "expected an iterator: `a.iter()`")),
        }
    }

    fn stmt_macro(&mut self, m: &syn::Macro) -> syn::Result<TokenStream2> {
        if !m.path.is_ident("dist") {
            return Err(err(m.span(), "only `dist!` is allowed in constraints"));
        }
        let b = bv();
        let d: DistArgs = m.parse_body()?;
        let x = self.expr(&d.x)?;
        let mut entries = TokenStream2::new();
        for en in &d.entries {
            let (lo, hi, inclusive) = match &en.key {
                Expr::Range(r) => {
                    let (Some(lo), Some(hi)) = (&r.start, &r.end) else {
                        return Err(err(r.span(), "the range needs both bounds"));
                    };
                    (
                        self.expr(lo)?,
                        self.expr(hi)?,
                        matches!(r.limits, RangeLimits::Closed(_)),
                    )
                }
                k => {
                    // A single value: evaluated once, both bounds.
                    let v = self.expr(k)?;
                    let t = self.tmp();
                    entries.extend(quote!(let #t = #v;));
                    (quote!(#t.clone()), quote!(#t.clone()), true)
                }
            };
            let w = self.expr(&en.weight)?;
            let each = en.each;
            entries.extend(quote! {
                let __rv_lo = #lo;
                let __rv_hi = #hi;
                let __rv_wt = #w;
                __rv_r.push((__rv_lo, __rv_hi, #inclusive, __rv_wt, #each));
            });
        }
        let loc = loc(m.span());
        let text = text_of(&quote!(#m));
        Ok(quote! { {
            let __rv_x = #x;
            let mut __rv_r = ::std::vec::Vec::new();
            #entries
            #b.dist(__rv_x, __rv_r, #loc, #text);
        } })
    }

    /// `[a, b]` as a list of operands, or one operand (an array).
    fn operand_list(&mut self, e: &Expr) -> syn::Result<TokenStream2> {
        let items: Vec<&Expr> = match e {
            Expr::Array(a) => a.elems.iter().collect(),
            other => vec![other],
        };
        let mut out = quote!(let mut __rv_v = ::std::vec::Vec::new(););
        for it in items {
            let v = self.expr(it)?;
            out.extend(quote!(__rv_v.push(#v);));
        }
        Ok(quote!({ #out __rv_v }))
    }

    // ---- expressions ----

    fn expr(&mut self, e: &Expr) -> syn::Result<TokenStream2> {
        let b = bv();
        let rt = rt();
        match e {
            Expr::Lit(ExprLit { lit, .. }) => match lit {
                // A suffixed literal is a constant of its type; an
                // unsuffixed one takes the type of what it meets.
                Lit::Int(i) => match i.suffix() {
                    "" => match i.base10_parse::<u128>() {
                        Ok(v) => Ok(quote!(#b.lit_u128(#v))),
                        Err(_) => {
                            let d = i.base10_digits();
                            Ok(quote!(#b.lit(#d)))
                        }
                    },
                    "u8" | "u16" | "u32" | "u64" | "u128" | "i8" | "i16" | "i32" | "i64"
                    | "i128" | "usize" => Ok(quote!(#b.konst(&#i))),
                    other => Err(err(
                        i.span(),
                        format!("unsupported literal suffix `{other}`"),
                    )),
                },
                Lit::Bool(v) => {
                    let v = v.value;
                    Ok(quote!(#b.bool_lit(#v)))
                }
                other => Err(err(other.span(), "only integer and bool literals")),
            },
            Expr::Paren(p) => self.expr(&p.expr),
            Expr::Group(g) => self.expr(&g.expr),
            Expr::Path(p) => self.path(&p.path),
            Expr::Block(bl) => {
                self.check_rust_block(&bl.block)?;
                Ok(quote!(#b.konst(&(#bl))))
            }
            Expr::Field(_) | Expr::Index(_) if self.rust_value(e)? => Ok(quote!(#b.konst(&(#e)))),
            Expr::Field(f) => {
                let syn::Member::Named(name) = &f.member else {
                    return Err(err(f.member.span(), "expected a field name"));
                };
                if let Expr::Path(p) = &*f.base
                    && p.path.is_ident("self")
                {
                    if !matches!(self.mode, Mode::Set | Mode::RandFn { .. }) {
                        return Err(err(
                            f.span(),
                            "`self.x` is only for the fields of a constraint set; write the field name alone",
                        ));
                    }
                    return Ok(quote!(#b.konst(&(#f))));
                }
                let base = self.expr(&f.base)?;
                let n = name.unraw().to_string();
                let t = self.tmp();
                Ok(quote!({ let #t = #base; #b.member(#t, #n) }))
            }
            Expr::Index(ix) => {
                let base = self.expr(&ix.expr)?;
                let idx = self.expr(&ix.index)?;
                let (t1, t2) = (self.tmp(), self.tmp());
                Ok(quote!({ let #t1 = #base; let #t2 = #idx; #b.index(#t1, #t2) }))
            }
            Expr::Unary(u) => {
                let op = match u.op {
                    UnOp::Neg(_) => quote!(#rt::UnOp::Neg),
                    UnOp::Not(_) => quote!(#rt::UnOp::LNot),
                    _ => return Err(err(u.span(), "unsupported operator")),
                };
                let a = self.expr(&u.expr)?;
                let t = self.tmp();
                Ok(quote!({ let #t = #a; #b.un(#op, #t) }))
            }
            Expr::Binary(bi) => {
                let op = bin_op(&bi.op)?;
                let l = self.expr(&bi.left)?;
                let r = self.expr(&bi.right)?;
                let (t1, t2) = (self.tmp(), self.tmp());
                Ok(quote!({ let #t1 = #l; let #t2 = #r; #b.bin(#rt::BinOp::#op, #t1, #t2) }))
            }
            Expr::Cast(c) => {
                let a = self.expr(&c.expr)?;
                let ty = &c.ty;
                let t = self.tmp();
                Ok(quote!({ let #t = #a; #b.cast::<#ty>(#t) }))
            }
            Expr::MethodCall(m) => self.method(m),
            Expr::Call(c) => {
                // A value: a constraint function returning nothing is no
                // value, and fails to compile here, pointing at the call.
                let call = self.call(c)?;
                Ok(quote!(#rt::value(#call)))
            }
            other => Err(err(
                other.span(),
                "unsupported in constraints (see the constraint items in docs/random.md)",
            )),
        }
    }

    fn path(&mut self, p: &Path) -> syn::Result<TokenStream2> {
        let b = bv();
        if let Some(id) = p.get_ident() {
            let name = id.unraw().to_string();
            if self.loop_vars.contains(&name) {
                return Ok(quote!(#b.index_var(#id)));
            }
            if self.lets.contains(&name) {
                return Ok(quote!(#id.clone()));
            }
            if let Mode::Fn { params, consts, .. } = &self.mode {
                if consts.contains(&name) {
                    return Ok(quote!(#b.konst(#id)));
                }
                if params.contains(&name) {
                    return Ok(quote!(#id.clone()));
                }
                return Err(err(
                    id.span(),
                    format!(
                        "`{name}` is not a parameter; a constraint function sees only its parameters"
                    ),
                ));
            }
            if name == "self" {
                return Err(err(id.span(), "`self` alone is not a value"));
            }
            if let Mode::RandFn { rand, consts } = &self.mode {
                if consts.contains(&name) {
                    return Ok(quote!(#b.konst(&#id)));
                }
                if rand.contains(&name) {
                    return Ok(quote!(#b.field(#name)));
                }
                return Err(err(
                    id.span(),
                    format!(
                        "`{name}` is not an argument of the function; other Rust values go in `{{ }}`"
                    ),
                ));
            }
            if name == "context" && matches!(self.mode, Mode::Type | Mode::Set | Mode::Inline) {
                return Err(err(
                    id.span(),
                    "`context` alone is not a value; read its fields (`context.x`)",
                ));
            }
            if matches!(self.mode, Mode::Type | Mode::Set) {
                self.fields.push((name.clone(), id.span()));
            }
            return Ok(quote!(#b.field(#name)));
        }
        // `local::x`: a variable of the caller.
        if p.segments.len() == 2 && p.segments[0].ident == "local" {
            if self.mode != Mode::Inline {
                return Err(err(p.span(), "`local::` is only for `randomize_with!`"));
            }
            let x = &p.segments[1].ident;
            return Ok(quote!(#b.konst(&#x)));
        }
        Ok(quote!(#b.konst(&(#p))))
    }

    fn method(&mut self, m: &syn::ExprMethodCall) -> syn::Result<TokenStream2> {
        let b = bv();
        let rt = rt();
        let name = m.method.to_string();
        let recv = self.expr(&m.receiver)?;
        let t = self.tmp();
        match name.as_str() {
            "len" => Ok(quote!({ let #t = #recv; #b.len(#t) })),
            "sum" | "product" | "and" | "or" | "xor" => {
                Ok(quote!({ let #t = #recv; #b.reduce(#t, #name) }))
            }
            "inside" => {
                if m.args.len() != 1 {
                    return Err(err(m.span(), "`inside` takes one list"));
                }
                match &m.args[0] {
                    Expr::Array(a) => {
                        let mut items = quote!(let mut __rv_i = ::std::vec::Vec::new(););
                        for el in &a.elems {
                            match el {
                                Expr::Range(r) => {
                                    let (Some(lo), Some(hi)) = (&r.start, &r.end) else {
                                        return Err(err(r.span(), "the range needs both bounds"));
                                    };
                                    let (lo, hi) = (self.expr(lo)?, self.expr(hi)?);
                                    let inc = matches!(r.limits, RangeLimits::Closed(_));
                                    items.extend(quote! {
                                        let __rv_lo = #lo;
                                        let __rv_hi = #hi;
                                        __rv_i.push(#rt::InsideItem::Range(__rv_lo, __rv_hi, #inc));
                                    });
                                }
                                v => {
                                    let v = self.expr(v)?;
                                    items.extend(quote! {
                                        let __rv_v = #v;
                                        __rv_i.push(#rt::InsideItem::Value(__rv_v));
                                    });
                                }
                            }
                        }
                        Ok(quote!({ let #t = #recv; #items #b.inside(#t, __rv_i) }))
                    }
                    Expr::Block(bl) => {
                        self.check_rust_block(&bl.block)?;
                        Ok(quote!({ let #t = #recv; #b.inside_set(#t, &(#bl)) }))
                    }
                    other => Err(err(
                        other.span(),
                        "`inside` takes `[values and ranges]` or `{ a Rust collection }`",
                    )),
                }
            }
            _ => Err(err(m.method.span(), format!("unknown method `{name}`"))),
        }
    }

    fn call(&mut self, c: &syn::ExprCall) -> syn::Result<TokenStream2> {
        let b = bv();
        let rt = rt();
        if is_ident(&c.func, "bit_not") {
            let [a] = args::<1>(c)?;
            let a = self.expr(a)?;
            let t = self.tmp();
            return Ok(quote!({ let #t = #a; #b.un(#rt::UnOp::BitNot, #t) }));
        }
        for kw in ["soft", "unique", "solve_order"] {
            if is_ident(&c.func, kw) {
                return Err(err(c.span(), format!("`{kw}` is a statement")));
            }
        }
        let Expr::Path(fp) = &*c.func else {
            return Err(err(c.func.span(), "expected a constraint function"));
        };
        if let Mode::Fn { name, .. } = &self.mode
            && fp.path.is_ident(name)
        {
            return Err(err(c.span(), "constraint functions cannot be recursive"));
        }
        let mut binds = TokenStream2::new();
        let mut names = Vec::new();
        for a in &c.args {
            // A Rust value goes as it is: a `#[constant]` parameter takes it,
            // another makes it a constant.
            // `context` or a `#[constant]` parameter: a reference already.
            if let Expr::Path(p) = a
                && let Some(id) = p.path.get_ident()
                && self.rust_value(a)?
            {
                // An argument of a `#[rand_fn]` function is a value.
                if matches!(self.mode, Mode::RandFn { .. }) && id != "self" {
                    names.push(quote!(#rt::ConstArg(&#id)));
                } else {
                    names.push(quote!(#rt::ConstArg(#id)));
                }
                continue;
            }
            if let Expr::Block(bl) = a {
                self.check_rust_block(&bl.block)?;
                names.push(quote!(#rt::ConstArg(&(#a))));
                continue;
            }
            if matches!(a, Expr::Field(_) | Expr::Index(_)) && self.rust_value(a)? {
                names.push(quote!(#rt::ConstArg(&(#a))));
                continue;
            }
            let v = self.expr(a)?;
            let t = self.tmp();
            binds.extend(quote!(let #t = #v;));
            names.push(quote!(#t));
        }
        let f = &fp.path;
        // The function's companion, of its name (`#[constraint_fn]`).
        let mut companion = f.clone();
        if let Some(last) = companion.segments.last_mut() {
            last.arguments = syn::PathArguments::None;
        }
        self.fn_calls.push(quote!(#companion));
        // Spanned at the call, so that a type error (a function returning
        // nothing used as a value) points at it.
        Ok(quote_spanned!(c.span()=> { #binds #f(#b, #(#names),*) }))
    }

    /// A `{ expr }` is Rust code; in a constraint function it cannot see
    /// the parameters, which are not Rust values there.
    fn check_rust_block(&mut self, block: &Block) -> syn::Result<()> {
        fn mentions(ts: TokenStream2) -> bool {
            ts.into_iter().any(|t| match t {
                TokenTree::Ident(i) => i == "context",
                TokenTree::Group(g) => mentions(g.stream()),
                _ => false,
            })
        }
        if matches!(self.mode, Mode::Type | Mode::Set) && mentions(quote!(#block)) {
            self.uses_context = true;
        }
        fn walk(ts: TokenStream2, names: &[String]) -> Option<Span> {
            for t in ts {
                match t {
                    TokenTree::Ident(i) if names.contains(&i.to_string()) => {
                        return Some(i.span());
                    }
                    TokenTree::Group(g) => {
                        if let Some(s) = walk(g.stream(), names) {
                            return Some(s);
                        }
                    }
                    _ => {}
                }
            }
            None
        }
        if let Mode::RandFn { rand, .. } = &self.mode
            && let Some(s) = walk(quote!(#block), rand)
        {
            return Err(err(
                s,
                "a `#[rand]` argument cannot be used inside `{ }`: it is a random variable",
            ));
        }
        if walk(quote!(#block), &self.each_index).is_some() {
            self.each_index_read = true;
        }
        let lets: Vec<String> = self
            .lets
            .iter()
            .filter(|l| !self.each_index.contains(l))
            .cloned()
            .collect();
        if let Some(s) = walk(quote!(#block), &lets) {
            return Err(err(
                s,
                "a name given by `let` cannot be used inside `{ }`: it is an expression of the constraints",
            ));
        }
        if let Mode::Fn { params, consts, .. } = &self.mode
            && let Some(s) = walk(
                quote!(#block),
                &params
                    .iter()
                    .filter(|p| !consts.contains(p))
                    .cloned()
                    .collect::<Vec<_>>(),
            )
        {
            return Err(err(
                s,
                "a parameter cannot be used inside `{ }`: it may be a random variable; \
                 a `#[constant]` one can",
            ));
        }
        Ok(())
    }

    /// Notes a use of `context`, where the mode has one.
    fn context_used(&mut self, span: Span) -> syn::Result<()> {
        match self.mode {
            Mode::Type | Mode::Set | Mode::Inline => {
                self.uses_context = true;
                Ok(())
            }
            _ => Err(err(
                span,
                "`context` is for the constraints of a type and for `randomize_with!`",
            )),
        }
    }

    /// Whether `e` is a Rust value read through fields and constant
    /// indices from `context` or a `#[constant]` parameter (`context.x`,
    /// `config.mid[0]`): a constant, evaluated as Rust code.
    fn rust_value(&mut self, e: &Expr) -> syn::Result<bool> {
        match e {
            Expr::Path(p) => {
                let Some(id) = p.path.get_ident() else {
                    return Ok(false);
                };
                if self.loop_vars.contains(&id.to_string()) || self.lets.contains(&id.to_string()) {
                    return Ok(false);
                }
                if let Mode::Fn { consts, .. } = &self.mode {
                    return Ok(consts.contains(&id.unraw().to_string()));
                }
                if let Mode::RandFn { consts, .. } = &self.mode {
                    return Ok(id == "self" || consts.contains(&id.unraw().to_string()));
                }
                if id == "self" && self.mode == Mode::Set {
                    return Ok(true);
                }
                if id == "context" {
                    self.context_used(id.span())?;
                    return Ok(true);
                }
                Ok(false)
            }
            Expr::Field(f) => self.rust_value(&f.base),
            Expr::Paren(p) => self.rust_value(&p.expr),
            Expr::Index(ix) => Ok(matches!(&*ix.index, Expr::Lit(_)) && self.rust_value(&ix.expr)?),
            _ => Ok(false),
        }
    }

    /// Binds `context` for a body that reads it: the context of `target`'s
    /// randomization, taken from the builder.
    fn context_binding(&self, target: &TokenStream2) -> TokenStream2 {
        if !self.uses_context {
            return TokenStream2::new();
        }
        let rt = rt();
        let b = bv();
        quote! {
            let context = match #b.context::<<#target as #rt::RandStruct>::Context>() {
                ::core::option::Option::Some(c) => c,
                ::core::option::Option::None => return,
            };
        }
    }

    /// `const` assertions that the used fields exist on `target`.
    fn field_checks(&self, target: &TokenStream2) -> TokenStream2 {
        let rt = rt();
        let mut out = TokenStream2::new();
        let mut seen: Vec<&str> = Vec::new();
        for (name, span) in &self.fields {
            if seen.contains(&name.as_str()) {
                continue;
            }
            seen.push(name);
            let msg = format!("no field `{name}` in the randomized struct");
            out.extend(quote_spanned! {*span=>
                const _: () = ::core::assert!(
                    #rt::has_field(<#target as #rt::RandStruct>::FIELDS, #name),
                    #msg
                );
            });
        }
        out
    }
}

fn loc(span: Span) -> TokenStream2 {
    quote_spanned!(span=> ::core::file!(), ::core::line!())
}

fn is_ident(e: &Expr, name: &str) -> bool {
    matches!(e, Expr::Path(p) if p.path.is_ident(name))
}

fn args<const N: usize>(c: &syn::ExprCall) -> syn::Result<[&Expr; N]> {
    let v: Vec<&Expr> = c.args.iter().collect();
    v.try_into()
        .map_err(|_| err(c.span(), format!("expected {N} argument(s)")))
}

fn bin_op(op: &BinOp) -> syn::Result<Ident> {
    let n = match op {
        BinOp::Add(_) => "Add",
        BinOp::Sub(_) => "Sub",
        BinOp::Mul(_) => "Mul",
        BinOp::Div(_) => "Div",
        BinOp::Rem(_) => "Rem",
        BinOp::BitAnd(_) => "And",
        BinOp::BitOr(_) => "Or",
        BinOp::BitXor(_) => "Xor",
        BinOp::Shl(_) => "Shl",
        BinOp::Shr(_) => "Shr",
        BinOp::Eq(_) => "Eq",
        BinOp::Ne(_) => "Ne",
        BinOp::Lt(_) => "Lt",
        BinOp::Le(_) => "Le",
        BinOp::Gt(_) => "Gt",
        BinOp::Ge(_) => "Ge",
        BinOp::And(_) => "LAnd",
        BinOp::Or(_) => "LOr",
        other => {
            return Err(err(
                other.span(),
                "assignment is not allowed in constraints",
            ));
        }
    };
    Ok(Ident::new(n, op.span()))
}

struct DistEntry {
    key: Expr,
    each: bool,
    weight: Expr,
}

struct DistArgs {
    x: Expr,
    entries: Vec<DistEntry>,
}

impl Parse for DistArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let x: Expr = input.parse()?;
        let mut entries = Vec::new();
        while input.parse::<Token![,]>().is_ok() {
            if input.is_empty() {
                break;
            }
            let key = Expr::parse_without_eager_brace(input)?;
            input.parse::<Token![=>]>()?;
            let kw: Ident = input.parse()?;
            let each = match kw.to_string().as_str() {
                "each" => true,
                "total" => false,
                _ => return Err(err(kw.span(), "expected `each` or `total`")),
            };
            let weight = Expr::parse_without_eager_brace(input)?;
            entries.push(DistEntry { key, each, weight });
        }
        Ok(DistArgs { x, entries })
    }
}

// ===========================================================================
// #[randomize]
// ===========================================================================

struct RandFieldSpec {
    ident: Ident,
    name: String,
    ty: syn::Type,
    rand: bool,
    width: Option<syn::LitInt>,
}

/// `#[randomize(context = C)]`.
struct RandomizeArgs {
    context: Option<Type>,
}

impl Parse for RandomizeArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        if input.is_empty() {
            return Ok(RandomizeArgs { context: None });
        }
        let key: Ident = input.parse()?;
        if key != "context" {
            return Err(err(key.span(), "expected `context = Type`"));
        }
        input.parse::<Token![=]>()?;
        let context = input.parse()?;
        Ok(RandomizeArgs {
            context: Some(context),
        })
    }
}

pub fn randomize(attr: TokenStream2, item: TokenStream2) -> syn::Result<TokenStream2> {
    let RandomizeArgs { context } = syn::parse2(attr)?;
    let mut st: ItemStruct = syn::parse2(item)?;
    if !st.generics.params.is_empty() {
        return Err(err(
            st.generics.span(),
            "generic structs are not supported by `#[randomize]`",
        ));
    }
    let Fields::Named(fields) = &mut st.fields else {
        return Err(err(st.span(), "expected a struct with named fields"));
    };
    let mut specs = Vec::new();
    for f in fields.named.iter_mut() {
        let mut rand = false;
        let mut width = None;
        let mut rest = Vec::new();
        for a in f.attrs.drain(..) {
            if a.path().is_ident("rand") {
                rand = true;
                if let syn::Meta::List(_) = &a.meta {
                    a.parse_nested_meta(|m| {
                        if m.path.is_ident("width") {
                            width = Some(m.value()?.parse::<syn::LitInt>()?);
                            Ok(())
                        } else {
                            Err(m.error("expected `width = N`"))
                        }
                    })?;
                }
            } else if a.path().is_ident("randc") {
                return Err(err(a.span(), "`#[randc]` is not supported yet"));
            } else {
                rest.push(a);
            }
        }
        f.attrs = rest;
        let ident = f.ident.clone().expect("named field");
        if ident == "context" {
            return Err(err(
                ident.span(),
                "`context` names the randomization's context in constraints; rename the field",
            ));
        }
        specs.push(RandFieldSpec {
            name: ident.unraw().to_string(),
            ident,
            ty: f.ty.clone(),
            rand,
            width,
        });
    }
    let name = st.ident.clone();
    let rt = rt();
    fields.named.push(syn::parse_quote! {
        #[doc(hidden)]
        pub __rand_state: #rt::RandState<#name>
    });

    let b = bv();
    let field_names: Vec<&String> = specs.iter().map(|s| &s.name).collect();
    let mut consts = TokenStream2::new();
    let mut declare = TokenStream2::new();
    let mut write_back = TokenStream2::new();
    let mut pre = TokenStream2::new();
    let mut post = TokenStream2::new();
    let mut has_order = TokenStream2::new();
    for s in &specs {
        let (id, n) = (&s.ident, &s.name);
        if s.rand {
            let c = format_ident!("{}", upper(n), span = id.span());
            consts.extend(quote! {
                #[allow(dead_code)]
                pub const #c: #rt::FieldName = #rt::FieldName::new(#n);
            });
            let width = match &s.width {
                Some(w) => quote!(::core::option::Option::Some(#w)),
                None => quote!(::core::option::Option::None),
            };
            declare.extend(quote! {
                let __rv_on = __rv_rand && self.__rand_state.is_rand(#n);
                let __rv_p = #b.join(__rv_path, #n);
                if __rv_rand && !__rv_on { #b.note_rand_off(__rv_p); }
                let __rv_o = #rt::RandField::declare(&self.#id, #b, __rv_p, __rv_on, #width);
                __rv_m.push((#n, __rv_o));
            });
            write_back.extend(quote! {
                let __rv_on = self.__rand_state.is_rand(#n);
                #rt::RandField::write_back(&mut self.#id, __rv_sol, __rv_on);
            });
            pre.extend(quote!(#rt::RandField::pre(&mut self.#id);));
            post.extend(quote!(#rt::RandField::post(&mut self.#id);));
            has_order.extend(quote!(|| #rt::RandField::has_order(&self.#id)));
        } else {
            declare.extend(quote! {
                let __rv_p = #b.join(__rv_path, #n);
                let __rv_o = (&#rt::Probe(&self.#id)).declare_state(#b, __rv_p);
                __rv_m.push((#n, __rv_o));
            });
        }
    }
    let list_tys: Vec<&syn::Type> = specs.iter().filter(|s| s.rand).map(|s| &s.ty).collect();
    let name_str = name.to_string();
    let (context_ty, randomize) = match &context {
        None => (
            quote!(()),
            quote! {
                /// Solves the constraints and writes the solution.
                pub fn randomize(&mut self) -> ::core::result::Result<(), #rt::RandError> {
                    <Self as #rt::Randomize>::randomize(self)
                }

                /// Like `randomize`, with a constraint set for this call only.
                pub fn randomize_with<C: #rt::Constraints<Self>>(&mut self, set: C)
                    -> ::core::result::Result<(), #rt::RandError>
                {
                    <Self as #rt::Randomize>::randomize_with(self, set)
                }
            },
        ),
        Some(c) => (
            quote!(#c),
            quote! {
                /// Solves the constraints, which read `context`, and writes
                /// the solution.
                pub fn randomize(&mut self, context: &#c)
                    -> ::core::result::Result<(), #rt::RandError>
                {
                    <Self as #rt::Randomize>::randomize_in(self, context)
                }

                /// Like `randomize`, with a constraint set for this call only.
                pub fn randomize_with<C: #rt::Constraints<Self>>(&mut self, set: C, context: &#c)
                    -> ::core::result::Result<(), #rt::RandError>
                {
                    <Self as #rt::Randomize>::randomize_with_in(self, set, context)
                }
            },
        ),
    };
    Ok(quote! {
        #st

        #[allow(dead_code)]
        impl #name {
            #consts

            #randomize

            /// Attaches a constraint set, kept by the object.
            pub fn with_constraints<C: #rt::Constraints<Self>>(self, set: C) -> Self {
                <Self as #rt::Randomize>::with_constraints(self, set)
            }

            pub fn set_constraints<C: #rt::Constraints<Self>>(&mut self, set: C) {
                <Self as #rt::Randomize>::set_constraints(self, set)
            }

            pub fn clear_constraints(&mut self) {
                <Self as #rt::Randomize>::clear_constraints(self)
            }

            pub fn rand_on(&mut self, f: #rt::FieldName) {
                <Self as #rt::Randomize>::rand_on(self, f)
            }

            pub fn rand_off(&mut self, f: #rt::FieldName) {
                <Self as #rt::Randomize>::rand_off(self, f)
            }

            pub fn rand_off_all(&mut self) {
                <Self as #rt::Randomize>::rand_off_all(self)
            }

            pub fn rand_on_all(&mut self) {
                <Self as #rt::Randomize>::rand_on_all(self)
            }

            pub fn is_rand_on(&self, f: #rt::FieldName) -> bool {
                <Self as #rt::Randomize>::is_rand_on(self, f)
            }

            pub fn constraint_on(&mut self, c: #rt::ConstraintName) {
                <Self as #rt::Randomize>::constraint_on(self, c)
            }

            pub fn constraint_off(&mut self, c: #rt::ConstraintName) {
                <Self as #rt::Randomize>::constraint_off(self, c)
            }

            pub fn is_constraint_on(&self, c: #rt::ConstraintName) -> bool {
                <Self as #rt::Randomize>::is_constraint_on(self, c)
            }

            pub fn srandom(&mut self, seed: u64) {
                <Self as #rt::Randomize>::srandom(self, seed)
            }

            pub fn get_randstate(&self) -> ::core::option::Option<u64> {
                <Self as #rt::Randomize>::get_randstate(self)
            }

            pub fn set_randstate(&mut self, state: u64) {
                <Self as #rt::Randomize>::set_randstate(self, state)
            }
        }

        impl #rt::RandStruct for #name {
            type Context = #context_ty;
            const FIELDS: &'static [&'static str] = &[#(#field_names),*];
            const NAME: &'static str = ::core::concat!(::core::module_path!(), "::", #name_str);
            const HAS_ELEMS: bool = false #(|| <#list_tys as #rt::RandField>::HAS_ELEMS)*;
            const HAS_LIST: bool = false #(|| <#list_tys as #rt::RandField>::HAS_LIST)*;

            fn __state(&self) -> &#rt::RandState<Self> {
                &self.__rand_state
            }

            fn __state_mut(&mut self) -> &mut #rt::RandState<Self> {
                &mut self.__rand_state
            }

            #[allow(unused_variables)]
            fn __fields(&self, #b: &mut #rt::Builder, __rv_path: #rt::PathId, __rv_rand: bool) -> #rt::Operand {
                #[allow(unused_imports)]
                use #rt::{ViaField as _, ViaOther as _};
                let mut __rv_m: ::std::vec::Vec<(&'static str, #rt::Operand)> = ::std::vec::Vec::new();
                #declare
                #rt::Operand::Struct(::std::rc::Rc::new(__rv_m))
            }

            fn __type_blocks(&self, #b: &mut #rt::Builder) {
                #[allow(unused_imports)]
                use #rt::{TcReal as _, TcNone as _};
                (&#rt::TcProbe::<Self>::new()).type_blocks(self, #b)
            }

            fn __has_order(&self) -> bool {
                #[allow(unused_imports)]
                use #rt::{TcReal as _, TcNone as _};
                (&#rt::TcProbe::<Self>::new()).has_order()
                    || self.__rand_state.__has_order()
                    #has_order
            }

            #[allow(unused_variables)]
            fn __write_back(&mut self, __rv_sol: &#rt::Solution) {
                #write_back
            }

            fn __pre(&mut self) {
                #[allow(unused_imports)]
                use #rt::{TcReal as _, TcNone as _};
                (&#rt::TcProbe::<Self>::new()).pre_randomize(self);
                #pre
            }

            fn __post(&mut self) {
                #[allow(unused_imports)]
                use #rt::{TcReal as _, TcNone as _};
                #post
                (&#rt::TcProbe::<Self>::new()).post_randomize(self);
            }
        }

        impl #rt::RandField for #name {
            const HAS_ELEMS: bool = <Self as #rt::RandStruct>::HAS_ELEMS;
            const HAS_LIST: bool = <Self as #rt::RandStruct>::HAS_LIST;

            fn has_order(&self) -> bool {
                #rt::RandStruct::__has_order(self)
            }

            fn declare(&self, b: &mut #rt::Builder, path: #rt::PathId, rand: bool,
                       _width: ::core::option::Option<u32>) -> #rt::Operand {
                #rt::__declare_struct(self, b, path, rand)
            }

            fn write_back(&mut self, sol: &#rt::Solution, rand: bool) {
                if rand {
                    #rt::RandStruct::__write_back(self, sol);
                }
            }

            fn pre(&mut self) {
                #rt::RandStruct::__pre(self)
            }

            fn post(&mut self) {
                #rt::RandStruct::__post(self)
            }
        }
    })
}

// ===========================================================================
// #[constraints]
// ===========================================================================

pub fn constraints(attr: TokenStream2, item: TokenStream2) -> syn::Result<TokenStream2> {
    let target: Option<Type> = if attr.is_empty() {
        None
    } else {
        let a: ForArg = syn::parse2(attr)?;
        Some(a.ty)
    };
    // `#[constraints(for T)] struct Set;` only marks the set.
    if let Ok(st) = syn::parse2::<ItemStruct>(item.clone()) {
        if target.is_none() {
            return Err(err(
                st.span(),
                "on a struct, write `#[constraints(for T)]`; random structs use `#[randomize]`",
            ));
        }
        return Ok(quote!(#st));
    }
    let im: ItemImpl = syn::parse2(item)?;
    if im.trait_.is_some() || !im.generics.params.is_empty() {
        return Err(err(im.span(), "expected `impl Type { .. }`"));
    }
    let self_ty = &im.self_ty;
    let owner = text_of(&quote!(#self_ty));
    let rt = rt();
    let b = bv();
    let mode = if target.is_some() {
        Mode::Set
    } else {
        Mode::Type
    };
    let mut cg = Cg::new(mode.clone());
    let mut consts = TokenStream2::new();
    let mut blocks = TokenStream2::new();
    let mut methods = TokenStream2::new();
    let mut replaces = TokenStream2::new();
    let mut pre = TokenStream2::new();
    let mut post = TokenStream2::new();
    // `#[rand_off(a, b)]` on a set's impl: the fields it turns off while
    // applied, as the target's name constants (a wrong name does not
    // compile).
    let mut rand_off = Vec::new();
    for a in &im.attrs {
        if !a.path().is_ident("rand_off") {
            continue;
        }
        let Some(t) = &target else {
            return Err(err(
                a.span(),
                "`#[rand_off]` is for constraint sets; use `rand_off` on the object",
            ));
        };
        let names = a.parse_args_with(Punctuated::<Ident, Token![,]>::parse_terminated)?;
        for n in names {
            let c = format_ident!("{}", upper(&n.unraw().to_string()), span = n.span());
            rand_off.push(quote!(<#t>::#c));
        }
    }
    let rand_off_fn = if rand_off.is_empty() {
        TokenStream2::new()
    } else {
        quote! {
            fn __rand_off(&self, __rv_f: &str) -> bool {
                [#(#rand_off),*].iter().any(|c| c.name() == __rv_f)
            }
        }
    };
    for it in &im.items {
        let ImplItem::Fn(f) = it else {
            return Err(err(it.span(), "only constraint functions"));
        };
        let mut hook = None;
        let mut rep = Vec::new();
        let mut attrs = Vec::new();
        for a in &f.attrs {
            if a.path().is_ident("pre_randomize") {
                hook = Some(true);
            } else if a.path().is_ident("post_randomize") {
                hook = Some(false);
            } else if a.path().is_ident("replaces") {
                rep.push(a.parse_args::<Path>()?);
            } else {
                attrs.push(a.clone());
            }
        }
        if let Some(is_pre) = hook {
            if mode == Mode::Set {
                return Err(err(f.span(), "hooks belong to the random struct"));
            }
            let mut m = f.clone();
            m.attrs = attrs;
            let id = &m.sig.ident;
            if is_pre {
                pre.extend(quote!(self.#id();));
            } else {
                post.extend(quote!(self.#id();));
            }
            methods.extend(quote!(#m));
            continue;
        }
        if !f.sig.inputs.is_empty() || !matches!(f.sig.output, ReturnType::Default) {
            return Err(err(
                f.sig.span(),
                "a constraint block is `fn name() { .. }`, without parameters",
            ));
        }
        let fname = f.sig.ident.unraw().to_string();
        let cname = format_ident!("{}", upper(&fname), span = f.sig.ident.span());
        consts.extend(quote! {
            #[allow(dead_code)]
            pub const #cname: #rt::ConstraintName = #rt::ConstraintName::new(#owner, #fname);
        });
        let body = cg.block(&f.block)?;
        blocks.extend(quote! {
            #b.block(Self::#cname, |#b| { #body });
        });
        for r in rep {
            if mode != Mode::Set {
                return Err(err(r.span(), "`#[replaces]` is for constraint sets"));
            }
            let t = target.as_ref().expect("set target");
            let c = replaced_const(&r, t)?;
            replaces.extend(quote!(__rv_out.push(#c);));
        }
    }
    let checks = match &target {
        Some(t) => cg.field_checks(&quote!(#t)),
        None => cg.field_checks(&quote!(#self_ty)),
    };
    let binding = match &target {
        Some(t) => cg.context_binding(&quote!(#t)),
        None => cg.context_binding(&quote!(#self_ty)),
    };
    let order = cg.order_expr();
    let tr = match &target {
        None => quote! {
            impl #rt::TypeConstraints for #self_ty {
                const HAS_ORDER: bool = #order;
                #[allow(unused_variables, unused_braces, clippy::all)]
                fn __type_blocks(&self, #b: &mut #rt::Builder) {
                    #binding
                    #blocks
                }
                fn __pre_randomize(&mut self) { #pre }
                fn __post_randomize(&mut self) { #post }
            }
        },
        Some(t) => quote! {
            impl #rt::Constraints<#t> for #self_ty {
                #[allow(unused_variables, unused_braces, clippy::all)]
                fn __blocks(&self, #b: &mut #rt::Builder) {
                    #binding
                    #blocks
                }
                fn __replaces(&self, __rv_out: &mut ::std::vec::Vec<#rt::ConstraintName>) {
                    #replaces
                }
                #rand_off_fn
                fn __has_order(&self) -> bool {
                    #order
                }
            }

            // Given to one call of a `#[rand_fn]` function.
            impl #rt::FnConstraints<#t> for #self_ty {
                fn __fn_blocks(&self, #b: &mut #rt::Builder) {
                    <Self as #rt::Constraints<#t>>::__blocks(self, #b)
                }
                fn __fn_replaces(&self, __rv_out: &mut ::std::vec::Vec<#rt::ConstraintName>) {
                    <Self as #rt::Constraints<#t>>::__replaces(self, __rv_out)
                }
                fn __fn_rand_off(&self, __rv_f: &str) -> bool {
                    <Self as #rt::Constraints<#t>>::__rand_off(self, __rv_f)
                }
                fn __fn_has_order(&self) -> bool {
                    #order
                }
            }
        },
    };
    Ok(quote! {
        #[allow(dead_code)]
        impl #self_ty {
            #consts
            #methods
        }
        #tr
        #checks
    })
}

struct ForArg {
    ty: Type,
}

impl Parse for ForArg {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        input.parse::<Token![for]>()?;
        Ok(ForArg { ty: input.parse()? })
    }
}

/// `#[replaces(name)]` -> `<Target>::NAME`; `#[replaces(Set::name)]` ->
/// `Set::NAME`.
fn replaced_const(p: &Path, target: &Type) -> syn::Result<TokenStream2> {
    let last = p.segments.last().expect("non-empty path");
    let c = format_ident!(
        "{}",
        upper(&last.ident.unraw().to_string()),
        span = last.ident.span()
    );
    if p.segments.len() == 1 {
        Ok(quote!(<#target>::#c))
    } else {
        let mut prefix: Punctuated<syn::PathSegment, Token![::]> = Punctuated::new();
        for s in p.segments.iter().take(p.segments.len() - 1) {
            prefix.push(s.clone());
        }
        Ok(quote!(#prefix::#c))
    }
}

// ===========================================================================
// #[constraint_fn]
// ===========================================================================

pub fn constraint_fn(attr: TokenStream2, item: TokenStream2) -> syn::Result<TokenStream2> {
    if !attr.is_empty() {
        return Err(err(attr.span(), "`#[constraint_fn]` takes no arguments"));
    }
    let f: ItemFn = syn::parse2(item)?;
    let rt = rt();
    let b = bv();
    let name = f.sig.ident.clone();
    let mut params = Vec::new();
    let mut consts = Vec::new();
    let mut casts = TokenStream2::new();
    let mut new_inputs = TokenStream2::new();
    for a in &f.sig.inputs {
        let FnArg::Typed(pt) = a else {
            return Err(err(a.span(), "constraint functions take no `self`"));
        };
        let Pat::Ident(pi) = &*pt.pat else {
            return Err(err(pt.pat.span(), "expected a parameter name"));
        };
        let id = &pi.ident;
        let ty = &pt.ty;
        let mut is_const = false;
        for at in &pt.attrs {
            if at.path().is_ident("constant") && matches!(at.meta, syn::Meta::Path(_)) {
                is_const = true;
            } else {
                return Err(err(at.span(), "a parameter takes only `#[constant]`"));
            }
        }
        params.push(id.unraw().to_string());
        if is_const {
            consts.push(id.unraw().to_string());
            new_inputs.extend(quote!(#id: impl #rt::ConstParam<#ty>,));
            casts.extend(quote!(let #id: &#ty = #rt::ConstParam::get(&#id);));
        } else {
            new_inputs.extend(quote!(#id: impl #rt::IntoOperand,));
            casts.extend(quote! {
                let #id = #rt::IntoOperand::into_operand(#id, #b);
                let #id = #b.cast::<#ty>(#id);
            });
        }
    }
    let mut cg = Cg::new(Mode::Fn {
        name: name.to_string(),
        params,
        consts,
    });
    let fname = name.to_string();
    let vis = &f.vis;
    let attrs = &f.attrs;
    // Beside the function, a type of its name (in the other namespace, so
    // that importing the function imports it too) telling whether its
    // constraints hold a `solve_order`, for its callers' to tell theirs.
    let cfgs: Vec<_> = attrs.iter().filter(|a| a.path().is_ident("cfg")).collect();
    let companion = |order: TokenStream2| {
        quote! {
            #(#cfgs)*
            #[doc(hidden)]
            #[allow(non_camel_case_types, dead_code)]
            #vis struct #name {}

            #(#cfgs)*
            impl #name {
                #[doc(hidden)]
                pub const __RV_ORDER: bool = #order;
            }
        }
    };
    // Returning nothing: constraint items, `soft` and `dist!` among them,
    // added to the caller's as if written there.
    let ReturnType::Type(_, ret) = &f.sig.output else {
        let mut body = TokenStream2::new();
        for s in &f.block.stmts {
            body.extend(cg.stmt(s, true)?);
        }
        let companion = companion(cg.order_expr());
        return Ok(quote! {
            #companion

            #(#attrs)*
            #[allow(unused_variables, unused_braces, clippy::all)]
            #vis fn #name(#b: &mut #rt::Builder, #new_inputs) -> #rt::ConstraintItems {
                #casts
                if !#b.fn_enter(#fname) {
                    return #rt::ConstraintItems;
                }
                #body
                #b.fn_exit_items()
            }
        });
    };
    // Returning a value: one expression, which the call stands for.
    let is_bool = matches!(&**ret, Type::Path(p) if p.path.is_ident("bool"));
    // `let`s may name parts of it first.
    let stmts = f.block.stmts.as_slice();
    let (Some(Stmt::Expr(e, None)), true) = (
        stmts.last(),
        stmts[..stmts.len().saturating_sub(1)]
            .iter()
            .all(|s| matches!(s, Stmt::Local(_))),
    ) else {
        return Err(err(
            f.block.span(),
            "a constraint function returning a value has one expression as its body, \
             after `let`s if any; constraint items go in one returning nothing",
        ));
    };
    let mut lets = TokenStream2::new();
    for s in &stmts[..stmts.len() - 1] {
        lets.extend(cg.stmt(s, false)?);
    }
    let tail = cg.expr(e)?;
    let exit = if is_bool {
        quote! {
            let __rv_tail = #tail;
            #b.fn_exit_bool(__rv_tail)
        }
    } else {
        quote! {
            let __rv_tail = #tail;
            #b.fn_exit_value::<#ret>(__rv_tail)
        }
    };
    let companion = companion(cg.order_expr());
    Ok(quote! {
        #companion
        #(#attrs)*
        #[allow(unused_variables, unused_braces, clippy::all)]
        #vis fn #name(#b: &mut #rt::Builder, #new_inputs) -> #rt::Operand {
            #casts
            if !#b.fn_enter(#fname) {
                return #b.bool_lit(false);
            }
            #lets
            #exit
        }
    })
}

// ===========================================================================
// #[derive(RandEnum)]
// ===========================================================================

pub fn rand_enum(item: TokenStream2) -> syn::Result<TokenStream2> {
    let e: ItemEnum = syn::parse2(item)?;
    let rt = rt();
    let name = &e.ident;
    let mut next: i128 = 0;
    let mut values = Vec::new();
    for v in &e.variants {
        if !matches!(v.fields, Fields::Unit) {
            return Err(err(v.span(), "`RandEnum` needs variants without fields"));
        }
        if let Some((_, d)) = &v.discriminant {
            next = discriminant(d)?;
        }
        values.push((v.ident.clone(), next));
        next += 1;
    }
    if values.is_empty() {
        return Err(err(e.span(), "`RandEnum` needs at least one variant"));
    }
    let (min, max) = (
        values.iter().map(|v| v.1).min().expect("non-empty"),
        values.iter().map(|v| v.1).max().expect("non-empty"),
    );
    let signed = min < 0;
    let bits = |v: i128| -> u32 {
        if v < 0 {
            128 - (!v).leading_zeros() + 1
        } else {
            (128 - v.leading_zeros()).max(1) + signed as u32
        }
    };
    let width = bits(min).max(bits(max));
    let idents: Vec<&Ident> = values.iter().map(|v| &v.0).collect();
    let vals: Vec<i128> = values.iter().map(|v| v.1).collect();
    Ok(quote! {
        impl #rt::RandValue for #name {
            const TY: ::core::option::Option<#rt::Ty> = ::core::option::Option::Some(#rt::Ty {
                width: #width,
                signed: #signed,
            });

            fn domain() -> ::core::option::Option<::std::vec::Vec<#rt::BigInt>> {
                ::core::option::Option::Some(::std::vec![#(#rt::BigInt::from(#vals)),*])
            }

            fn to_bigint(&self) -> #rt::BigInt {
                match self {
                    #(#name::#idents => #rt::BigInt::from(#vals),)*
                }
            }

            fn from_bigint(v: &#rt::BigInt) -> Self {
                let v = i128::try_from(v).expect("solved value in range");
                #(if v == #vals { return #name::#idents; })*
                ::core::unreachable!("a value outside the variants")
            }
        }
    })
}

fn discriminant(e: &Expr) -> syn::Result<i128> {
    match e {
        Expr::Lit(ExprLit {
            lit: Lit::Int(i), ..
        }) => i.base10_parse(),
        Expr::Unary(u) if matches!(u.op, UnOp::Neg(_)) => Ok(-discriminant(&u.expr)?),
        other => Err(err(other.span(), "`RandEnum` needs literal discriminants")),
    }
}

// ===========================================================================
// randomize_with!, std_randomize!, randcase!
// ===========================================================================

/// `obj, { .. }`, or `obj, context, { .. }`.
struct WithArgs {
    obj: Expr,
    context: Option<Expr>,
    block: Block,
}

impl Parse for WithArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let obj = input.parse()?;
        input.parse::<Token![,]>()?;
        let context = if input.peek(syn::token::Brace) {
            None
        } else {
            let c = input.parse()?;
            input.parse::<Token![,]>()?;
            Some(c)
        };
        let block = input.parse()?;
        Ok(WithArgs {
            obj,
            context,
            block,
        })
    }
}

pub fn randomize_with(input: TokenStream2) -> syn::Result<TokenStream2> {
    let WithArgs {
        obj,
        context,
        block,
    } = syn::parse2(input)?;
    let rt = rt();
    let b = bv();
    let mut cg = Cg::new(Mode::Inline);
    let body = cg.block(&block)?;
    let order = cg.order_expr();
    match context {
        None => {
            if cg.uses_context {
                return Err(err(
                    block.span(),
                    "the constraints read `context`: give it, `randomize_with!(obj, &context, { .. })`",
                ));
            }
            Ok(quote! {
                #rt::Randomize::__randomize_inline(
                    &mut #obj,
                    &|#b: &mut #rt::Builder| {
                        #[allow(unused_braces)]
                        { #body }
                    },
                    #order,
                )
            })
        }
        Some(c) => Ok(quote! {
            {
                let context = #c;
                #rt::Randomize::__randomize_inline_in(
                    &mut #obj,
                    &|#b: &mut #rt::Builder| {
                        #[allow(unused_braces)]
                        { #body }
                    },
                    #order,
                    context,
                )
            }
        }),
    }
}

struct StdArgs {
    vars: Vec<Ident>,
    block: Block,
}

impl Parse for StdArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let content;
        syn::bracketed!(content in input);
        let vars = Punctuated::<Ident, Token![,]>::parse_terminated(&content)?
            .into_iter()
            .collect();
        input.parse::<Token![,]>()?;
        let block = input.parse()?;
        Ok(StdArgs { vars, block })
    }
}

pub fn std_randomize(input: TokenStream2) -> syn::Result<TokenStream2> {
    let StdArgs { vars, block } = syn::parse2(input)?;
    let rt = rt();
    let b = bv();
    let mut cg = Cg::new(Mode::Std);
    let body = cg.block(&block)?;
    let names: Vec<String> = vars.iter().map(|v| v.to_string()).collect();
    Ok(quote! {
        match #rt::__std_randomize(
            &|#b: &mut #rt::Builder| {
                let mut __rv_m: ::std::vec::Vec<(&'static str, #rt::Operand)> = ::std::vec::Vec::new();
                #(
                    let __rv_p = #b.root();
                    let __rv_p = #b.join(__rv_p, #names);
                    let __rv_o = #rt::RandField::declare(&#vars, #b, __rv_p, true, ::core::option::Option::None);
                    __rv_m.push((#names, __rv_o));
                )*
                #rt::Operand::Struct(::std::rc::Rc::new(__rv_m))
            },
            &|#b: &mut #rt::Builder| {
                #[allow(unused_braces)]
                { #body }
            },
        ) {
            ::core::result::Result::Ok(__rv_s) => {
                #( #rt::RandField::write_back(&mut #vars, &__rv_s, true); )*
                ::core::result::Result::Ok(())
            }
            ::core::result::Result::Err(e) => ::core::result::Result::<(), #rt::RandError>::Err(e),
        }
    })
}

struct CaseArm {
    weight: Expr,
    body: Expr,
}

struct CaseArgs {
    arms: Vec<CaseArm>,
}

impl Parse for CaseArgs {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut arms = Vec::new();
        while !input.is_empty() {
            let weight = Expr::parse_without_eager_brace(input)?;
            input.parse::<Token![=>]>()?;
            let body: Expr = input.parse()?;
            arms.push(CaseArm { weight, body });
            if input.parse::<Token![,]>().is_err() {
                break;
            }
        }
        Ok(CaseArgs { arms })
    }
}

pub fn randcase(input: TokenStream2) -> syn::Result<TokenStream2> {
    let CaseArgs { arms } = syn::parse2(input)?;
    let rt = rt();
    let weights = arms.iter().map(|a| &a.weight);
    let idx = 0..arms.len();
    let bodies = arms.iter().map(|a| &a.body);
    Ok(quote! {
        match #rt::__randcase_pick(&[#((#weights) as u64),*]) {
            #(::core::option::Option::Some(#idx) => { #bodies; })*
            _ => {}
        }
    })
}

// ===========================================================================
// with!, #[rand_fn]
// ===========================================================================

/// `with! { constraints }`: inline constraints as a value, for one call of
/// a `#[rand_fn]` function.
pub fn with(input: TokenStream2) -> syn::Result<TokenStream2> {
    let block: Block = syn::parse2(quote!({ #input }))?;
    let rt = rt();
    let b = bv();
    let mut cg = Cg::new(Mode::Inline);
    let body = cg.block(&block)?;
    if cg.uses_context {
        return Err(err(
            block.span(),
            "`with!` has no `context`: read the caller's values as `local::x` or `{ .. }`",
        ));
    }
    let order = cg.order_expr();
    Ok(quote! {
        #rt::FnBlocks(|#b: &mut #rt::Builder| {
            #b.inline_block(|#b| {
                #[allow(unused_braces)]
                { #body }
            });
        }, #order)
    })
}

/// `#[rand_fn]` on a free function or an inherent `impl` block.
pub fn rand_fn(attr: TokenStream2, item: TokenStream2) -> syn::Result<TokenStream2> {
    if !attr.is_empty() {
        return Err(err(attr.span(), "`#[rand_fn]` takes no arguments"));
    }
    if let Ok(f) = syn::parse2::<ItemFn>(item.clone()) {
        let Some((st, func)) = rand_fn_one(&f.attrs, &f.vis, &f.sig, &f.block, None)? else {
            return Err(err(f.sig.span(), "`#[rand_fn]` needs a `#[rand]` argument"));
        };
        return Ok(quote!(#st #func));
    }
    let mut im: ItemImpl = syn::parse2(item)?;
    if let Some((_, path, _)) = &im.trait_ {
        return Err(err(
            path.span(),
            "`#[rand_fn]` is for an inherent `impl`: a trait fixes its methods' signatures",
        ));
    }
    if !im.generics.params.is_empty() {
        return Err(err(
            im.generics.span(),
            "generic `impl`s are not supported by `#[rand_fn]`",
        ));
    }
    let owner = match &*im.self_ty {
        Type::Path(p) if p.qself.is_none() => p.path.segments.last().map(|s| s.ident.clone()),
        _ => None,
    };
    let Some(owner) = owner else {
        return Err(err(im.self_ty.span(), "expected a type's name"));
    };
    let mut structs = TokenStream2::new();
    for it in &mut im.items {
        let ImplItem::Fn(f) = it else {
            continue;
        };
        if let Some((st, func)) = rand_fn_one(&f.attrs, &f.vis, &f.sig, &f.block, Some(&owner))? {
            structs.extend(st);
            *it = ImplItem::Verbatim(func);
        }
    }
    Ok(quote!(#structs #im))
}

/// `set_address` -> `SetAddress`.
fn camel(name: &str) -> String {
    name.split('_')
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        })
        .collect()
}

fn is_constraint(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| a.path().is_ident("constraint"))
}

/// Rewrites one function with `#[rand]` arguments into the struct of its
/// random arguments and the function that solves them before its body;
/// `None` for a function without any.
fn rand_fn_one(
    attrs: &[syn::Attribute],
    vis: &syn::Visibility,
    sig: &syn::Signature,
    block: &Block,
    owner: Option<&Ident>,
) -> syn::Result<Option<(TokenStream2, TokenStream2)>> {
    let rt = rt();
    let random = crate::random();
    let b = bv();

    // The arguments: the `#[rand]` ones leave the signature.
    let mut rand = Vec::new();
    let mut consts = Vec::new();
    let mut inputs: Punctuated<FnArg, Token![,]> = Punctuated::new();
    for input in &sig.inputs {
        let FnArg::Typed(pt) = input else {
            inputs.push(input.clone());
            continue;
        };
        let (rand_attrs, others): (Vec<_>, Vec<_>) = pt
            .attrs
            .iter()
            .cloned()
            .partition(|a| a.path().is_ident("rand"));
        let Some(rand_attr) = rand_attrs.first() else {
            if let Pat::Ident(pi) = &*pt.pat {
                consts.push(pi.ident.unraw().to_string());
            }
            inputs.push(input.clone());
            continue;
        };
        let Pat::Ident(pi) = &*pt.pat else {
            return Err(err(pt.pat.span(), "a `#[rand]` argument needs a name"));
        };
        if pi.by_ref.is_some() || pi.subpat.is_some() {
            return Err(err(pi.span(), "a `#[rand]` argument needs a name"));
        }
        if !others.is_empty() {
            return Err(err(
                others[0].span(),
                "a `#[rand]` argument takes no other attribute",
            ));
        }
        rand.push((
            pi.ident.clone(),
            pi.mutability,
            (*pt.ty).clone(),
            rand_attr.clone(),
        ));
    }

    // The function's constraints: `#[constraint] let name = || { .. };` at
    // the start of its body.
    let mut own = Vec::new();
    let mut rest = Vec::new();
    for s in &block.stmts {
        let Stmt::Local(l) = s else {
            rest.push(s.clone());
            continue;
        };
        if !is_constraint(&l.attrs) {
            rest.push(s.clone());
            continue;
        }
        if !rest.is_empty() {
            return Err(err(
                l.span(),
                "`#[constraint]` goes at the start of the function's body",
            ));
        }
        let Pat::Ident(pi) = &l.pat else {
            return Err(err(l.pat.span(), "expected `let name = || { .. };`"));
        };
        let body = match l.init.as_ref().map(|i| &*i.expr) {
            Some(Expr::Closure(c)) if c.inputs.is_empty() => match &*c.body {
                Expr::Block(bl) => bl.block.clone(),
                other => return Err(err(other.span(), "expected a block: `|| { .. }`")),
            },
            _ => return Err(err(l.span(), "expected `let name = || { .. };`")),
        };
        own.push((pi.ident.unraw().to_string(), body));
    }
    if rand.is_empty() {
        if let Some(Stmt::Local(l)) = block.stmts.iter().find(|s| match s {
            Stmt::Local(l) => is_constraint(&l.attrs),
            _ => false,
        }) {
            return Err(err(
                l.span(),
                "`#[constraint]` needs a `#[rand]` argument; a precondition is a plain `assert!`",
            ));
        }
        return Ok(None);
    }

    // The struct of the random arguments.
    let fname = sig.ident.unraw().to_string();
    let args_name = format_ident!(
        "{}{}Args",
        owner.map(|o| o.to_string()).unwrap_or_default(),
        camel(&fname),
        span = sig.ident.span()
    );
    let owner_str = match owner {
        Some(o) => format!("{o}::{fname}"),
        None => fname.clone(),
    };
    let doc = format!("The random arguments of `{owner_str}`, for its constraints.");
    let fields = rand.iter().map(|(id, _, ty, a)| quote!(#a #vis #id: #ty));
    let st = randomize(
        TokenStream2::new(),
        quote! {
            #[doc = #doc]
            #vis struct #args_name { #(#fields),* }
        },
    )?;

    // The function's own constraints, built where `self` and its other
    // arguments are in scope.
    let mut cg = Cg::new(Mode::RandFn {
        rand: rand.iter().map(|r| r.0.unraw().to_string()).collect(),
        consts,
    });
    let mut blocks = TokenStream2::new();
    for (name, body) in &own {
        let body = cg.block(body)?;
        blocks.extend(quote! {
            #b.block(#rt::ConstraintName::new(#owner_str, #name), |#b| { #body });
        });
    }
    let order = cg.order_expr();

    // The signature: the constraints in place of the random arguments.
    let mut sig = sig.clone();
    inputs.push(syn::parse_quote!(__rv_constraints: impl #rt::FnConstraints<#args_name>));
    sig.inputs = inputs;
    let returns_result = match &sig.output {
        ReturnType::Type(_, ty) => matches!(&**ty, Type::Path(p)
            if p.path.segments.last().is_some_and(|s| s.ident == "Result")),
        ReturnType::Default => false,
    };
    // The body runs as a closure called at once (an `async move` block
    // awaited at once), so that a `return` in it returns its value.
    let stmts = quote!(#(#rest)*);
    let run = if sig.asyncness.is_some() {
        quote!(async move { #stmts }.await)
    } else {
        quote!((move || { #stmts })())
    };
    let body = if returns_result {
        run
    } else {
        let ret = match &sig.output {
            ReturnType::Type(_, ty) => quote!(#ty),
            ReturnType::Default => quote!(()),
        };
        sig.output = syn::parse_quote!(-> ::core::result::Result<#ret, #random::RandError>);
        quote!(::core::result::Result::Ok(#run))
    };
    let inits = rand
        .iter()
        .map(|(id, ..)| quote!(#id: ::core::default::Default::default()));
    let binds = rand
        .iter()
        .map(|(id, m, ..)| quote!(let #m #id = __rv_args.#id;));
    let func = quote! {
        #(#attrs)*
        #[allow(clippy::redundant_closure_call)]
        #vis #sig {
            let mut __rv_args = #args_name {
                #(#inits,)*
                __rand_state: ::core::default::Default::default(),
            };
            {
                #[allow(unused_variables, unused_braces, clippy::all)]
                let __rv_own = #rt::FnBlocks(|#b: &mut #rt::Builder| { #blocks }, #order);
                #rt::__randomize_fn(&mut __rv_args, &(__rv_own, __rv_constraints))?;
            }
            #(#binds)*
            #body
        }
    };
    Ok(Some((st, func)))
}

/// The shape of a loop's passes over elements: what its pattern takes
/// apart.
enum Shape {
    Elem,
    Index,
    Pair(Box<Shape>, Box<Shape>),
}

/// Whether `e` is an iterator of arrays' elements: `a.iter()`, or `zip`,
/// `enumerate` or `rev` of one.
fn is_iterator(e: &Expr) -> bool {
    match e {
        Expr::Paren(p) => is_iterator(&p.expr),
        Expr::MethodCall(m) => match m.method.to_string().as_str() {
            "iter" => m.args.is_empty(),
            _ => is_iterator(&m.receiver),
        },
        _ => false,
    }
}

/// The names a loop's pattern binds: each with the path to its value in
/// the pass (`__rv_p.fst()`), and whether it is the index.
fn bind_pattern(
    pat: &Pat,
    shape: &Shape,
    path: TokenStream2,
    out: &mut Vec<(Ident, TokenStream2, bool)>,
) -> syn::Result<()> {
    match (pat, shape) {
        (Pat::Wild(_), _) => Ok(()),
        (Pat::Paren(p), _) => bind_pattern(&p.pat, shape, path, out),
        (Pat::Ident(pi), Shape::Elem | Shape::Index)
            if pi.by_ref.is_none() && pi.mutability.is_none() && pi.subpat.is_none() =>
        {
            out.push((pi.ident.clone(), path, matches!(shape, Shape::Index)));
            Ok(())
        }
        (Pat::Tuple(t), Shape::Pair(a, b)) if t.elems.len() == 2 => {
            bind_pattern(&t.elems[0], a, quote!(#path.fst()), out)?;
            bind_pattern(&t.elems[1], b, quote!(#path.snd()), out)
        }
        (Pat::Tuple(_), _) | (Pat::Ident(_), Shape::Pair(..)) => Err(err(
            pat.span(),
            "the pattern does not match the iterator: `zip` and `enumerate` give pairs",
        )),
        _ => Err(err(pat.span(), "expected a name, `_` or a pair `(a, b)`")),
    }
}
