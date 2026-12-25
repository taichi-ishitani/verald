//! `solve_order`: its statements' groups merged into one order, chosen in
//! stages (see "solve_order" in `random-design.md`).

use crate::hash::{HashMap, HashSet};

use super::domain::item_vars;
use super::ir::{Item, Origin, OriginId, VarId};

/// The `solve_order` statements as built: each its groups' variables (a
/// group emptied where its variables are constants). Merged by the plan
/// (`merge`), so that a problem coming back is not merged again.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Order(pub Vec<Vec<Vec<VarId>>>);

impl Order {
    /// Whether no variable is ordered.
    pub fn is_empty(&self) -> bool {
        self.0.iter().flatten().all(|g| g.is_empty())
    }

    /// The variables ordered, each as often as named.
    pub fn vars(&self) -> impl Iterator<Item = VarId> + '_ {
        self.0.iter().flatten().flatten().copied()
    }

    /// The statements with their variables numbered by `map`, those it
    /// maps to `usize::MAX` left out.
    pub fn renumber(&self, map: &[usize]) -> Order {
        Order(
            self.0
                .iter()
                .map(|st| {
                    st.iter()
                        .map(|g| {
                            g.iter()
                                .map(|&id| map[id])
                                .filter(|&id| id != usize::MAX)
                                .collect()
                        })
                        .collect()
                })
                .collect(),
        )
    }
}

/// The order the statements give: their groups merged (the variables a
/// statement puts in one group are chosen together), sorted by stage.
#[derive(Clone, Debug, Default)]
pub struct Merged {
    /// The groups, each sorted, by stage.
    pub groups: Vec<Vec<VarId>>,
    /// For each group, the groups that come before it, directly or not.
    pub before: Vec<Vec<usize>>,
    /// For each group, its stage: the longest line of groups before it.
    pub stage: Vec<usize>,
}

impl Merged {
    /// The variables of each stage, chosen together.
    pub fn stages(&self) -> Vec<Vec<VarId>> {
        let mut out: Vec<Vec<VarId>> = Vec::new();
        for (g, &s) in self.groups.iter().zip(&self.stage) {
            if out.len() <= s {
                out.resize(s + 1, Vec::new());
            }
            out[s].extend(g);
        }
        out
    }
}

