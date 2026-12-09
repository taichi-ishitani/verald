//! `#[rand_fn]`: functions whose `#[rand]` arguments the solver chooses,
//! under the function's own constraints and the caller's (`with!`).

use std::cell::RefCell;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use verald_random::{
    RandError, RandErrorKind, constraint_fn, constraints, rand_fn, set_seed, with,
};

/// Runs a future that never waits.
fn block_on<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    match f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(v) => v,
        Poll::Pending => panic!("the future waited"),
    }
}

// ---- a free function ----

thread_local! {
    static CALLS: RefCell<Vec<(u32, u8)>> = const { RefCell::new(Vec::new()) };
}

#[rand_fn]
fn set_address(#[rand] mut addr: u32, len: u8) {
    #[constraint]
    let aligned = || {
        addr % 4 == 0;
    };
    #[constraint]
    let in_window = || {
        addr < len as u32 * 0x100;
    };

    addr += 0; // the argument keeps its `mut`
    CALLS.with(|c| c.borrow_mut().push((addr, len)));
}

fn calls() -> Vec<(u32, u8)> {
    CALLS.with(|c| c.borrow_mut().drain(..).collect())
}

#[constraints(for SetAddressArgs)]
struct High;

#[constraints(for SetAddressArgs)]
impl High {
    fn high() {
        addr >= 0x200;
    }
}

#[test]
fn a_free_function_solves_its_arguments() {
    set_seed(1);
    for _ in 0..50 {
        set_address(4, ()).unwrap();
    }
    for (addr, len) in calls() {
        assert_eq!(len, 4);
        assert_eq!(addr % 4, 0);
        assert!(addr < 0x400, "{addr:#x}");
    }
}

#[test]
fn the_caller_adds_constraints() {
    set_seed(2);
    let max = 0x40u32;
    for _ in 0..30 {
        set_address(4, with! { addr < local::max; }).unwrap();
        set_address(4, High).unwrap();
    }
    for (i, (addr, _)) in calls().into_iter().enumerate() {
        assert_eq!(addr % 4, 0);
        if i % 2 == 0 {
            assert!(addr < 0x40, "{addr:#x}");
        } else {
            assert!((0x200..0x400).contains(&addr), "{addr:#x}");
        }
    }
    set_address(4, with! { addr == 0x100; }).unwrap();
    assert_eq!(calls(), [(0x100, 4)]);
    set_address(4, (High, with! { addr < 0x210; })).unwrap();
    let [(addr, _)] = calls()[..] else { panic!() };
    assert!(addr == 0x200 || addr == 0x204 || addr == 0x208 || addr == 0x20c);
}

#[test]
fn the_functions_constraints_always_hold() {
    set_seed(3);
    // Unaligned: against `aligned`.
    let e = set_address(4, with! { addr == 0x101; }).unwrap_err();
    assert_eq!(e.kind(), RandErrorKind::Unsatisfiable);
    assert!(e.to_string().contains("set_address::aligned"), "{e}");
    // `len` is 0: `in_window` is a precondition no address meets.
    let e = set_address(0, ()).unwrap_err();
    assert_eq!(e.kind(), RandErrorKind::Unsatisfiable);
    assert!(e.to_string().contains("set_address::in_window"), "{e}");
    // The body did not run.
    assert!(calls().is_empty());
}

// ---- methods ----

struct Config {
    regs: u8,
}

struct Sequencer {
    config: Config,
    sent: RefCell<Vec<(u8, u16)>>,
}

#[derive(Debug, PartialEq)]
enum TestError {
    Rand(RandErrorKind),
    Refused,
}

impl From<RandError> for TestError {
    fn from(e: RandError) -> Self {
        TestError::Rand(e.kind())
    }
}

#[constraint_fn]
fn below(x: u8, #[constant] limit: u8) {
    x < limit;
}

#[rand_fn]
impl Sequencer {
    fn new(regs: u8) -> Self {
        Sequencer {
            config: Config { regs },
            sent: RefCell::new(Vec::new()),
        }
    }

    async fn write(&self, #[rand] addr: u8, #[rand] data: u16) -> Result<(), TestError> {
        #[constraint]
        let in_range = || {
            addr < self.config.regs;
        };

        if data == 0xdead {
            return Err(TestError::Refused);
        }
        self.sent.borrow_mut().push((addr, data));
        Ok(())
    }

