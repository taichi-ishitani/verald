//! Solving a problem in stages (see `random-design.md`).

use crate::hash::{HashMap, HashSet};
use std::time::{Duration, Instant};

use num_bigint::BigInt;
use num_traits::Zero;

use super::RandError;
use super::blast::Blaster;
use super::builder::{PathId, Paths, Phase, Slot};
use super::domain::{self, item_vars};
use super::ir::{BinOp, DistRange, Expr, Item, Origin, VarId, eval};
use super::optimize::{self, optimize};
use super::order::Order;
use super::rng::SplitMix64;
use super::sat::{Lit, SatSolver, SolveResult};
use super::stats::{self, Timer};
use super::value::Ty;
use std::rc::Rc;

/// The largest length a `Vec` field may take; a `Vec` whose constraints
/// allow more is reported as unbounded.
const MAX_LEN: u32 = 1 << 16;

/// An object's constraints as built in one phase: the problem, the random
/// `Vec`s' lengths it declares (in the size phase) and the slots of its
/// random scalars and lengths, in the order declared.
pub(crate) struct Built {
    pub problem: Problem,
    pub lens: Vec<(String, VarId)>,
    pub slots: Vec<Slot>,
    /// The scalars declared in the elements phase, each with its variable
    /// of the size phase.
    pub from_size: Vec<(VarId, VarId)>,
}

/// Builds an object's constraints in a phase, given the size phase's slots
/// (in the elements phase).
pub(crate) type Build<'a> = dyn FnMut(Phase, Option<Vec<Slot>>) -> Result<Built, RandError> + 'a;

/// Solves an object's constraints, built by `build` for each phase the
/// solving takes: with random elements (`elems`, a `Vec`'s or a
/// fixed-size array's), first without them where `first` says so (the
/// size phase: random `Vec`s, or a `solve_order`), for the `Vec`s'
/// lengths and the scalars `solve_order` orders, where there are any;
/// then with those given (the elements phase), where the elements'
/// constraints may find no solution with the values chosen without
/// them: drawn again then, a few times. Returns the values and the slots
/// of the last phase, for writing the solution back.
pub(crate) fn solve_object(
    build: &mut Build,
    first: bool,
    rng: &mut SplitMix64,
    new_solver: &dyn Fn(u64) -> Box<dyn SatSolver>,
    timeout: Option<Duration>,
) -> Result<(Vec<BigInt>, Vec<Slot>), RandError> {
    let mut tries = 0;
    loop {
        tries += 1;
        let mut again = false;
        let r = solve_phases(build, first, rng, new_solver, timeout, &mut again);
        if !(again && tries < PICK_TRIES) {
            return r;
        }
    }
}

/// One try of `solve_object`; `again` set where it fails for the size
/// phase's values, which may be drawn again.
fn solve_phases(
    build: &mut Build,
    first: bool,
    rng: &mut SplitMix64,
    new_solver: &dyn Fn(u64) -> Box<dyn SatSolver>,
    timeout: Option<Duration>,
    again: &mut bool,
) -> Result<(Vec<BigInt>, Vec<Slot>), RandError> {
    // Without the elements first, where `first` says so; the scalars
    // `solve_order` orders are fixed there, so that the elements'
    // constraints read them as constants.
    let mut given = None;
    let mut size_values = None;
    let size = if first {
        Some(stats::time("ir size", || build(Phase::Size, None))?)
    } else {
        None
    };
    if let Some(Built {
        problem: mut p,
        lens,
        slots,
        ..
    }) = size
        && (!lens.is_empty() || !p.order.is_empty())
    {
        let limit = BigInt::from(MAX_LEN);
        for (path, id) in &lens {
            p.bounded.push((*id, limit.clone(), path.clone()));
        }
        let seed = rng.next_u64();
        let values = solve(&mut p, rng, &mut || new_solver(seed), timeout)?;
        // The lengths, and the scalars the elements phase reads as
        // constants; the other scalars are left free.
        let first: HashSet<VarId> = p.order.vars().collect();
        given = Some(
            slots
                .into_iter()
                .map(|s| match s {
                    Slot::Len(id) => Slot::Size(usize::try_from(&values[id]).unwrap_or(0)),
                    Slot::Var(id) if first.contains(&id) => Slot::Value(values[id].clone()),
                    s => s,
                })
                .collect(),
        );
        size_values = Some(values);
    }

    let sized = given.is_some();
    let Built {
        problem: mut p,
        slots,
        from_size,
        ..
    } = stats::time("ir elements", || build(Phase::Elements, given))?;
    // The scalars the elements do not reach keep the size phase's values.
    let kept = match &size_values {
        Some(size) => keep_untied(&mut p, &from_size, size),
        None => Vec::new(),
    };
    let seed = rng.next_u64();
    let mut values = solve(&mut p, rng, &mut || new_solver(seed), timeout).inspect_err(|e| {
        // The values chosen without the elements left them no solution:
        // drawn again, so that they are uniform over those that leave one.
        *again = sized && e.kind() == super::RandErrorKind::Unsatisfiable;
    })?;
    for (id, v) in kept {
        values[id] = v;
    }
    Ok((values, slots))
}

/// The scalars of the elements phase (`from_size`, each with its variable
/// of the size phase) that no item ties to a variable of the elements
/// phase alone (an element), through the others: the size phase solved
/// them under the same items, so they keep its values (`size`). The items
/// on them alone are taken out of `p`, so that its plan does not change
/// with those values; where one does not hold with them (an item the size
/// phase did not have, as one in a loop over the elements reading no
/// element), none is, and they are solved again. Returns them with their
/// values.
fn keep_untied(
    p: &mut Problem,
    from_size: &[(VarId, VarId)],
    size: &[BigInt],
) -> Vec<(VarId, BigInt)> {
    if from_size.is_empty() {
        return Vec::new();
    }
    let n = p.vars.len();
    let mut size_of: Vec<Option<VarId>> = vec![None; n];
    for &(id, s) in from_size {
        size_of[id] = Some(s);
    }
    // The variables an item reads are tied together.
    fn root(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    let mut parent: Vec<usize> = (0..n).collect();
    let mut vs = Vec::new();
    for it in &p.items {
        vs.clear();
        item_vars(it, &mut vs);
        for w in vs.windows(2) {
            let (a, b) = (root(&mut parent, w[0]), root(&mut parent, w[1]));
            parent[a] = b;
        }
    }
    let mut reaches_elems = vec![false; n];
    for (id, s) in size_of.iter().enumerate() {
        if s.is_none() {
            let r = root(&mut parent, id);
            reaches_elems[r] = true;
        }
    }
    let untied: Vec<bool> = (0..n)
        .map(|id| size_of[id].is_some() && !reaches_elems[root(&mut parent, id)])
        .collect();
    if !untied.iter().any(|u| *u) {
        return Vec::new();
    }
    let on_untied: Vec<bool> = p
        .items
        .iter()
        .map(|it| {
            vs.clear();
            item_vars(it, &mut vs);
            !vs.is_empty() && vs.iter().all(|v| untied[*v])
        })
        .collect();
    let value = |id: VarId| match size_of[id] {
        Some(s) if untied[id] => size[s].clone(),
        _ => BigInt::zero(),
    };
    if !p
        .items
        .iter()
        .zip(&on_untied)
        .filter(|(_, on)| **on)
        .all(|(it, _)| holds(it, &value, false))
    {
        return Vec::new();
    }
    let mut on = on_untied.iter();
    p.items.retain(|_| !on.next().is_some_and(|on| *on));
    (0..n)
        .filter(|id| untied[*id])
        .map(|id| (id, value(id)))
        .collect()
}

/// A variable: its type and values, and where it is declared (for the
/// reports only: not compared nor hashed, so that a plan is found for the
/// same problem of another object).
#[derive(Clone, Debug)]
pub struct VarInfo {
    pub path: PathId,
    pub ty: Ty,
    /// The values the variable may take (an enum's variants).
    pub domain: Option<Vec<BigInt>>,
}

impl PartialEq for VarInfo {
    fn eq(&self, other: &Self) -> bool {
        self.ty == other.ty && self.domain == other.domain
    }
}

impl Eq for VarInfo {}

impl std::hash::Hash for VarInfo {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.ty.hash(h);
        self.domain.hash(h);
    }
}