/// Merges the statements' groups (each a list of groups, in order) into
/// one order; the error where they disagree (two variables chosen
/// together by one and in order by another) or order in a cycle. `name`
/// gives a variable's path.
pub fn merge(order: &Order, name: impl Fn(VarId) -> String) -> Result<Merged, String> {
    let stmts = &order.0;
    // The variables a group holds are one class.
    let mut index: HashMap<VarId, usize> = HashMap::default();
    let mut vars: Vec<VarId> = Vec::new();
    for id in stmts.iter().flatten().flatten() {
        index.entry(*id).or_insert_with(|| {
            vars.push(*id);
            vars.len() - 1
        });
    }
    let mut uf = UnionFind::new(vars.len());
    for g in stmts.iter().flatten() {
        for w in g.windows(2) {
            uf.union(index[&w[0]], index[&w[1]]);
        }
    }
    let mut class_of: HashMap<usize, usize> = HashMap::default();
    let mut classes: Vec<Vec<VarId>> = Vec::new();
    for (i, &id) in vars.iter().enumerate() {
        let c = *class_of.entry(uf.find(i)).or_insert_with(|| {
            classes.push(Vec::new());
            classes.len() - 1
        });
        classes[c].push(id);
    }
    let class = |id: VarId| class_of[&uf.find_ro(index[&id])];

    // Each group before the next one of its statement (groups emptied by
    // constants skipped).
    let n = classes.len();
    let mut succ: Vec<HashSet<usize>> = vec![HashSet::default(); n];
    for stmt in stmts {
        let groups: Vec<&Vec<VarId>> = stmt.iter().filter(|g| !g.is_empty()).collect();
        for w in groups.windows(2) {
            let (a, b) = (class(w[0][0]), class(w[1][0]));
            if a == b {
                let u = w[0].iter().find(|&&u| w[1].contains(&u));
                return Err(match u {
                    Some(&u) => format!("`solve_order` puts `{}` in two groups", name(u)),
                    None => {
                        let v = w[1].iter().find(|&&v| class(v) == a).expect("one");
                        format!(
                            "`{}` and `{}` are chosen in order by one `solve_order` \
                             and together by another",
                            name(w[0][0]),
                            name(*v)
                        )
                    }
                });
            }
            succ[a].insert(b);
        }
    }

    // Stages by a topological order: the longest line before each class.
    let mut indeg = vec![0usize; n];
    for s in &succ {
        for &b in s {
            indeg[b] += 1;
        }
    }
    let mut queue: Vec<usize> = (0..n).filter(|&c| indeg[c] == 0).collect();
    let mut topo = Vec::with_capacity(n);
    let mut stage = vec![0usize; n];
    while let Some(c) = queue.pop() {
        topo.push(c);
        let mut next: Vec<usize> = succ[c].iter().copied().collect();
        next.sort_unstable();
        for b in next {
            stage[b] = stage[b].max(stage[c] + 1);
            indeg[b] -= 1;
            if indeg[b] == 0 {
                queue.push(b);
            }
        }
    }
    if topo.len() < n {
        return Err(cycle(&classes, &succ, &indeg, &name));
    }
    // The classes before each, directly or not.
    let mut pred: Vec<HashSet<usize>> = vec![HashSet::default(); n];
    for &c in &topo {
        let mut next: Vec<usize> = succ[c].iter().copied().collect();
        next.sort_unstable();
        for b in next {
            let from: Vec<usize> = pred[c].iter().copied().collect();
            pred[b].insert(c);
            pred[b].extend(from);
        }
    }

    // Sorted by stage, then by their least variable.
    for c in &mut classes {
        c.sort_unstable();
    }
    let mut ids: Vec<usize> = (0..n).collect();
    ids.sort_by_key(|&c| (stage[c], classes[c][0]));
    let mut pos = vec![0; n];
    for (i, &c) in ids.iter().enumerate() {
        pos[c] = i;
    }
    Ok(Merged {
        groups: ids.iter().map(|&c| classes[c].clone()).collect(),
        before: ids
            .iter()
            .map(|&c| {
                let mut b: Vec<usize> = pred[c].iter().map(|&d| pos[d]).collect();
                b.sort_unstable();
                b
            })
            .collect(),
        stage: ids.iter().map(|&c| stage[c]).collect(),
    })
}

/// The error for the classes left in a cycle (`indeg` nonzero): one
/// cycle among them, found walking back from one.
fn cycle(
    classes: &[Vec<VarId>],
    succ: &[HashSet<usize>],
    indeg: &[usize],
    name: &impl Fn(VarId) -> String,
) -> String {
    let left: Vec<usize> = (0..classes.len()).filter(|&c| indeg[c] > 0).collect();
    // Each class left has one before it left too.
    let pred_left = |c: usize| {
        left.iter()
            .copied()
            .find(|&a| succ[a].contains(&c))
            .expect("a class left has one left before it")
    };
    let mut seen: Vec<usize> = Vec::new();
    let mut c = left[0];
    while !seen.contains(&c) {
        seen.push(c);
        c = pred_left(c);
    }
    let start = seen.iter().position(|&s| s == c).expect("seen");
    let mut line: Vec<usize> = seen[start..].to_vec();
    line.reverse();
    // From the class of the least variable, so that the report is one.
    let least = (0..line.len())
        .min_by_key(|&i| classes[line[i]].iter().min())
        .expect("a cycle");
    line.rotate_left(least);
    let names: Vec<String> = line
        .iter()
        .chain(std::iter::once(&line[0]))
        .map(|&c| group_name(&classes[c], name))
        .collect();
    format!(
        "the `solve_order`s order in a cycle: {}",
        names.join(" before ")
    )
}

fn group_name(g: &[VarId], name: &impl Fn(VarId) -> String) -> String {
    let names: Vec<String> = g.iter().map(|&v| format!("`{}`", name(v))).collect();
    format!("[{}]", names.join(", "))
}