    fn read(&self, #[rand] addr: u8, limit: u8) -> u8 {
        #[constraint]
        let in_range = || {
            below(addr, limit);
            addr < { self.config.regs };
        };

        addr
    }

    fn sent(&self) -> Vec<(u8, u16)> {
        self.sent.borrow_mut().drain(..).collect()
    }
}

#[test]
fn a_method_reads_self() {
    set_seed(4);
    let seqr = Sequencer::new(4);
    for _ in 0..30 {
        block_on(seqr.write(with! { data != 0xdead; })).unwrap();
    }
    let sent = seqr.sent();
    assert_eq!(sent.len(), 30);
    assert!(sent.iter().all(|(addr, _)| *addr < 4), "{sent:?}");
    block_on(seqr.write(with! { addr == 2; data == 0x1234; })).unwrap();
    assert_eq!(seqr.sent(), [(2, 0x1234)]);
}

#[test]
fn a_method_returning_a_result_returns_the_failure_in_it() {
    set_seed(5);
    let seqr = Sequencer::new(4);
    let e = block_on(seqr.write(with! { addr == 4; })).unwrap_err();
    assert_eq!(e, TestError::Rand(RandErrorKind::Unsatisfiable));
    // A `return` in the body keeps its type.
    let e = block_on(seqr.write(with! { data == 0xdead; })).unwrap_err();
    assert_eq!(e, TestError::Refused);
    assert!(seqr.sent().is_empty());
}

#[test]
fn a_method_returning_a_value_returns_it_in_a_result() {
    set_seed(6);
    let seqr = Sequencer::new(16);
    for _ in 0..30 {
        let addr: u8 = seqr.read(3, ()).unwrap();
        assert!(addr < 3);
    }
    let e: RandError = seqr.read(0, ()).unwrap_err();
    assert_eq!(e.kind(), RandErrorKind::Unsatisfiable);
    assert!(e.to_string().contains("Sequencer::read::in_range"), "{e}");
}

#[test]
fn the_same_seed_gives_the_same_arguments() {
    let seqr = Sequencer::new(16);
    let run = |seed| {
        set_seed(seed);
        (0..10)
            .map(|_| seqr.read(16, ()).unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(run(7), run(7));
    assert_ne!(run(7), run(8));
}

// ---- bodies: `?`, references ----

struct Table {
    values: Vec<u16>,
}

#[rand_fn]
impl Table {
    fn get(&self, #[rand] index: u8) -> &u16 {
        #[constraint]
        let in_table = || {
            index < { self.values.len() as u8 };
        };

        &self.values[index as usize]
    }

    fn checked(&mut self, #[rand] index: u8) -> Result<u16, TestError> {
        #[constraint]
        let in_table = || {
            index < { self.values.len() as u8 };
        };

        let v = self.refuse_odd(index)?;
        self.values[index as usize] = 0;
        Ok(v)
    }

    async fn checked_async(&self, #[rand] index: u8) -> Result<u16, TestError> {
        #[constraint]
        let in_table = || {
            index < { self.values.len() as u8 };
        };

        let v = self.refuse_odd(index)?;
        Ok(v)
    }

    fn refuse_odd(&self, index: u8) -> Result<u16, TestError> {
        if index % 2 == 1 {
            return Err(TestError::Refused);
        }
        Ok(self.values[index as usize])
    }
}

#[test]
fn bodies_keep_question_marks_and_references() {
    set_seed(9);
    let mut table = Table {
        values: vec![10, 11, 12, 13],
    };
    let v: &u16 = table.get(with! { index == 2; }).unwrap();
    assert_eq!(*v, 12);
    assert_eq!(table.checked(with! { index == 2; }), Ok(12));
    assert_eq!(table.values[2], 0);
    assert_eq!(
        table.checked(with! { index == 1; }),
        Err(TestError::Refused)
    );
    assert_eq!(block_on(table.checked_async(with! { index == 0; })), Ok(10));
    assert_eq!(
        block_on(table.checked_async(with! { index == 3; })),
        Err(TestError::Refused)
    );
}
