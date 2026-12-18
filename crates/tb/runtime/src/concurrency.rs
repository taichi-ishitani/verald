//! Running futures together within a task: SystemVerilog's `fork` forms.
//!
//! | SystemVerilog       | here                                   |
//! |---------------------|----------------------------------------|
//! | `fork .. join`      | [`join`], [`try_join`]                 |
//! | `fork .. join_any`  | [`first`] (the other is dropped)       |
//! | `fork .. join_none` | [`ForkScope::fork`] inside a [`fork_scope`] |
//! | `disable fork`      | dropping the scope                     |
//!
//! A forked task returns `Result<(), TestError>`; its error ends the scope
//! with it, as [`try_join`] ends at the first error.

use std::cell::RefCell;
use std::future::{Future, poll_fn};
use std::pin::{Pin, pin};
use std::task::Poll;

use crate::TestError;

/// Yields once: the task goes to the back of the ready queue and resumes in
/// the same hook, after the tasks already ready.
pub async fn yield_now() {
    let mut yielded = false;
    poll_fn(|cx| {
        if yielded {
            Poll::Ready(())
        } else {
            yielded = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await
}

/// Runs two futures together; returns both outputs.
pub async fn join<A: Future, B: Future>(a: A, b: B) -> (A::Output, B::Output) {
    let mut a = pin!(a);
    let mut b = pin!(b);
    let mut out_a = None;
    let mut out_b = None;
    poll_fn(|cx| {
        if out_a.is_none()
            && let Poll::Ready(v) = a.as_mut().poll(cx)
        {
            out_a = Some(v);
        }
        if out_b.is_none()
            && let Poll::Ready(v) = b.as_mut().poll(cx)
        {
            out_b = Some(v);
        }
        if out_a.is_some() && out_b.is_some() {
            Poll::Ready((out_a.take().unwrap(), out_b.take().unwrap()))
        } else {
            Poll::Pending
        }
    })
    .await
}

/// Runs two fallible futures together; returns both outputs, or the first
/// error, dropping the other future.
pub async fn try_join<A, B, TA, TB, E>(a: A, b: B) -> Result<(TA, TB), E>
where
    A: Future<Output = Result<TA, E>>,
    B: Future<Output = Result<TB, E>>,
{
    let mut a = pin!(a);
    let mut b = pin!(b);
    let mut out_a = None;
    let mut out_b = None;
    poll_fn(|cx| {
        if out_a.is_none()
            && let Poll::Ready(v) = a.as_mut().poll(cx)
        {
            match v {
                Ok(v) => out_a = Some(v),
                Err(e) => return Poll::Ready(Err(e)),
            }
        }
        if out_b.is_none()
            && let Poll::Ready(v) = b.as_mut().poll(cx)
        {
            match v {
                Ok(v) => out_b = Some(v),
                Err(e) => return Poll::Ready(Err(e)),
            }
        }
        if out_a.is_some() && out_b.is_some() {
            Poll::Ready(Ok((out_a.take().unwrap(), out_b.take().unwrap())))
        } else {
            Poll::Pending
        }
    })
    .await
}

/// The output of [`first`]: which future ended first.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Either<A, B> {
    First(A),
    Second(B),
}

/// Runs two futures until one ends; the other is dropped. When both are
/// ready at the same poll, the first wins.
pub async fn first<A: Future, B: Future>(a: A, b: B) -> Either<A::Output, B::Output> {
    let mut a = pin!(a);
    let mut b = pin!(b);
    poll_fn(|cx| {
        if let Poll::Ready(v) = a.as_mut().poll(cx) {
            return Poll::Ready(Either::First(v));
        }
        if let Poll::Ready(v) = b.as_mut().poll(cx) {
            return Poll::Ready(Either::Second(v));
        }
        Poll::Pending
    })
    .await
}

type Forked<'a> = Pin<Box<dyn Future<Output = Result<(), TestError>> + 'a>>;

/// The tasks forked in a [`fork_scope`].
pub struct ForkScope<'a> {
    running: RefCell<Vec<Forked<'a>>>,
    /// Forked since the last poll; moved to `running` by the scope.
    added: RefCell<Vec<Forked<'a>>>,
}

impl<'a> ForkScope<'a> {
    /// Starts `task` alongside the scope's body, as SystemVerilog's
    /// `fork .. join_none`: it runs until it ends or the scope is dropped.
    /// An error it returns ends the scope with that error.
    pub fn fork(&self, task: impl Future<Output = Result<(), TestError>> + 'a) {
        self.added.borrow_mut().push(Box::pin(task));
    }
}

/// Runs `body` with a scope to fork tasks in. The forked tasks are owned by
/// the scope and polled along with the body, so they may borrow what
/// outlives the scope and need no `'static`. The scope ends with `Ok` and
/// the body's output when the body and every forked task have ended; at the
/// first error of a forked task it ends with that error at once, dropping
/// the body and the other tasks (a `TestError` is fatal: the run phase
/// would drop them anyway, and a driver's endless threads would otherwise
/// keep the error from ever being returned). Dropping the scope drops them
/// all (a reset dropping a driver's work drops what it forked).
pub async fn fork_scope<'a, R>(
    body: impl AsyncFnOnce(&ForkScope<'a>) -> R,
) -> Result<R, TestError> {
    let scope = ForkScope {
        running: RefCell::new(Vec::new()),
        added: RefCell::new(Vec::new()),
    };
    let mut body = pin!(body(&scope));
    let mut output = None;
    poll_fn(|cx| {
        if output.is_none()
            && let Poll::Ready(v) = body.as_mut().poll(cx)
        {
            output = Some(v);
        }
        let mut running = scope.running.borrow_mut();
        let mut i = 0;
        loop {
            // Tasks the body forked join the run.
            running.append(&mut scope.added.borrow_mut());
            if i >= running.len() {
                break;
            }
            match running[i].as_mut().poll(cx) {
                Poll::Ready(Ok(())) => drop(running.remove(i)),
                Poll::Ready(Err(error)) => return Poll::Ready(Err(error)),
                Poll::Pending => i += 1,
            }
        }
        if output.is_some() && running.is_empty() {
            Poll::Ready(Ok(output.take().unwrap()))
        } else {
            Poll::Pending
        }
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::task::{Context, Waker};

    fn poll<F: Future>(future: &mut Pin<Box<F>>) -> Poll<F::Output> {
        future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
    }

    /// Pending until `ends` is set, then ready with `result`.
    async fn task(ends: &Cell<bool>, result: Result<(), TestError>) -> Result<(), TestError> {
        poll_fn(|_| {
            if ends.get() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
        result
    }

    /// Counts its drops.
    struct DropGuard<'a>(&'a Cell<u32>);

    impl Drop for DropGuard<'_> {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    #[test]
    fn ok_with_the_body_output_when_all_end() {
        let ends = Cell::new(false);
        let ends = &ends;
        let mut scope = Box::pin(fork_scope(async |scope| {
            scope.fork(task(ends, Ok(())));
            scope.fork(task(ends, Ok(())));
            7
        }));
        // The body has ended; the forked tasks have not.
        assert!(poll(&mut scope).is_pending());
        ends.set(true);
        assert_eq!(poll(&mut scope), Poll::Ready(Ok(7)));
    }

    #[test]
    fn a_forked_error_ends_the_scope_and_drops_the_rest() {
        let ends = Cell::new(false);
        let fails = Cell::new(false);
        let drops = Cell::new(0);
        let (ends, fails, drops) = (&ends, &fails, &drops);
        let mut scope = Box::pin(fork_scope(async |scope| {
            let _guard = DropGuard(drops);
            scope.fork(async move {
                let _guard = DropGuard(drops);
                task(ends, Ok(())).await
            });
            scope.fork(task(fails, Err(TestError::new("failed"))));
            // The body never ends.
            poll_fn(|_| Poll::<()>::Pending).await
        }));
        assert!(poll(&mut scope).is_pending());
        fails.set(true);
        assert_eq!(poll(&mut scope), Poll::Ready(Err(TestError::new("failed"))));
        drop(scope);
        assert_eq!(drops.get(), 2);
    }

    #[test]
    fn an_error_of_a_task_forked_after_the_first_poll_ends_the_scope() {
        let forks = Cell::new(false);
        let fails = Cell::new(false);
        let (forks, fails) = (&forks, &fails);
        let mut scope = Box::pin(fork_scope(async |scope| {
            // Forked while the scope is already running.
            task(forks, Ok(())).await.unwrap();
            scope.fork(task(fails, Err(TestError::new("late"))));
        }));
        assert!(poll(&mut scope).is_pending());
        forks.set(true);
        assert!(poll(&mut scope).is_pending());
        fails.set(true);
        assert_eq!(poll(&mut scope), Poll::Ready(Err(TestError::new("late"))));
    }
}