#[derive(Clone, Default)]
pub struct Problem {
    pub owner: String,
    pub vars: Vec<VarInfo>,
    /// The paths the variables are declared at.
    pub paths: Rc<Paths>,
    pub items: Vec<Item>,
    pub origins: Vec<Origin>,
    /// The order `solve_order` gives: groups chosen in stages.
    pub order: Order,
    /// Constants and variables turned off, for the report.
    pub rand_off: Vec<String>,
    pub constraints: Vec<String>,
    pub constraints_off: Vec<String>,
    /// Length variables that must not exceed a limit unless the
    /// constraints bound them: (variable, limit, path).
    pub bounded: Vec<(VarId, BigInt, String)>,
}

impl Problem {
    /// The path variable `id` is declared at (`a.b[3]`).
    pub fn var_name(&self, id: VarId) -> String {
        self.paths.render(self.vars[id].path)
    }
}

/// Retries for picking the values of a `solve_order` stage or a `dist`.
const PICK_TRIES: usize = 8;

/// Tries for drawing the variables tied to others all at once, before the
/// SAT solver: a try is checked by the evaluator, at a few microseconds,
/// against hundreds for bit-blasting and solving.
const JOINT_TRIES: usize = 32;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(10);

#[cfg(test)]
thread_local! {
    /// Whether variables are declared with the bits of their ranges only;
    /// off in the tests of the circuit, which fix every variable by an
    /// item on it alone (and would leave no free bit).
    pub static NARROW: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    /// Whether every problem goes to the SAT solver (no variable alone, no
    /// draw all at once), for the tests of the circuit.
    pub static SAT_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn narrow() -> bool {
    #[cfg(test)]
    {
        NARROW.with(std::cell::Cell::get)
    }
    #[cfg(not(test))]
    {
        true
    }
}

/// Whether the shape `name` gives the draw all at once its proposal (see
/// "Priorities" in `random-design.md`). With the `stats` feature,
/// `VERALD_SOLVER_OFF` lists shapes to turn off, separated by commas
/// (`chain`), to compare; without it every shape is on, so that the
/// environment does not change the values a seed gives.
fn shape_on(name: &str) -> bool {
    #[cfg(feature = "stats")]
    {
        static OFF: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
        let off = OFF.get_or_init(|| {
            std::env::var("VERALD_SOLVER_OFF")
                .map(|v| {
                    v.split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default()
        });
        !off.iter().any(|s| s == name)
    }
    #[cfg(not(feature = "stats"))]
    {
        let _ = name;
        true
    }
}

fn sat_only() -> bool {
    #[cfg(test)]
    {
        SAT_ONLY.with(std::cell::Cell::get)
    }
    #[cfg(not(test))]
    {
        false
    }
}

/// Solves `p`; `sat` makes the SAT solver, only when one is needed.
pub fn solve(
    p: &mut Problem,
    rng: &mut SplitMix64,
    sat: &mut dyn FnMut() -> Box<dyn SatSolver>,
    timeout: Option<Duration>,
) -> Result<Vec<BigInt>, RandError> {
    if !p.items.iter().any(|i| matches!(i, Item::Each(..))) {
        return solve_plain(p, rng, sat, timeout);
    }
    let loops = independent_loops(p);
    let solved = if loops.iter().any(|l| *l) {
        solve_rest(p, &loops, rng, sat, timeout).and_then(|mut values| {
            for (i, it) in p.items.iter().enumerate() {
                if let (Item::Each(passes, body), true) = (it, loops[i]) {
                    solve_each(p, passes, body, &mut values, rng, sat, timeout)?;
                }
            }
            Ok(values)
        })
    } else {
        let items = std::mem::take(&mut p.items);
        p.items = crate::ir::unroll(&items);
        let r = solve_plain(p, rng, sat, timeout);
        p.items = items;
        r
    };
    match solved {
        Ok(values) => {
            debug_assert!(
                check_unrolled(p, &values),
                "the solution satisfies the constraints"
            );
            Ok(values)
        }
        // A loop's elements failed: the whole problem, unrolled, for the
        // report.
        Err(_) => {
            let items = std::mem::take(&mut p.items);
            p.items = crate::ir::unroll(&items);
            let r = solve_plain(p, rng, sat, timeout);
            p.items = items;
            r
        }
    }
}

fn solve_plain(
    p: &Problem,
    rng: &mut SplitMix64,
    sat: &mut dyn FnMut() -> Box<dyn SatSolver>,
    timeout: Option<Duration>,
) -> Result<Vec<BigInt>, RandError> {
    let plan = plan(p);
    let mut values = solve_items(p, &plan.items, &plan.defs, &plan.prep, rng, sat, timeout)?;
    optimize::compute_defs(&plan.defs, &mut values);
    debug_assert!(
        p.items.iter().any(|i| matches!(i, Item::Each(..))) || check(p, &values),
        "the solution satisfies the constraints"
    );
    Ok(values)
}

/// Solves the problem but for its independent loops (`loops`), the loops
/// tied to the rest unrolled: without the loops' leaves, its variables
/// numbered again, so that its plan is one whatever the loops' lengths.
/// The leaves are left zero.
fn solve_rest(
    p: &Problem,
    loops: &[bool],
    rng: &mut SplitMix64,
    sat: &mut dyn FnMut() -> Box<dyn SatSolver>,
    timeout: Option<Duration>,
) -> Result<Vec<BigInt>, RandError> {
    const LEAF: usize = usize::MAX;
    let mut map = vec![0; p.vars.len()];
    for (i, it) in p.items.iter().enumerate() {
        if let (Item::Each(passes, _), true) = (it, loops[i]) {
            for pass in passes {
                for &id in &pass.leaves {
                    map[id] = LEAF;
                }
            }
        }
    }
    let mut kept = Vec::new();
    for (id, m) in map.iter_mut().enumerate() {
        if *m != LEAF {
            *m = kept.len();
            kept.push(id);
        }
    }
    let mut items = Vec::with_capacity(p.items.len());
    for (i, it) in p.items.iter().enumerate() {
        match it {
            Item::Each(..) if loops[i] => {}
            Item::Each(..) => items.extend(
                crate::ir::unroll(std::slice::from_ref(it))
                    .iter()
                    .map(|it| renumber(it, &map)),
            ),
            other => items.push(renumber(other, &map)),
        }
    }
    let rest = Problem {
        owner: p.owner.clone(),
        paths: p.paths.clone(),
        vars: kept.iter().map(|&id| p.vars[id].clone()).collect(),
        items,
        // The leaves a group names, left out with them.
        order: p.order.renumber(&map),
        bounded: p
            .bounded
            .iter()
            .map(|(id, n, path)| (map[*id], n.clone(), path.clone()))
            .collect(),
        ..Problem::default()
    };
    let v = solve_plain(&rest, rng, sat, timeout)?;
    let mut values = vec![BigInt::zero(); p.vars.len()];
    for (x, &id) in v.into_iter().zip(&kept) {
        values[id] = x;
    }
    Ok(values)
}

/// `it` with its variables numbered by `map`.
fn renumber(it: &Item, map: &[usize]) -> Item {
    fn expr(e: &Expr, map: &[usize]) -> Expr {
        match e {
            Expr::Var(id, ty) => Expr::Var(map[*id], *ty),
            Expr::Un(op, a, ty) => Expr::Un(*op, Box::new(expr(a, map)), *ty),
            Expr::Bin(op, a, b, ty) => {
                Expr::Bin(*op, Box::new(expr(a, map)), Box::new(expr(b, map)), *ty)
            }
            Expr::Ite(c, a, b, ty) => Expr::Ite(
                Box::new(expr(c, map)),
                Box::new(expr(a, map)),
                Box::new(expr(b, map)),
                *ty,
            ),
            other => other.clone(),
        }
    }
    match it {
        Item::Hard(e, o) => Item::Hard(expr(e, map), *o),
        Item::Soft(e, prio) => Item::Soft(expr(e, map), *prio),
        Item::Dist(e, r, o) => Item::Dist(expr(e, map), r.clone(), *o),
        Item::If(c, a, b) => Item::If(
            expr(c, map),
            a.iter().map(|i| renumber(i, map)).collect(),
            b.iter().map(|i| renumber(i, map)).collect(),
        ),
        Item::Each(..) => unreachable!("loops are unrolled before"),
    }
}

/// For each item, whether it is a loop solved by its template, element by
/// element (see "Loops in the IR" in `random-design.md`): its body reads
/// its pass's leaves and constants only (not the index, for now), each of
/// its leaves is read once in the problem (by it: no other item, other
/// loop or other pass reads it), and its passes' leaves are alike (one
/// type and domain at each position). A `solve_order` group may name its
/// leaves: tied to nothing else, their stage, and what they are chosen
/// with, do not change the distribution.
fn independent_loops(p: &Problem) -> Vec<bool> {
    let mut reads: HashMap<VarId, usize> = HashMap::default();
    let mut vs = Vec::new();
    for it in &p.items {
        domain::item_vars(it, &mut vs);
    }
    for id in vs {
        *reads.entry(id).or_default() += 1;
    }
    p.items
        .iter()
        .map(|it| {
            let Item::Each(passes, body) = it else {
                return false;
            };
            let Some(first) = passes.first() else {
                return false;
            };
            body.iter().all(reads_pass_only)
                && passes.iter().all(|pass| {
                    pass.leaves.len() == first.leaves.len()
                        && pass.leaves.iter().zip(&first.leaves).all(|(&id, &f)| {
                            let (a, b) = (&p.vars[f], &p.vars[id]);
                            reads[&id] == 1 && a.ty == b.ty && a.domain == b.domain
                        })
                })
        })
        .collect()
}

fn reads_pass_only(it: &Item) -> bool {
    fn expr(e: &Expr) -> bool {
        match e {
            Expr::Var(..) | Expr::Index | Expr::Skip => false,
            Expr::Const(..) | Expr::Elem(..) => true,
            Expr::Un(_, a, _) => expr(a),
            Expr::Bin(_, a, b, _) => expr(a) && expr(b),
            Expr::Ite(c, a, b, _) => expr(c) && expr(a) && expr(b),
        }
    }
    match it {
        Item::Hard(e, _) | Item::Soft(e, _) | Item::Dist(e, _, _) => expr(e),
        Item::If(c, a, b) => expr(c) && a.iter().chain(b).all(reads_pass_only),
        Item::Each(..) => false,
    }
}

/// Solves an independent loop's elements, each a small problem of the
/// template's shape (its leaves the variables), by one plan; their values
/// written to `values`.
fn solve_each(
    p: &Problem,
    passes: &[crate::ir::Pass],
    body: &[Item],
    values: &mut [BigInt],
    rng: &mut SplitMix64,
    sat: &mut dyn FnMut() -> Box<dyn SatSolver>,
    timeout: Option<Duration>,
) -> Result<(), RandError> {
    let Some(first) = passes.first() else {
        return Ok(());
    };
    let small = Problem {
        owner: p.owner.clone(),
        paths: p.paths.clone(),
        vars: first.leaves.iter().map(|&id| p.vars[id].clone()).collect(),
        items: body.iter().map(elems_as_vars).collect(),
        ..Problem::default()
    };
    let plan = plan(&small);
    stats::time("loop elements", || {
        for pass in passes {
            let mut v = solve_items(
                &small,
                &plan.items,
                &plan.defs,
                &plan.prep,
                rng,
                sat,
                timeout,
            )?;
            optimize::compute_defs(&plan.defs, &mut v);
            for (&id, x) in pass.leaves.iter().zip(v) {
                values[id] = x;
            }
        }
        Ok(())
    })
}

/// A template's item with its leaves as the variables of a small problem
/// (`Elem(k)` as `Var(k)`).
fn elems_as_vars(it: &Item) -> Item {
    fn expr(e: &Expr) -> Expr {
        match e {
            Expr::Elem(k, ty) => Expr::Var(*k, *ty),
            Expr::Un(op, a, ty) => Expr::Un(*op, Box::new(expr(a)), *ty),
            Expr::Bin(op, a, b, ty) => Expr::Bin(*op, Box::new(expr(a)), Box::new(expr(b)), *ty),
            Expr::Ite(c, a, b, ty) => {
                Expr::Ite(Box::new(expr(c)), Box::new(expr(a)), Box::new(expr(b)), *ty)
            }
            other => other.clone(),
        }
    }
    match it {
        Item::Hard(e, o) => Item::Hard(expr(e), *o),
        Item::Soft(e, prio) => Item::Soft(expr(e), *prio),
        Item::Dist(e, r, o) => Item::Dist(expr(e), r.clone(), *o),
        Item::If(c, a, b) => Item::If(
            expr(c),
            a.iter().map(elems_as_vars).collect(),
            b.iter().map(elems_as_vars).collect(),
        ),
        Item::Each(..) => unreachable!("a loop's body holds no loop"),
    }
}

/// `check` on `p` with its loops unrolled.
fn check_unrolled(p: &Problem, values: &[BigInt]) -> bool {
    let var = |id: VarId| values[id].clone();
    crate::ir::unroll(&p.items)
        .iter()
        .all(|i| holds(i, &var, false))
}

/// What `solve` prepares from a problem alone, kept to reuse while the
/// same problem comes back (see `random-design.md`, "Plan cache").
struct Plan {
    /// The optimized items.
    items: Vec<Item>,
    /// The defined variables and their expressions.
    defs: Vec<(VarId, Expr)>,
    prep: Prep,
}

/// What the stages read of the problem and its items, before they draw.
struct Prep {
    /// The variables alone, or why they have no value.
    alone: Result<Vec<domain::AloneVar>, domain::AloneError>,
    /// The items that read no variable alone: their indices.
    rest: Vec<usize>,
    /// The variables of `used` not alone; sorted.
    rest_used: Vec<VarId>,
    /// The domains of those by the items on each alone
    /// (`domain::own_doms`), for the draws all at once and `solve_order`.
    own: HashMap<VarId, domain::Dom>,
    /// The ranges the items on each alone give them, for the bits they
    /// are declared with.
    bounds: HashMap<VarId, (BigInt, BigInt)>,
    /// The variables of `rest_used` whose domains the `solve_order`
    /// choices may narrow: read by a hard item reading an ordered
    /// variable, or under an `if` whose condition reads one (see
    /// `draw_ordered`).
    tied_ordered: HashSet<VarId>,
    /// For each variable, the items of `rest` (their positions there)
    /// with a hard item reading it, an `if`'s branches included: those
    /// `domain::ordered_dom` reads.
    hard_on: HashMap<VarId, Vec<usize>>,
    /// The variables of `rest_used` the items order in a line, drawn
    /// together all at once (`chain::chains`).
    chains: Vec<crate::chain::Chain>,
    /// The variables of each `solve_order` stage.
    stages: Vec<Vec<VarId>>,
    /// Why the order cannot be followed: the statements disagree
    /// (`order::merge`), or two groups they leave unordered are tied by
    /// the items (`order::tied`).
    order_error: Option<String>,
}

impl Prep {
    /// The items of `items` (`rest`'s) `domain::ordered_dom` reads for `id`.
    fn on<'a>(&'a self, items: &'a [&'a Item], id: VarId) -> impl Iterator<Item = &'a Item> + 'a {
        self.hard_on
            .get(&id)
            .into_iter()
            .flatten()
            .map(move |i| items[*i])
    }
}

impl Prep {
    fn of(p: &Problem, items: &[Item], defined: &HashSet<VarId>) -> Prep {
        let refs: Vec<&Item> = items.iter().collect();
        let mut used = Vec::new();
        for it in items {
            item_vars(it, &mut used);
        }
        used.extend(p.order.vars());
        used.extend(p.bounded.iter().map(|b| b.0));
        used.retain(|v| !defined.contains(v));
        used.sort_unstable();
        used.dedup();
        let alone = if sat_only() {
            Ok(Vec::new())
        } else {
            domain::prepare_alone(p, &refs, &used)
        };
        let alone_ids: HashSet<VarId> = match &alone {
            Ok(vs) => vs.iter().map(|v| v.id).collect(),
            Err(_) => HashSet::default(),
        };
        let rest: Vec<usize> = (0..items.len())
            .filter(|i| {
                let mut vs = Vec::new();
                item_vars(&items[*i], &mut vs);
                !vs.iter().any(|v| alone_ids.contains(v))
            })
            .collect();
        // The variables the items, `solve_order` and the limits read but
        // for those defined, less those alone.
        let rest_used: Vec<VarId> = used
            .iter()
            .copied()
            .filter(|v| !alone_ids.contains(v))
            .collect();
        let rest_items: Vec<&Item> = rest.iter().map(|i| &items[*i]).collect();
        let mut own = domain::own_doms(p, &rest_items, &rest_used);
        let bounds = if narrow() {
            domain::propagate(p, &rest_items, &mut own);
            let mut bounds = optimize::bounds(p, rest_items.iter().copied());
            // The bits beyond the propagated ranges are constants too.
            for (id, d) in &own {
                if let (Some(f), Some(l)) = (d.first(), d.last()) {
                    let ty = p.vars[*id].ty;
                    let b = bounds.entry(*id).or_insert((ty.min(), ty.max()));
                    b.0 = b.0.clone().max(f.0.clone());
                    b.1 = b.1.clone().min(l.1.clone());
                }
            }
            bounds
        } else {
            HashMap::default()
        };
        let ordered: HashSet<VarId> = p.order.vars().collect();
        let mut tied_ordered = HashSet::default();
        if !ordered.is_empty() {
            for it in &rest_items {
                tied_to(it, &ordered, false, &mut tied_ordered);
            }
        }
        let mut hard_on: HashMap<VarId, Vec<usize>> = HashMap::default();
        if !ordered.is_empty() {
            for (i, it) in rest_items.iter().enumerate() {
                let mut vs = Vec::new();
                domain::hard_vars(it, &mut vs);
                vs.sort_unstable();
                vs.dedup();
                for v in vs {
                    hard_on.entry(v).or_default().push(i);
                }
            }
        }
        let chains = if shape_on("chain") {
            crate::chain::chains(&rest_items, &rest_used)
        } else {
            Vec::new()
        };
        // The statements merged, and the groups they leave unordered
        // checked untied.
        let name = |id| p.var_name(id);
        let (stages, order_error) = match crate::order::merge(&p.order, name) {
            Ok(m) => (
                m.stages(),
                crate::order::tied(&m, &p.items, &p.origins, name),
            ),
            Err(e) => (Vec::new(), Some(e)),
        };
        Prep {
            chains,
            alone,
            rest,
            rest_used,
            own,
            bounds,
            tied_ordered,
            hard_on,
            stages,
            order_error,
        }
    }
}

/// What a plan depends on: the problem but for what only its reports read.
struct Key {
    vars: Vec<VarInfo>,
    items: Vec<Item>,
    order: Order,
    bounded: Vec<(VarId, BigInt, String)>,
}

impl Key {
    fn of(p: &Problem) -> Key {
        Key {
            vars: p.vars.clone(),
            items: p.items.clone(),
            order: p.order.clone(),
            bounded: p.bounded.clone(),
        }
    }

    fn hash(p: &Problem) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = rustc_hash::FxHasher::default();
        p.vars.hash(&mut h);
        p.items.hash(&mut h);
        p.order.hash(&mut h);
        p.bounded.hash(&mut h);
        h.finish()
    }

    fn matches(&self, p: &Problem) -> bool {
        self.vars == p.vars
            && self.items == p.items
            && self.order == p.order
            && self.bounded == p.bounded
    }
}

