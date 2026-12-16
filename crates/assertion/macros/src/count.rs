//! The counts of `delay`, `happen`, `repeat` and `past`: integer literals,
//! or constants (`#[constant]`) with a declared range. The range sizes
//! what is generated (an NFA's states, the samples kept); the constant's
//! value, known when the block is bound, narrows it at run time. What the
//! range decides is decided here, so a literal's code tests nothing.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use proc_macro2::TokenStream as TokenStream2;
use quote::quote;
use syn::ext::IdentExt;
use syn::spanned::Spanned;
use syn::{Expr, Ident, Lit, Member, RangeLimits};

/// One bound of a count, within `min..=max`: equal for a literal.
#[derive(Clone)]
pub(crate) struct Bound {
    pub min: usize,
    pub max: usize,
    /// The constant read, and its first name (`config` of
    /// `config.max_wait`); `None` for a literal.
    constant: Option<(Expr, Ident)>,
}

/// A condition on a count: decided by the range, or tested at run time.
pub(crate) enum Test {
    Always,
    Never,
    When(TokenStream2),
}

impl Bound {
    pub fn literal(n: usize) -> Self {
        Bound {
            min: n,
            max: n,
            constant: None,
        }
    }

    /// The bound's value in the generated code, a `usize`.
    pub fn value(&self) -> TokenStream2 {
        match &self.constant {
            None => {
                let n = self.min;
                quote!(#n)
            }
            Some((expr, _)) => quote!((#expr as usize)),
        }
    }

    /// Whether the bound is at most `n`.
    pub fn at_most(&self, n: usize) -> Test {
        if self.max <= n {
            Test::Always
        } else if self.min > n {
            Test::Never
        } else {
            let value = self.value();
            Test::When(quote!(#value <= #n))
        }
    }

    /// Whether the bound is more than `n`.
    pub fn more_than(&self, n: usize) -> Test {
        if self.min > n {
            Test::Always
        } else if self.max <= n {
            Test::Never
        } else {
            let value = self.value();
            Test::When(quote!(#value > #n))
        }
    }

    pub fn is_literal(&self) -> bool {
        self.constant.is_none()
    }

    /// The constant's first name, if the bound is one.
    pub fn name(&self) -> Option<&Ident> {
        self.constant.as_ref().map(|(_, name)| name)
    }
}

/// A count or a range of them: `n`, `m..=n`, `m..` (`max` is `None`).
#[derive(Clone)]
pub(crate) struct Count {
    pub min: Bound,
    pub max: Option<Bound>,
}

impl Count {
    /// `m..`, for a literal `m`.
    pub fn from(min: usize) -> Self {
        Count {
            min: Bound::literal(min),
            max: None,
        }
    }

    pub fn bounds(&self) -> impl Iterator<Item = &Bound> {
        std::iter::once(&self.min).chain(&self.max)
    }

    pub fn is_literal(&self) -> bool {
        self.bounds().all(Bound::is_literal)
    }

    /// The NFA states a delay takes: one per cycle counted, the last one
    /// staying for an unbounded delay.
    pub fn delay_states(&self) -> usize {
        match &self.max {
            Some(max) => max.max,
            None => self.min.max.max(1),
        }
    }
}

/// The block's constants, as counts may name them.
#[derive(Default)]
pub(crate) struct Constants {
    names: HashSet<String>,
    /// The ranges declared, by path (`max_wait`, `config.burst.len`).
    ranges: HashMap<String, (usize, usize)>,
    /// The counts whose bounds may cross (`m..=n` with `m > n`): their
    /// checks when the block is bound.
    checks: RefCell<Vec<TokenStream2>>,
}

impl Constants {
    pub fn insert(&mut self, name: &Ident) {
        self.names.insert(name.unraw().to_string());
    }

    pub fn insert_range(&mut self, path: &[Ident], min: usize, max: usize) {
        let path: Vec<String> = path.iter().map(|i| i.unraw().to_string()).collect();
        self.ranges.insert(path.join("."), (min, max));
    }

    pub fn take_checks(&self) -> Vec<TokenStream2> {
        self.checks.take()
    }

    /// `expr` as a bound: an integer literal, or a constant with a range.
    pub fn bound(&self, expr: &Expr) -> syn::Result<Bound> {
        let expr = strip(expr);
        if let Expr::Lit(lit) = expr
            && let Lit::Int(int) = &lit.lit
        {
            return Ok(Bound::literal(int.base10_parse()?));
        }
        if let Some((name, path)) = path(expr)
            && self.names.contains(&name.unraw().to_string())
        {
            let Some((min, max)) = self.ranges.get(&path) else {
                let member = path.split_once('.').map(|(_, member)| member);
                let range = match member {
                    Some(member) => format!("range({member} = 1..=16)"),
                    None => "range = 1..=16".to_string(),
                };
                return Err(syn::Error::new(
                    expr.span(),
                    format!(
                        "a constant used as a count has its range declared: `#[constant({range})]`"
                    ),
                ));
            };
            return Ok(Bound {
                min: *min,
                max: *max,
                constant: Some((expr.clone(), name)),
            });
        }
        Err(syn::Error::new(
            expr.span(),
            "a count is an integer literal, or a `#[constant]` with a range",
        ))
    }

    /// `n`, `m..=n` or `m..`.
    pub fn count(&self, arg: &Expr) -> syn::Result<Count> {
        let arg = strip(arg);
        let Expr::Range(range) = arg else {
            let n = self.bound(arg)?;
            return Ok(Count {
                min: n.clone(),
                max: Some(n),
            });
        };
        let min = match &range.start {
            Some(start) => self.bound(start)?,
            None => Bound::literal(0),
        };
        let max = match (&range.limits, &range.end) {
            (RangeLimits::Closed(_), Some(end)) => Some(self.bound(end)?),
            (RangeLimits::HalfOpen(_), None) => None,
            _ => {
                return Err(syn::Error::new(range.span(), "a range is `m..=n` or `m..`"));
            }
        };
        if let Some(max) = &max {
            if max.max < min.min {
                return Err(syn::Error::new(range.span(), "an empty range"));
            }
            if max.min < min.max {
                let text = quote!(#arg).to_string();
                let (min, max) = (min.value(), max.value());
                self.checks.borrow_mut().push(quote! {
                    let (min, max): (usize, usize) = (#min, #max);
                    if min > max {
                        return ::core::result::Result::Err(
                            ::std::format!("the count `{}` is an empty range, {}..={}", #text, min, max)
                        );
                    }
                });
            }
        }
        Ok(Count { min, max })
    }

    /// A repetition's count: a range may start at 0 (none at all: the
    /// element is skipped, and what follows goes on at the same cycle), but
    /// a count, and a range's end, is 1 or more.
    pub fn repetitions(&self, arg: &Expr, what: &str) -> syn::Result<Count> {
        let count = self.count(arg)?;
        if count.max.as_ref().is_some_and(|max| max.min == 0) {
            return Err(syn::Error::new(
                arg.span(),
                format!("{what}'s count is 1 or more; a range may start at 0 (`0..=2`)"),
            ));
        }
        Ok(count)
    }
}

/// `expr` out of its parentheses and the groups a named item's arguments
/// are put in.
fn strip(expr: &Expr) -> &Expr {
    match expr {
        Expr::Paren(e) => strip(&e.expr),
        Expr::Group(e) => strip(&e.expr),
        expr => expr,
    }
}

/// `a` or `a.b.c`: its first name, and the path.
fn path(expr: &Expr) -> Option<(Ident, String)> {
    match strip(expr) {
        Expr::Path(p) if p.qself.is_none() => {
            let ident = p.path.get_ident()?;
            Some((ident.clone(), ident.unraw().to_string()))
        }
        Expr::Field(f) => {
            let (name, path) = path(&f.base)?;
            let Member::Named(member) = &f.member else {
                return None;
            };
            Some((name, format!("{path}.{}", member.unraw())))
        }
        _ => None,
    }
}
