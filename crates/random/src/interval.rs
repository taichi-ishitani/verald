//! Interval arithmetic on expressions: the range of values an expression
//! may take when each variable lies in a range. Used to drop items that
//! always hold (`optimize.rs`) and to bound the values of an expression
//! of one variable (`domain.rs`).

use num_bigint::BigInt;
use num_traits::{One, Signed, Zero};

use super::ir::{BinOp, Expr, UnOp, VarId, shift_amount};
use super::value::Ty;

/// An inclusive range.
pub type Range = (BigInt, BigInt);

fn full(ty: Ty) -> Range {
    (ty.min(), ty.max())
}

fn flag(b: bool) -> Range {
    let v = BigInt::from(b as u8);
    (v.clone(), v)
}

fn unknown_flag() -> Range {
    (BigInt::zero(), BigInt::one())
}

/// Whether a range is known to be all non-zero (`Some(true)`), all zero
/// (`Some(false)`), or neither.
pub fn truth(r: &Range) -> Option<bool> {
    if r.0.is_zero() && r.1.is_zero() {
        Some(false)
    } else if r.0.is_positive() || r.1.is_negative() {
        Some(true)
    } else {
        None
    }
}

fn truth_range(t: Option<bool>) -> Range {
    match t {
        Some(b) => flag(b),
        None => unknown_flag(),
    }
}

/// The range of `e`'s values when each variable `v` lies in `var(v)`;
/// `None` when a divisor may be zero (the expression may have no value).
pub fn range(e: &Expr, var: &dyn Fn(VarId, Ty) -> Range) -> Option<Range> {
    Some(match e {
        Expr::Const(v, _) => (v.clone(), v.clone()),
        Expr::Var(id, ty) => var(*id, *ty),
        Expr::Skip => return None,
        Expr::Elem(..) | Expr::Index => unreachable!("loops are unrolled before solving"),
        Expr::Ite(c, a, b, ty) => {
            let c = range(c, var)?;
            let a = range(a, var)?;
            let b = range(b, var)?;
            let r = match truth(&c) {
                Some(true) => a,
                Some(false) => b,
                None => (a.0.min(b.0), a.1.max(b.1)),
            };
            within(r, *ty)
        }
        Expr::Un(op, a, ty) => {
            let (lo, hi) = range(a, var)?;
            match op {
                UnOp::Neg => (-hi, -lo),
                UnOp::LNot => truth_range(truth(&(lo, hi)).map(|t| !t)),
                // `!x` is `-x - 1` for signed and unsigned alike, at the
                // operand's width.
                UnOp::BitNot => {
                    let t = a.ty();
                    if t.signed {
                        (-hi - 1, -lo - 1)
                    } else {
                        let mask = (BigInt::one() << t.width) - 1;
                        (&mask - hi, mask - lo)
                    }
                }
                UnOp::Cast => within((lo, hi), *ty),
            }
        }
        Expr::Bin(op, a, b, ty) => {
            let (alo, ahi) = range(a, var)?;
            let (blo, bhi) = range(b, var)?;
            let nonneg = !alo.is_negative() && !blo.is_negative();
            use BinOp::*;
            match op {
                Add => (alo + blo, ahi + bhi),
                Sub => (alo - bhi, ahi - blo),
                Mul => {
                    let ps = [&alo * &blo, &alo * &bhi, &ahi * &blo, &ahi * &bhi];
                    let lo = ps.iter().min().expect("four products").clone();
                    let hi = ps.iter().max().expect("four products").clone();
                    (lo, hi)
                }
                Div | Rem => {
                    if blo <= BigInt::zero() && bhi >= BigInt::zero() {
                        return None;
                    }
                    match (op, nonneg) {
                        (Div, true) => (alo / &bhi, ahi / &blo),
                        (Rem, true) => (BigInt::zero(), ahi.min(bhi - 1)),
                        _ => full(*ty),
                    }
                }
                And if nonneg => (BigInt::zero(), ahi.min(bhi)),
                Or | Xor if nonneg => {
                    let bits = ahi.max(bhi).bits();
                    (BigInt::zero(), (BigInt::one() << bits) - 1)
                }
                Shr if !a.ty().signed => match (blo == bhi).then(|| shift_amount(&blo, b.ty())) {
                    Some(n) if n < u64::from(a.ty().width) => (alo >> n, ahi >> n),
                    Some(_) => (BigInt::zero(), BigInt::zero()),
                    None => (BigInt::zero(), ahi),
                },
                And | Or | Xor | Shl | Shr => full(*ty),
                Eq => {
                    if alo == ahi && blo == bhi && alo == blo {
                        flag(true)
                    } else if ahi < blo || bhi < alo {
                        flag(false)
                    } else {
                        unknown_flag()
                    }
                }
                Ne => {
                    if alo == ahi && blo == bhi && alo == blo {
                        flag(false)
                    } else if ahi < blo || bhi < alo {
                        flag(true)
                    } else {
                        unknown_flag()
                    }
                }
                Lt => compare(ahi < blo, alo >= bhi),
                Le => compare(ahi <= blo, alo > bhi),
                Gt => compare(alo > bhi, ahi <= blo),
                Ge => compare(alo >= bhi, ahi < blo),
                LAnd => {
                    let (x, y) = (truth(&(alo, ahi)), truth(&(blo, bhi)));
                    truth_range(match (x, y) {
                        (Some(false), _) | (_, Some(false)) => Some(false),
                        (Some(true), Some(true)) => Some(true),
                        _ => None,
                    })
                }
                LOr => {
                    let (x, y) = (truth(&(alo, ahi)), truth(&(blo, bhi)));
                    truth_range(match (x, y) {
                        (Some(true), _) | (_, Some(true)) => Some(true),
                        (Some(false), Some(false)) => Some(false),
                        _ => None,
                    })
                }
            }
        }
    })
}

fn compare(always: bool, never: bool) -> Range {
    if always {
        flag(true)
    } else if never {
        flag(false)
    } else {
        unknown_flag()
    }
}

/// `r` when every value fits `ty`, else `ty`'s whole range (a value that
/// does not fit wraps).
fn within(r: Range, ty: Ty) -> Range {
    let (min, max) = full(ty);
    if r.0 >= min && r.1 <= max {
        r
    } else {
        (min, max)
    }
}
