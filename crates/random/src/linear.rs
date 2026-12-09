//! Linear forms of expressions: a sum of variables and other terms times
//! constants, plus a constant. `+`, `-` and `*` are exact here (they never
//! overflow), so the form has the expression's value: terms can be
//! gathered (`100 - c < c` as `2c - 100 > 0`) and moved across an
//! equation.

use std::collections::BTreeMap;

use num_bigint::BigInt;
use num_traits::{One, Signed, Zero};

use super::ir::{BinOp, Expr, UnOp, VarId};
use super::value::Ty;

/// `sum(coef * var) + sum(coef * term) + konst`.
#[derive(Clone, Debug, Default)]
pub struct Lin {
    pub vars: BTreeMap<VarId, (BigInt, Ty)>,
    /// Terms that are not linear (`x / 4`, `a * b`), each kept whole.
    pub terms: Vec<(BigInt, Expr)>,
    pub konst: BigInt,
}

impl Lin {
    fn scale(mut self, k: &BigInt) -> Lin {
        for (c, _) in self.vars.values_mut() {
            *c *= k;
        }
        for (c, _) in &mut self.terms {
            *c *= k;
        }
        self.konst *= k;
        self.vars.retain(|_, (c, _)| !c.is_zero());
        self.terms.retain(|(c, _)| !c.is_zero());
        self
    }

    fn add(mut self, other: Lin) -> Lin {
        for (id, (c, ty)) in other.vars {
            let e = self.vars.entry(id).or_insert((BigInt::zero(), ty));
            e.0 += c;
        }
        self.vars.retain(|_, (c, _)| !c.is_zero());
        self.terms.extend(other.terms);
        self.konst += other.konst;
        self
    }

    pub fn negated(self) -> Lin {
        self.scale(&-BigInt::one())
    }

    pub fn sub(self, other: Lin) -> Lin {
        self.add(other.scale(&-BigInt::one()))
    }

    /// The coefficient of variable `id` (zero if it is not read).
    pub fn coef(&self, id: VarId) -> BigInt {
        self.vars
            .get(&id)
            .map(|(c, _)| c.clone())
            .unwrap_or_default()
    }

    /// Whether variable `id` is read inside a term that is not linear.
    pub fn in_terms(&self, id: VarId) -> bool {
        self.terms.iter().any(|(_, t)| {
            let mut vs = Vec::new();
            t.vars(&mut vs);
            vs.contains(&id)
        })
    }

    /// The form without variable `id`.
    pub fn without(mut self, id: VarId) -> Lin {
        self.vars.remove(&id);
        self
    }

    /// An expression of the form: the positive terms, less the negative
    /// ones, plus the constant.
    pub fn to_expr(&self) -> Expr {
        let parts = self
            .vars
            .iter()
            .map(|(id, (c, ty))| (c.clone(), Expr::Var(*id, *ty)))
            .chain(self.terms.iter().cloned());
        let mut pos: Option<Expr> = None;
        let mut neg: Option<Expr> = None;
        for (c, x) in parts {
            let side = if c.is_negative() { &mut neg } else { &mut pos };
            let m = c.abs();
            let x = if m.is_one() {
                x
            } else {
                Expr::bin(BinOp::Mul, x, Expr::konst(m))
            };
            *side = Some(match side.take() {
                Some(s) => Expr::bin(BinOp::Add, s, x),
                None => x,
            });
        }
        let k = &self.konst;
        let pos = match (pos, k.is_positive()) {
            (Some(p), true) => Expr::bin(BinOp::Add, p, Expr::konst(k.clone())),
            (Some(p), false) => p,
            (None, true) => Expr::konst(k.clone()),
            (None, false) => Expr::konst(BigInt::zero()),
        };
        let pos = match neg {
            Some(n) => Expr::bin(BinOp::Sub, pos, n),
            None => pos,
        };
        if k.is_negative() {
            Expr::bin(BinOp::Sub, pos, Expr::konst(-k))
        } else {
            pos
        }
    }
}

/// The linear form of `e`, through constants, variables, `+`, `-`, a
/// negation, a product by a constant and a cast keeping every value; any
/// other subexpression is a term of its own.
pub fn linear(e: &Expr) -> Lin {
    match e {
        Expr::Const(v, _) => Lin {
            konst: v.clone(),
            ..Lin::default()
        },
        Expr::Var(id, ty) => Lin {
            vars: BTreeMap::from([(*id, (BigInt::one(), *ty))]),
            ..Lin::default()
        },
        Expr::Un(UnOp::Neg, a, _) => linear(a).scale(&-BigInt::one()),
        Expr::Un(UnOp::Cast, a, ty) if keeps_values(a.ty(), *ty) => linear(a),
        Expr::Bin(BinOp::Add, a, b, _) => linear(a).add(linear(b)),
        Expr::Bin(BinOp::Sub, a, b, _) => linear(a).sub(linear(b)),
        // A product by zero would drop the other side, with its divisors'
        // conditions.
        Expr::Bin(BinOp::Mul, a, b, _)
            if a.as_const().is_some_and(|k| !k.is_zero() || !b.may_fail()) =>
        {
            linear(b).scale(a.as_const().expect("constant"))
        }
        Expr::Bin(BinOp::Mul, a, b, _)
            if b.as_const().is_some_and(|k| !k.is_zero() || !a.may_fail()) =>
        {
            linear(a).scale(b.as_const().expect("constant"))
        }
        _ => Lin {
            terms: vec![(BigInt::one(), e.clone())],
            ..Lin::default()
        },
    }
}

/// Whether a cast from `from` to `to` keeps every value.
pub fn keeps_values(from: Ty, to: Ty) -> bool {
    to.min() <= from.min() && from.max() <= to.max()
}