/// The error where two groups the order leaves unordered are tied by the
/// items (through variables other than those of the groups before both,
/// which are constants when either is chosen): naming the groups and the
/// items tying them.
pub fn tied(
    order: &Merged,
    items: &[Item],
    origins: &[Origin],
    name: impl Fn(VarId) -> String,
) -> Option<String> {
    if order.groups.len() < 2 {
        return None;
    }
    // Each item's variables, and the items on each variable.
    let item_vs: Vec<Vec<VarId>> = items
        .iter()
        .map(|it| {
            let mut vs = Vec::new();
            item_vars(it, &mut vs);
            vs.sort_unstable();
            vs.dedup();
            vs
        })
        .collect();
    let mut on: HashMap<VarId, Vec<usize>> = HashMap::default();
    for (i, vs) in item_vs.iter().enumerate() {
        for &v in vs {
            on.entry(v).or_default().push(i);
        }
    }
    let n = order.groups.len();
    for g in 0..n {
        for h in g + 1..n {
            if order.before[h].contains(&g) || order.before[g].contains(&h) {
                continue;
            }
            let fixed: HashSet<VarId> = order.before[g]
                .iter()
                .filter(|c| order.before[h].contains(c))
                .flat_map(|&c| order.groups[c].iter().copied())
                .collect();
            if let Some(path) = tie(&order.groups[g], &order.groups[h], &fixed, &item_vs, &on) {
                let mut s = format!(
                    "`solve_order` leaves {} and {} unordered, but the constraints tie them; \
                     order them:",
                    group_name(&order.groups[g], &name),
                    group_name(&order.groups[h], &name)
                );
                let mut seen = Vec::new();
                for i in path {
                    let Some(o) = first_origin(&items[i]) else {
                        continue;
                    };
                    if seen.contains(&o) {
                        continue;
                    }
                    seen.push(o);
                    let Some(o) = origins.get(o) else {
                        continue;
                    };
                    match o.loc {
                        None => s += &format!("\n    {}: {}", o.block, o.text),
                        Some((file, line)) => {
                            s += &format!("\n    {} ({file}:{line}): {}", o.block, o.text)
                        }
                    }
                }
                return Some(s);
            }
        }
    }
    None
}

/// The items tying a variable of `from` to one of `to`, through variables
/// not `fixed`, in order (a breadth-first search); `None` where none do.
fn tie(
    from: &[VarId],
    to: &[VarId],
    fixed: &HashSet<VarId>,
    item_vs: &[Vec<VarId>],
    on: &HashMap<VarId, Vec<usize>>,
) -> Option<Vec<usize>> {
    // The item each variable was reached by, `None` for a start.
    let mut reached: HashMap<VarId, Option<usize>> = HashMap::default();
    let mut item_from: HashMap<usize, VarId> = HashMap::default();
    let mut queue: std::collections::VecDeque<VarId> = std::collections::VecDeque::new();
    for &v in from {
        reached.insert(v, None);
        queue.push_back(v);
    }
    while let Some(v) = queue.pop_front() {
        if to.contains(&v) {
            let mut path = Vec::new();
            let mut cur = v;
            while let Some(Some(i)) = reached.get(&cur) {
                path.push(*i);
                cur = item_from[i];
            }
            path.reverse();
            return Some(path);
        }
        for &i in on.get(&v).into_iter().flatten() {
            if item_from.contains_key(&i) {
                continue;
            }
            item_from.insert(i, v);
            for &w in &item_vs[i] {
                if fixed.contains(&w) || reached.contains_key(&w) {
                    continue;
                }
                reached.insert(w, Some(i));
                queue.push_back(w);
            }
        }
    }
    None
}

/// The origin of an item, or of the first item under it that has one.
fn first_origin(it: &Item) -> Option<OriginId> {
    match it {
        Item::Hard(_, o) | Item::Dist(_, _, o) => Some(*o),
        Item::Soft(..) => None,
        Item::If(_, a, b) => a.iter().chain(b).find_map(first_origin),
        Item::Each(_, body) => body.iter().find_map(first_origin),
    }
}

struct UnionFind(Vec<usize>);

impl UnionFind {
    fn new(n: usize) -> UnionFind {
        UnionFind((0..n).collect())
    }

    fn find(&mut self, mut i: usize) -> usize {
        while self.0[i] != i {
            self.0[i] = self.0[self.0[i]];
            i = self.0[i];
        }
        i
    }

    /// `find` without shortening the paths.
    fn find_ro(&self, mut i: usize) -> usize {
        while self.0[i] != i {
            i = self.0[i];
        }
        i
    }

    fn union(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            self.0[a] = b;
        }
    }
}
