//! The solver's benchmark: the time of one randomization and the calls of
//! each stage, for representative constraint patterns.
//!
//! ```text
//! cargo run --release -p verald-random --example solver_bench --features stats [-- N [PATTERN...]]
//! ```
//!
//! `N` is the number of runs of each pattern (default 200); the patterns
//! run are those whose names contain one of the `PATTERN`s, or are one
//! given as `=NAME` (all without).

#[path = "../tests/patterns/mod.rs"]
mod patterns;

use std::time::Instant;

use patterns::{
    Aligned, Alone, Array, AxiConfig, AxiRequest, Div, Narrow, Pair, Req, ReqOrder, Sum, SumTied,
    WideAlone, WideMask, WideTied,
};
use verald_random::stats;

fn main() {
    let mut args = std::env::args().skip(1);
    let n: u32 = args
        .next()
        .map(|a| a.parse().expect("N: a number of runs"))
        .unwrap_or(200);
    let filters: Vec<String> = args.collect();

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
    case!("aligned", Aligned::default(), |o| o.randomize().unwrap());
    case!("aligned_before", Aligned::default(), |o| o
        .randomize_size_first());
    {
        let cfg = AxiConfig::axi4();
        case!("axi4", AxiRequest::default(), |o| o
            .randomize(&cfg)
            .unwrap());
    }
    case!("req", Req::default(), |o| o.randomize_in(ReqOrder::None));
    case!("req_before1", Req::default(), |o| o
        .randomize_in(ReqOrder::Before1));
    case!("req_before2", Req::default(), |o| o
        .randomize_in(ReqOrder::Before2));
    case!("wide_alone", WideAlone::default(), |o| o
        .randomize()
        .unwrap());
    case!("wide_tied", WideTied::default(), |o| o.randomize().unwrap());
    case!("wide_mask", WideMask::default(), |o| o.randomize().unwrap());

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
        print!("{}", stats::take());
        println!();
    }
}