/// The plans kept on a thread, the least recently used dropped beyond
/// `PLANS`.
#[derive(Default)]
struct PlanCache {
    map: HashMap<u64, (Key, std::rc::Rc<Plan>)>,
    order: std::collections::VecDeque<u64>,
}

/// The plans kept on a thread.
const PLANS: usize = 64;

thread_local! {
    static PLAN_CACHE: std::cell::RefCell<PlanCache> = Default::default();
}

/// The plan of `p`: kept from an earlier call with the same problem, or
/// made now and kept.
fn plan(p: &Problem) -> std::rc::Rc<Plan> {
    let h = Key::hash(p);
    let hit = PLAN_CACHE.with(|c| {
        let c = c.borrow();
        c.map
            .get(&h)
            .filter(|(k, _)| k.matches(p))
            .map(|(_, plan)| plan.clone())
    });
    stats::mark("plan cached", hit.is_none());
    #[cfg(feature = "stats")]
    if hit.is_none() {
        stats::plan_missed(p);
    }
    if let Some(plan) = hit {
        // The least recently used goes first.
        PLAN_CACHE.with(|c| {
            let mut c = c.borrow_mut();
            if let Some(i) = c.order.iter().position(|k| *k == h) {
                c.order.remove(i);
                c.order.push_back(h);
            }
        });
        return plan;
    }
    let opt = stats::time("optimize", || optimize(p));
    let items: Vec<Item> = opt.items.into_iter().map(|c| c.into_owned()).collect();
    let defined: HashSet<VarId> = opt.defs.iter().map(|d| d.0).collect();
    let prep = stats::time("prepare", || Prep::of(p, &items, &defined));
    let plan = std::rc::Rc::new(Plan {
        items,
        defs: opt.defs,
        prep,
    });
    PLAN_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.map.insert(h, (Key::of(p), plan.clone())).is_none() {
            c.order.push_back(h);
        }
        while c.order.len() > PLANS {
            if let Some(old) = c.order.pop_front() {
                c.map.remove(&old);
            }
        }
    });
    plan
}

