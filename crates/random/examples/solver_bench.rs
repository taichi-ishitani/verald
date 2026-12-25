//! The solver's benchmark: the time of one randomization and the calls of
//! each stage, for representative constraint patterns.
//!
//! ```text
//! cargo run --release -p verald-random --example solver_bench --features stats [-- N [--misses] [PATTERN...]]
//! ```
//!
//! `N` is the number of runs of each pattern (default 200); the patterns
//! run are those whose names contain one of the `PATTERN`s, or are one
//! given as `=NAME` (all without). `--misses` shows the problems for which
//! the plan cache missed most: those of one owner and variables together,
//! with the items in which they differ.

#[path = "../tests/patterns/mod.rs"]
mod patterns;

use std::collections::BTreeMap;
use std::time::Instant;

use patterns::{
    Aligned, Alone, Array, AxiConfig, AxiRequest, BusReq, Div, Grid, MaskFixed, MaskTied, ModConst,
    ModOdd, Narrow, Pair, Poset, Req, ReqOrder, Spans, Sum, SumTied, WideAlone, WideMask,
    WideMaskArray, WideTied,
};
use verald_random::stats;

fn main() {
    let mut args = std::env::args().skip(1);
    let n: u32 = args
        .next()
        .map(|a| a.parse().expect("N: a number of runs"))
        .unwrap_or(200);
    let (flags, filters): (Vec<String>, Vec<String>) = args.partition(|a| a.starts_with("--"));
    let misses = flags.iter().any(|f| f == "--misses");

    type Case = (&'static str, Box<dyn FnMut()>);
    let mut cases: Vec<Case> = Vec::new();
    macro_rules! case {
        ($name:expr, $obj:expr, |$o:ident| $body:expr) => {{
            let mut $o = $obj;
            $o.srandom(1);
            cases.push(($name, Box::new(move || $body)));
        }};
    }
    case!("alone", Alone::default(), |o| o.randomize().unwrap());
    case!("narrow", Narrow::default(), |o| o.randomize().unwrap());
    case!("div", Div::default(), |o| o.randomize().unwrap());
    case!("sum", Sum::new(), |o| o.randomize().unwrap());
    case!("sum_tied", SumTied::default(), |o| o.randomize().unwrap());
    case!("pair", Pair::default(), |o| o.randomize().unwrap());
    case!("array", Array::default(), |o| o.randomize().unwrap());
    case!("spans", Spans::default(), |o| o.randomize().unwrap());
    case!("aligned", Aligned::default(), |o| o.randomize().unwrap());
    case!("aligned_ordered", Aligned::default(), |o| o
        .randomize_size_first());
    {
        let cfg = AxiConfig::axi4();
        case!("axi4", AxiRequest::default(), |o| o
            .randomize(&cfg)
            .unwrap());
    }
    case!("req", Req::default(), |o| o.randomize_in(ReqOrder::None));
    case!("req_ordered1", Req::default(), |o| o
        .randomize_in(ReqOrder::Ordered1));
    case!("req_ordered2", Req::default(), |o| o
        .randomize_in(ReqOrder::Ordered2));
    case!("wide_alone", WideAlone::default(), |o| o
        .randomize()
        .unwrap());
    case!("wide_tied", WideTied::default(), |o| o.randomize().unwrap());
    case!("wide_mask", WideMask::default(), |o| o.randomize().unwrap());
    case!("wide_mask_ordered", WideMask::default(), |o| o
        .randomize_mask_first());
    case!("wide_mask_array", WideMaskArray::default(), |o| o
        .randomize()
        .unwrap());
    case!("mod_const", ModConst::default(), |o| o.randomize().unwrap());
    case!("mod_odd", ModOdd::default(), |o| o.randomize().unwrap());
    case!("mask_fixed", MaskFixed::default(), |o| o
        .randomize()
        .unwrap());
    case!("mask_tied", MaskTied::default(), |o| o.randomize().unwrap());
    case!("bus_req", BusReq::default(), |o| o.randomize().unwrap());
    case!("poset", Poset::default(), |o| o.randomize().unwrap());
    case!("grid", Grid::default(), |o| o.randomize().unwrap());

    for (name, mut run) in cases {
        let hit = |f: &String| match f.strip_prefix('=') {
            Some(exact) => name == exact,
            None => name.contains(f.as_str()),
        };
        if !filters.is_empty() && !filters.iter().any(hit) {
            continue;
        }
        // One run outside the measurement, for the first-call costs.
        run();
        stats::reset();
        let t = Instant::now();
        for _ in 0..n {
            run();
        }
        let us = t.elapsed().as_secs_f64() * 1e6 / n as f64;
        println!("== {name}: {us:.1} us/run ({n} runs)");
        let st = stats::take();
        print!("{st}");
        if misses {
            print_misses(&st);
        }
        println!();
    }
}

/// The problems missed by the plan cache, grouped by owner and variables
/// (the most missed groups first): each group's shapes, and the items in
/// which they differ, a few of their texts each.
fn print_misses(st: &stats::Stats) {
    const GROUPS: usize = 3;
    const SHOWN: usize = 3;
    const WIDTH: usize = 160;
    // The misses of each owner and variables.
    type Group<'a> = Vec<(&'a stats::Miss, u64)>;
    let mut groups: BTreeMap<(&str, &[String]), Group> = BTreeMap::new();
    for (m, n) in st.plan_misses() {
        groups.entry((&m.owner, &m.vars)).or_default().push((m, n));
    }
    let mut groups: Vec<_> = groups.into_iter().collect();
    groups.sort_by_key(|(_, ms)| std::cmp::Reverse(ms.iter().map(|m| m.1).sum::<u64>()));
    let cut = |t: &str| match t.char_indices().nth(WIDTH) {
        Some((i, _)) => format!("{}..", &t[..i]),
        None => t.to_string(),
    };
    for ((owner, vars), ms) in groups.iter().take(GROUPS) {
        let total: u64 = ms.iter().map(|m| m.1).sum();
        println!(
            "-- missed {total} times: {owner}, {} shapes, vars [{}]",
            ms.len(),
            cut(&vars.join(", "))
        );
        let len = ms[0].0.items.len();
        if ms.iter().any(|m| m.0.items.len() != len) {
            println!(
                "   items: {} to {}",
                ms.iter().map(|m| m.0.items.len()).min().unwrap_or(0),
                ms.iter().map(|m| m.0.items.len()).max().unwrap_or(0)
            );
            continue;
        }
        for i in 0..len {
            let mut texts: Vec<&str> = ms.iter().map(|m| m.0.items[i].as_str()).collect();
            texts.sort();
            texts.dedup();
            if texts.len() < 2 {
                continue;
            }
            println!("   item {i}: {} texts", texts.len());
            for t in texts.iter().take(SHOWN) {
                println!("     {}", cut(t));
            }
        }
    }
}