/// Solves `p` without optimizing it, for the tests of the circuit.
#[cfg(test)]
pub fn solve_unoptimized(
    p: &Problem,
    rng: &mut SplitMix64,
    sat: &mut dyn FnMut() -> Box<dyn SatSolver>,
    timeout: Option<Duration>,
) -> Result<Vec<BigInt>, RandError> {
    let prep = Prep::of(p, &p.items, &HashSet::default());
    solve_items(p, &p.items, &[], &prep, rng, sat, timeout)
}

/// Solves `p` with its items replaced by `items` (the optimized ones),
/// but for the variables `defs` defines, computed afterwards; `prep` is
/// what is read of them before drawing.
fn solve_items(
    p: &Problem,
    items: &[Item],
    defs: &[(VarId, Expr)],
    prep: &Prep,
    rng: &mut SplitMix64,
    sat: &mut dyn FnMut() -> Box<dyn SatSolver>,
    timeout: Option<Duration>,
) -> Result<Vec<BigInt>, RandError> {
    if let Some(e) = &prep.order_error {
        return Err(RandError::build(&p.owner, e.clone()));
    }
    let deadline = timeout.map(|t| Instant::now() + t);
    let defined: HashSet<VarId> = defs.iter().map(|d| d.0).collect();

    // Variables bound only alone by constants: drawn from their domains.
    let alone = match &prep.alone {
        Ok(vs) => stats::time("alone", || domain::draw_alone(vs, rng)),
        Err(e) => return Err(e.to_error(p)),
    };
    let items: Vec<&Item> = prep.rest.iter().map(|i| &items[*i]).collect();

    let mut values: Vec<BigInt> = vec![BigInt::zero(); p.vars.len()];
    for (id, v) in &alone {
        values[*id] = v.clone();
    }
    let used: HashSet<VarId> = prep.rest_used.iter().copied().collect();
    if items.is_empty() && used.is_empty() {
        for (id, v) in p.vars.iter().enumerate() {
            if !alone.contains_key(&id) {
                values[id] = random_value(v, rng);
            }
        }
        return Ok(values);
    }

    // All at once, before the SAT solver: not with a `solve_order` (its
    // stages are chosen in order) or a `dist` (its weights), which the
    // stages below keep.
    if p.order.is_empty() && !items.iter().any(|it| has_dist(it)) && !sat_only() {
        let t = Timer::start();
        let none = HashMap::default();
        let drawn = draw_joint(
            p,
            &items,
            &prep.rest_used,
            &prep.chains,
            &prep.own,
            &none,
            &mut values,
            rng,
        );
        t.stop("joint");
        stats::mark("joint drawn", !drawn);
        if drawn {
            for (id, v) in p.vars.iter().enumerate() {
                if !alone.contains_key(&id) && !used.contains(&id) {
                    values[id] = random_value(v, rng);
                }
            }
            return Ok(values);
        }
    }

    // `solve_order` without the SAT solver: the stages drawn in order from
    // their domains, then the rest all at once. Where the rest is not
    // drawn, the choices go to the SAT solver as the first candidates, so
    // that one is dropped only where it leaves no solution (a miss alone
    // would weigh it by how much of the box its solutions fill).
    let mut pre: Vec<Vec<(VarId, BigInt)>> = Vec::new();
    if !p.order.is_empty() && !items.iter().any(|it| has_dist(it)) && !sat_only() {
        let t = Timer::start();
        let drawn = draw_ordered(p, &items, prep, &alone, &mut pre, &mut values, rng);
        t.stop("joint ordered");
        stats::mark("joint ordered drawn", drawn != Some(true));
        let solved = match drawn {
            Some(true) => true,
            // The choices as constants, by circuits smaller than the
            // problem's.
            Some(false) => match solve_fixed(p, &items, prep, &alone, &pre, rng, sat, deadline)? {
                Some(vs) => {
                    for (id, v) in vs {
                        values[id] = v;
                    }
                    true
                }
                None => false,
            },
            None => false,
        };
        stats::mark("solved ordered", !solved);
        if solved {
            for (id, v) in p.vars.iter().enumerate() {
                if !alone.contains_key(&id) && !used.contains(&id) {
                    values[id] = random_value(v, rng);
                }
            }
            return Ok(values);
        }
    }
    let mut pre = pre.into_iter();

    let blast = Timer::start();
    // Made only here: most calls are solved before (variables alone, the
    // draw all at once), and making and dropping one costs.
    let mut solver = sat();
    solver.set_deadline(deadline);
    let mut bl = Blaster::new(solver.as_mut());
    // The ranges the items on each variable alone give it: its bits
    // beyond them are constants.
    let own = &prep.bounds;
    for (id, v) in p.vars.iter().enumerate() {
        if alone.contains_key(&id) {
            continue;
        }
        if used.contains(&id) {
            let pol: Vec<bool> = (0..v.ty.width).map(|_| rng.next_u64() & 1 == 1).collect();
            match own.get(&id) {
                Some((lo, hi)) if lo <= hi => bl.declare_var_in(id, v.ty, &pol, lo, hi),
                _ => bl.declare_var(id, v.ty, &pol),
            }
        } else {
            values[id] = random_value(v, rng);
        }
    }

    // Hard items get a selector each, so that the unsat core names them.
    let (hard, mut soft, dists) = encode_items(&mut bl, p, &used, &items);

    blast.stop("blast");

    let mut assume: Vec<Lit> = hard.iter().map(|(l, _)| *l).collect();
    match stats::sat("sat first", bl.sat, &assume) {
        SolveResult::Sat => {}
        SolveResult::Unsat => {
            let core: Vec<usize> = hard
                .iter()
                .filter(|(l, _)| bl.sat.in_unsat_core(l.var))
                .map(|(_, o)| *o)
                .collect();
            return Err(RandError::unsat(p, &core));
        }
        SolveResult::Interrupted => return Err(RandError::timeout(p)),
    }

    // A `Vec` length the constraints do not bound: none when the bounds
    // the items on the length alone give it are within the limit (a length
    // alone was checked with its domain).
    for (id, limit, path) in &p.bounded {
        // A defined length was bounded by its expression's range.
        if alone.contains_key(id)
            || defined.contains(id)
            || own.get(id).is_some_and(|(_, hi)| hi <= limit)
        {
            continue;
        }
        let ty = p.vars[*id].ty;
        let gt = Expr::bin(BinOp::Gt, Expr::Var(*id, ty), Expr::konst(limit.clone()));
        let l = cond_lit(&mut bl, &gt);
        let mut a = assume.clone();
        a.push(l);
        match stats::sat("sat bound", bl.sat, &a) {
            SolveResult::Sat => {
                return Err(unbounded(p, path, limit));
            }
            SolveResult::Unsat => {}
            SolveResult::Interrupted => return Err(RandError::timeout(p)),
        }
    }

    // Soft constraints, highest priority first, each kept if it fits.
    soft.sort_by_key(|(_, prio)| std::cmp::Reverse(*prio));
    for (l, _) in &soft {
        assume.push(*l);
        match stats::sat("sat soft", bl.sat, &assume) {
            SolveResult::Sat => {}
            SolveResult::Unsat => {
                assume.pop();
            }
            SolveResult::Interrupted => return Err(RandError::timeout(p)),
        }
    }

    // `solve_order`: fix the stages in order, each by a choice drawn from
    // its variables' domains (given the stages before) where it fits, all
    // of the stage at once, so that it is uniform over the choices that
    // leave a solution.
    let own = &prep.own;
    let mut ordered_values: Vec<(VarId, BigInt)> = Vec::new();
    let mut fixed_ordered: HashMap<VarId, BigInt> = alone.clone();
    // Whether the choices drawn before the SAT solver still hold: those of
    // a stage were drawn given the stages before.
    let mut pre_kept = true;
    for stage in &prep.stages {
        // A variable alone is drawn from its domain already, uniformly
        // over the values that leave a solution.
        let ids: Vec<VarId> = stage
            .iter()
            .copied()
            .filter(|id| !alone.contains_key(id))
            .collect();
        let first = pre.next().filter(|_| pre_kept);
        if ids.is_empty() {
            continue;
        }
        let doms: Vec<domain::Dom> = ids
            .iter()
            .map(|&id| match own.get(&id) {
                Some(d) => domain::ordered_dom(p, prep.on(&items, id), id, d, own, &fixed_ordered),
                None => domain::Dom::default(),
            })
            .collect();
        // The domains hold every value left a solution, and one is (the
        // assumptions so far hold): single values need no check.
        let single: Option<Vec<BigInt>> = doms
            .iter()
            .map(|d| match &d[..] {
                [(lo, hi)] if lo == hi => Some(lo.clone()),
                _ => None,
            })
            .collect();
        if let Some(vs) = single {
            for (&id, v) in ids.iter().zip(vs) {
                assume.extend(eq_lits(&bl, id, p.vars[id].ty, &v));
                fixed_ordered.insert(id, v.clone());
                ordered_values.push((id, v));
            }
            continue;
        }
        // The choice drawn before the SAT solver (the same domains, so the
        // same draw).
        let mut first = first.filter(|f| f.iter().map(|(id, _)| *id).eq(ids.iter().copied()));
        let mut fixed = false;
        for _ in 0..PICK_TRIES {
            let cand: Vec<BigInt> = match first.take() {
                Some(c) => c.into_iter().map(|(_, v)| v).collect(),
                None => ids
                    .iter()
                    .zip(&doms)
                    .map(|(&id, d)| {
                        if d.is_empty() {
                            random_value(&p.vars[id], rng)
                        } else {
                            domain::pick(d, rng)
                        }
                    })
                    .collect(),
            };
            let n = assume.len();
            for (&id, v) in ids.iter().zip(&cand) {
                assume.extend(eq_lits(&bl, id, p.vars[id].ty, v));
            }
            match stats::sat("sat ordered", bl.sat, &assume) {
                SolveResult::Sat => {
                    for (&id, v) in ids.iter().zip(cand) {
                        fixed_ordered.insert(id, v.clone());
                        ordered_values.push((id, v));
                    }
                    fixed = true;
                    break;
                }
                SolveResult::Unsat => {
                    assume.truncate(n);
                    // The choices after it were drawn given this one.
                    pre_kept = false;
                }
                SolveResult::Interrupted => return Err(RandError::timeout(p)),
            }
        }
        if !fixed {
            pre_kept = false;
            for &id in &ids {
                let v = fix_to_model(&mut bl, &mut assume, id, p.vars[id].ty, p)?;
                fixed_ordered.insert(id, v.clone());
                ordered_values.push((id, v));
            }
        }
    }

    // The rest all at once, the ordered variables fixed (and so read as
    // constants), as before the SAT instance: not with a `dist`.
    if !ordered_values.is_empty() && dists.is_empty() {
        let rest: Vec<VarId> = prep
            .rest_used
            .iter()
            .copied()
            .filter(|v| !ordered_values.iter().any(|(w, _)| w == v))
            .collect();
        for (id, v) in &ordered_values {
            values[*id] = v.clone();
        }
        let t = Timer::start();
        let none = HashMap::default();
        let drawn = draw_joint(p, &items, &rest, &[], &prep.own, &none, &mut values, rng);
        t.stop("joint after");
        stats::mark("joint after drawn", !drawn);
        if drawn {
            return Ok(values);
        }
    }

    // `dist`: pick a range by its weight and a value in it.
    for (e, ranges) in &dists {
        let total: BigInt = ranges.iter().map(|r| r.weight.clone()).sum();
        if total.is_zero() {
            continue;
        }
        let ty = e.ty();
        for _ in 0..PICK_TRIES {
            let mut pick = rng.below_big(&total);
            let r = ranges
                .iter()
                .find(|r| {
                    if pick < r.weight {
                        true
                    } else {
                        pick -= &r.weight;
                        false
                    }
                })
                .expect("pick below the total weight");
            let span: BigInt = &r.hi - &r.lo + 1;
            let val = &r.lo + rng.below_big(&span);
            let eq = Expr::bin(BinOp::Eq, e.clone(), Expr::konst_ty(val, ty));
            let b = bl.expr(&eq);
            bl.take_side();
            assume.push(b.bits[0]);
            match stats::sat("sat dist", bl.sat, &assume) {
                SolveResult::Sat => break,
                SolveResult::Unsat => {
                    assume.pop();
                }
                SolveResult::Interrupted => return Err(RandError::timeout(p)),
            }
        }
    }

    // The model drawn nearly uniformly by random XORs over the bits of the
    // variables not fixed yet (`crate::xor`); the solver's own where even
    // one XOR leaves no solution.
    let bits: Vec<Lit> = prep
        .rest_used
        .iter()
        .filter(|id| !fixed_ordered.contains_key(id))
        .flat_map(|&id| bl.free_bits(id).to_vec())
        .collect();
    let t = Timer::start();
    let drawn = crate::xor::draw(&mut bl, &assume, &bits, crate::xor_limit(), rng);
    t.stop("sat xor");
    let drawn = drawn.map_err(|_| RandError::timeout(p))?;
    if !drawn {
        match stats::sat("sat last", bl.sat, &assume) {
            SolveResult::Sat => {}
            SolveResult::Unsat => unreachable!("the assumptions were checked"),
            SolveResult::Interrupted => return Err(RandError::timeout(p)),
        }
    }
    for (id, v) in p.vars.iter().enumerate() {
        if used.contains(&id) {
            values[id] = bl.model_value(id, v.ty);
        }
    }
    Ok(values)
}

/// `solve_order` before the SAT solver: each stage's variables not alone
/// drawn from their domains (`domain::ordered_dom`, given the stages
/// before), into `pre` (a list per stage), then the rest all at once
/// (`draw_joint`); whether the rest was drawn, or `None` where the choices
/// were not all made (a domain empty) or a length may pass its limit.
/// `pre` holds the choices made, for the SAT solver to try first.
fn draw_ordered(
    p: &Problem,
    items: &[&Item],
    prep: &Prep,
    alone: &HashMap<VarId, BigInt>,
    pre: &mut Vec<Vec<(VarId, BigInt)>>,
    values: &mut [BigInt],
    rng: &mut SplitMix64,
) -> Option<bool> {
    let own = &prep.own;
    let mut fixed: HashMap<VarId, BigInt> = alone.clone();
    for stage in &prep.stages {
        let mut chosen = Vec::new();
        for &id in stage {
            if fixed.contains_key(&id) {
                continue;
            }
            let d = own.get(&id)?;
            let dom = domain::ordered_dom(p, prep.on(items, id), id, d, own, &fixed);
            if dom.is_empty() {
                return None;
            }
            chosen.push((id, domain::pick(&dom, rng)));
        }
        // Given to the stages after only: those of one stage are drawn
        // together.
        fixed.extend(chosen.iter().cloned());
        pre.push(chosen);
    }
    let rest: Vec<VarId> = prep
        .rest_used
        .iter()
        .copied()
        .filter(|v| !fixed.contains_key(v))
        .collect();
    // A length past its limit is for the SAT solver to check.
    for (id, limit, _) in &p.bounded {
        if prep
            .rest_used
            .contains(id)
            .then(|| own.get(id))
            .flatten()
            .is_some_and(|d| d.last().is_some_and(|(_, hi)| hi > limit))
        {
            return None;
        }
    }
    for (id, v) in pre.iter().flatten() {
        values[*id] = v.clone();
    }
    // The rest's domains given the choices (an item reading one, an `if`
    // they decide narrowing them by its branch taken), for those the
    // choices may narrow.
    let over: HashMap<VarId, domain::Dom> = rest
        .iter()
        .filter(|id| prep.tied_ordered.contains(id))
        .map(|id| {
            let d = &own[id];
            (
                *id,
                domain::ordered_dom(p, prep.on(items, *id), *id, d, own, &fixed),
            )
        })
        .collect();
    Some(draw_joint(p, items, &rest, &[], own, &over, values, rng))
}

/// The variables the hard items of `it` reading a variable of `ordered`,
/// or under an `if` (`under`) whose condition reads one, may narrow with
/// those as constants (`domain::narrowed_by`), into `out`: those the
/// `solve_order` choices may narrow (`domain::ordered_dom`).
fn tied_to(it: &Item, ordered: &HashSet<VarId>, under: bool, out: &mut HashSet<VarId>) {
    match it {
        Item::Hard(e, _) => {
            let mut vs = Vec::new();
            e.vars(&mut vs);
            if under || vs.iter().any(|v| ordered.contains(v)) {
                let mut narrowed = Vec::new();
                domain::narrowed_by(e, ordered, &mut narrowed);
                out.extend(narrowed);
            }
        }
        Item::If(c, a, b) => {
            let mut vs = Vec::new();
            c.vars(&mut vs);
            let under = under || vs.iter().any(|v| ordered.contains(v));
            for i in a.iter().chain(b) {
                tied_to(i, ordered, under, out);
            }
        }
        Item::Soft(..) | Item::Dist(..) => {}
        Item::Each(..) => unreachable!("loops are unrolled before solving"),
    }
}

/// What a check of the `solve_order` choices by a circuit with them as
/// constants found.
enum Fixed {
    /// A solution: the values of the variables declared.
    Sat(Vec<(VarId, BigInt)>),
    /// None, with the `soft` items or without.
    Unsat,
    /// None with every `soft` item, one without: whether the choices are
    /// dropped depends on the `soft` items kept, which the stages decide.
    Soft,
}

/// `solve_order` by circuits with its choices as constants, where the
/// draw all at once missed: much smaller than the circuit of the whole
/// problem, with the choices assumed, where an operation on them folds (a
/// division by a size chosen first). The whole choice is checked first (a
/// solution with it has every prefix too); else each stage's choice in
/// order, given those before it, the stage's drawn again while it leaves
/// no solution (`PICK_TRIES`), so that a choice is dropped only where it
/// leaves none, and the stage stays uniform over those that leave one.
/// Every `soft` item must hold, as in the draw all at once. `None` leaves
/// the call to the stages (a `soft` item not kept, or the tries out).
#[allow(clippy::too_many_arguments)]
fn solve_fixed(
    p: &Problem,
    items: &[&Item],
    prep: &Prep,
    alone: &HashMap<VarId, BigInt>,
    pre: &[Vec<(VarId, BigInt)>],
    rng: &mut SplitMix64,
    sat: &mut dyn FnMut() -> Box<dyn SatSolver>,
    deadline: Option<Instant>,
) -> Result<Option<Vec<(VarId, BigInt)>>, RandError> {
    let mut fixed: HashMap<VarId, BigInt> = pre.iter().flatten().cloned().collect();
    let mut check = |fixed: &HashMap<VarId, BigInt>, rng: &mut SplitMix64| {
        check_fixed(p, items, prep, fixed, rng, sat, deadline)
    };
    let model = match check(&fixed, rng)? {
        Fixed::Sat(m) => Some(m),
        Fixed::Soft => return Ok(None),
        Fixed::Unsat => None,
    };
    let model = match model {
        Some(m) => m,
        None => {
            // Stage by stage: the choices kept while those before them are.
            let own = &prep.own;
            let mut before: HashMap<VarId, BigInt> = alone.clone();
            // A stage's choice drawn again, given those before it.
            let redraw = |stage: &[(VarId, BigInt)],
                          before: &HashMap<VarId, BigInt>,
                          rng: &mut SplitMix64| {
                stage
                    .iter()
                    .map(|(id, _)| {
                        let d = own.get(id)?;
                        let dom = domain::ordered_dom(p, prep.on(items, *id), *id, d, own, before);
                        (!dom.is_empty()).then(|| (*id, domain::pick(&dom, rng)))
                    })
                    .collect::<Option<Vec<_>>>()
            };
            fixed.clear();
            let mut kept = true;
            let mut last = None;
            for stage in pre {
                if stage.is_empty() {
                    continue;
                }
                let mut cand = if kept {
                    stage.clone()
                } else {
                    match redraw(stage, &before, rng) {
                        Some(c) => c,
                        None => return Ok(None),
                    }
                };
                let mut found = None;
                for _ in 0..PICK_TRIES {
                    fixed.extend(cand.iter().cloned());
                    match check(&fixed, rng)? {
                        Fixed::Sat(m) => {
                            found = Some(m);
                            break;
                        }
                        Fixed::Soft => return Ok(None),
                        Fixed::Unsat => {
                            kept = false;
                            cand = match redraw(stage, &before, rng) {
                                Some(c) => c,
                                None => return Ok(None),
                            };
                        }
                    }
                }
                let Some(m) = found else {
                    return Ok(None);
                };
                before.extend(cand);
                last = Some(m);
            }
            match last {
                Some(m) => m,
                None => return Ok(None),
            }
        }
    };
    let mut out: Vec<(VarId, BigInt)> = fixed.into_iter().collect();
    out.extend(model);
    Ok(Some(out))
}

/// Checks the items with the variables `fixed` as constants, by a circuit
/// of the other variables of `prep.rest_used`.
fn check_fixed(
    p: &Problem,
    items: &[&Item],
    prep: &Prep,
    fixed: &HashMap<VarId, BigInt>,
    rng: &mut SplitMix64,
    sat: &mut dyn FnMut() -> Box<dyn SatSolver>,
    deadline: Option<Instant>,
) -> Result<Fixed, RandError> {
    let t = Timer::start();
    let items: Vec<Item> = items.iter().map(|it| domain::fix_item(it, fixed)).collect();
    let decl: Vec<VarId> = prep
        .rest_used
        .iter()
        .copied()
        .filter(|v| !fixed.contains_key(v))
        .collect();
    let mut solver = sat();
    solver.set_deadline(deadline);
    let mut bl = Blaster::new(solver.as_mut());
    let bounds = if narrow() {
        optimize::bounds(p, items.iter())
    } else {
        HashMap::default()
    };
    for &id in &decl {
        let ty = p.vars[id].ty;
        let pol: Vec<bool> = (0..ty.width).map(|_| rng.next_u64() & 1 == 1).collect();
        match bounds.get(&id) {
            Some((lo, hi)) if lo <= hi => bl.declare_var_in(id, ty, &pol, lo, hi),
            _ => bl.declare_var(id, ty, &pol),
        }
    }
    let refs: Vec<&Item> = items.iter().collect();
    let used: HashSet<VarId> = decl.iter().copied().collect();
    let (hard, soft, _) = encode_items(&mut bl, p, &used, &refs);
    t.stop("blast fixed");
    let mut assume: Vec<Lit> = hard.iter().map(|(l, _)| *l).collect();
    let n = assume.len();
    assume.extend(soft.iter().map(|(l, _)| *l));
    let r = match stats::sat("sat fixed", bl.sat, &assume) {
        SolveResult::Sat => {
            let m = decl
                .iter()
                .map(|&id| (id, bl.model_value(id, p.vars[id].ty)))
                .collect();
            Fixed::Sat(m)
        }
        SolveResult::Unsat if soft.is_empty() => Fixed::Unsat,
        SolveResult::Unsat => match stats::sat("sat fixed", bl.sat, &assume[..n]) {
            SolveResult::Sat => Fixed::Soft,
            SolveResult::Unsat => Fixed::Unsat,
            SolveResult::Interrupted => return Err(RandError::timeout(p)),
        },
        SolveResult::Interrupted => return Err(RandError::timeout(p)),
    };
    Ok(r)
}

/// Encodes `items` and the variants of the enums of `used`: the hard
/// items' selectors, the `soft` items', and the `dist`s.
#[allow(clippy::type_complexity)]
fn encode_items(
    bl: &mut Blaster,
    p: &Problem,
    used: &HashSet<VarId>,
    items: &[&Item],
) -> (
    Vec<(Lit, usize)>,
    Vec<(Lit, usize)>,
    Vec<(Expr, Vec<DistRange>)>,
) {
    let mut hard: Vec<(Lit, usize)> = Vec::new();
    let mut soft: Vec<(Lit, usize)> = Vec::new();
    let mut dists: Vec<(Expr, Vec<DistRange>)> = Vec::new();
    let t = bl.tru();
    for (id, v) in p.vars.iter().enumerate() {
        if let (true, Some(dom)) = (used.contains(&id), &v.domain) {
            let e = Expr::Var(id, v.ty);
            let lits: Vec<Lit> = dom
                .iter()
                .map(|d| {
                    let eq = Expr::bin(BinOp::Eq, e.clone(), Expr::konst_ty(d.clone(), v.ty));
                    let b = bl.expr(&eq);
                    b.bits[0]
                })
                .collect();
            let l = bl.or_n(&lits);
            bl.sat.add_clause(&[l]);
        }
    }
    for it in items {
        encode_item(bl, it, t, &mut hard, &mut soft, &mut dists);
    }
    (hard, soft, dists)
}

/// Draws the variables `ids` all at once, each uniformly from its domain
/// in `over` or else its own (`doms`, as `domain::own_doms` gives them),
/// those of a chain of `chains` together (`chain::Chain::draw`),
/// and checks every item by the evaluator,
/// `soft` ones included, up to `JOINT_TRIES` times; whether a draw held.
/// A draw that holds is uniform over the solutions in the box of the
/// domains (those keeping every `soft`). Not tried where a length's own
/// domain passes its limit, which the SAT solver checks.
#[allow(clippy::too_many_arguments)]
fn draw_joint(
    p: &Problem,
    items: &[&Item],
    ids: &[VarId],
    chains: &[crate::chain::Chain],
    doms: &HashMap<VarId, domain::Dom>,
    over: &HashMap<VarId, domain::Dom>,
    values: &mut [BigInt],
    rng: &mut SplitMix64,
) -> bool {
    let dom = |id: &VarId| over.get(id).unwrap_or(&doms[id]);
    if ids.iter().any(|id| dom(id).is_empty()) {
        return false;
    }
    for (id, limit, _) in &p.bounded {
        if ids.contains(id) && dom(id).last().is_some_and(|(_, hi)| hi > limit) {
            return false;
        }
    }
    let chained: HashSet<VarId> = chains.iter().flat_map(|c| c.vars.iter().copied()).collect();
    for _ in 0..JOINT_TRIES {
        for id in ids {
            if !chained.contains(id) {
                values[*id] = domain::pick(dom(id), rng);
            }
        }
        if !chains.iter().all(|c| c.draw(&dom, values, rng)) {
            continue;
        }
        let var = |v: VarId| values[v].clone();
        if items.iter().all(|it| holds(it, &var, true)) {
            return true;
        }
    }
    false
}

fn has_dist(it: &Item) -> bool {
    match it {
        Item::Dist(..) => true,
        Item::If(_, a, b) => a.iter().chain(b).any(has_dist),
        Item::Hard(..) | Item::Soft(..) => false,
        Item::Each(..) => unreachable!("loops are unrolled before solving"),
    }
}

/// Whether item `it` holds; a `soft` one must hold too where `soft`.
fn holds(it: &Item, var: &dyn Fn(VarId) -> BigInt, soft: bool) -> bool {
    let t = |e: &Expr| eval(e, var).is_some_and(|v| !v.is_zero());
    match it {
        Item::Hard(e, _) => t(e),
        Item::Soft(e, _) => !soft || t(e),
        Item::Dist(e, ranges, _) => eval(e, var).is_some_and(|v| {
            ranges
                .iter()
                .any(|r| !r.weight.is_zero() && r.lo <= v && v <= r.hi)
        }),
        Item::If(c, a, b) => {
            if t(c) {
                a.iter().all(|i| holds(i, var, soft))
            } else {
                b.iter().all(|i| holds(i, var, soft))
            }
        }
        Item::Each(..) => unreachable!("loops are unrolled before solving"),
    }
}

/// The error for a `Vec` length that may exceed its limit.
pub fn unbounded(p: &Problem, path: &str, limit: &BigInt) -> RandError {
    RandError::build(
        &p.owner,
        format!(
            "the length of `{path}` is not bounded: add a constraint like `{path}.len() <= N` (N <= {limit})"
        ),
    )
}

fn fix_to_model(
    bl: &mut Blaster,
    assume: &mut Vec<Lit>,
    id: VarId,
    ty: Ty,
    p: &Problem,
) -> Result<BigInt, RandError> {
    match stats::sat("sat fix", bl.sat, assume) {
        SolveResult::Sat => {
            let v = bl.model_value(id, ty);
            let lits = eq_lits(bl, id, ty, &v);
            assume.extend(lits);
            Ok(v)
        }
        SolveResult::Unsat => unreachable!("the assumptions were checked"),
        SolveResult::Interrupted => Err(RandError::timeout(p)),
    }
}

/// Literals fixing a variable's bits to a value.
fn eq_lits(bl: &Blaster, id: VarId, ty: Ty, v: &BigInt) -> Vec<Lit> {
    let p = ty.pattern(v);
    bl.var_bits(id)
        .iter()
        .enumerate()
        .map(|(i, l)| if p.bit(i as u64) { *l } else { !*l })
        .collect()
}

fn random_value(v: &VarInfo, rng: &mut SplitMix64) -> BigInt {
    match &v.domain {
        Some(d) if !d.is_empty() => d[(rng.next_u64() % d.len() as u64) as usize].clone(),
        _ => {
            let span = BigInt::from(1u8) << v.ty.width;
            v.ty.wrap(&rng.below_big(&span))
        }
    }
}

fn encode_item(
    bl: &mut Blaster,
    it: &Item,
    guard: Lit,
    hard: &mut Vec<(Lit, usize)>,
    soft: &mut Vec<(Lit, usize)>,
    dists: &mut Vec<(Expr, Vec<DistRange>)>,
) {
    match it {
        Item::Hard(e, o) => {
            let l = cond_lit(bl, e);
            let sel = bl.new_lit();
            bl.sat.add_clause(&[!sel, !guard, l]);
            hard.push((sel, *o));
        }
        Item::Soft(e, prio) => {
            let l = cond_lit(bl, e);
            let sel = bl.new_lit();
            bl.sat.add_clause(&[!sel, !guard, l]);
            soft.push((sel, *prio));
        }
        Item::Dist(e, ranges, o) => {
            let mut any = Vec::new();
            for r in ranges.iter().filter(|r| !r.weight.is_zero()) {
                let ge = Expr::bin(BinOp::Ge, e.clone(), Expr::konst(r.lo.clone()));
                let le = Expr::bin(BinOp::Le, e.clone(), Expr::konst(r.hi.clone()));
                let inr = Expr::bin(BinOp::LAnd, ge, le);
                any.push(cond_lit(bl, &inr));
            }
            let l = bl.or_n(&any);
            let sel = bl.new_lit();
            bl.sat.add_clause(&[!sel, !guard, l]);
            hard.push((sel, *o));
            dists.push((e.clone(), ranges.clone()));
        }
        Item::If(c, a, b) => {
            let cl = cond_lit(bl, c);
            let ga = bl.and2(guard, cl);
            let gb = bl.and2(guard, !cl);
            for i in a {
                encode_item(bl, i, ga, hard, soft, dists);
            }
            for i in b {
                encode_item(bl, i, gb, hard, soft, dists);
            }
        }
        Item::Each(..) => unreachable!("loops are unrolled before solving"),
    }
}

/// The literal of a condition, including its side conditions.
fn cond_lit(bl: &mut Blaster, e: &Expr) -> Lit {
    let b = bl.expr(e);
    let l = bl.truth(&b);
    let mut side = bl.take_side();
    if side.is_empty() {
        l
    } else {
        side.push(l);
        bl.and_n(&side)
    }
}

/// Checks a solution against the hard constraints.
pub fn check(p: &Problem, values: &[BigInt]) -> bool {
    let var = |id: VarId| values[id].clone();
    p.items.iter().all(|i| holds(i, &var, false))
        && p.vars.iter().enumerate().all(|(id, v)| {
            v.domain.as_ref().is_none_or(|d| d.contains(&values[id]))
                && v.ty.wrap(&values[id]) == values[id]
        })
}
