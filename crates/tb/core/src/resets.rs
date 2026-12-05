//! Components following resets (`Scope::reset`): at an assertion their
//! `run`s are stopped and their `reset` hooks called, children first; at the
//! release their `run`s start again. The first `run` waits for the first
//! release, as UVM's drivers wait for their reset.

use std::cell::RefCell;
use std::rc::Rc;

use verald_random::{SeedSource, seeded};
use verald_tb_runtime::testbench::{self, TaskHandle};
use verald_tb_runtime::{Reset, yield_now};

use crate::component::{ErasedComponent, Node, ResetContext, RunContext};

struct Follower {
    path: Rc<str>,
    source: SeedSource,
    component: Rc<RefCell<dyn ErasedComponent>>,
    /// No `run` to stop and start.
    passive: bool,
    resets: Vec<Reset>,
    /// The `run` going, if any.
    task: Option<TaskHandle>,
}

/// Every component following a reset, children before parents.
pub(crate) struct Followers {
    followers: Vec<Follower>,
    /// The resets asserted at least once.
    seen: Vec<Reset>,
}

impl Followers {
    /// The components of the tree that follow a reset; their `run`s are
    /// not started with the others.
    pub(crate) fn new(root: &Node) -> Self {
        let mut nodes = Vec::new();
        root.post_order(&mut nodes);
        let followers = nodes
            .into_iter()
            .filter(|node| !node.resets.is_empty())
            .map(|node| Follower {
                path: node.path.clone(),
                source: node.source.clone(),
                component: node.component.clone(),
                passive: node.passive,
                resets: node.resets.clone(),
                task: None,
            })
            .collect();
        Followers {
            followers,
            seen: Vec::new(),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.followers.is_empty()
    }

    /// A change of `reset`, in the hook that saw it, before any task runs.
    pub(crate) fn changed(&mut self, reset: Reset, asserted: bool) {
        if asserted {
            if !self.seen.contains(&reset) {
                self.seen.push(reset);
            }
            // Every `run` first, so that each hook finds the others
            // stopped; dropping a `run` lets go of its component.
            for follower in self.following(reset) {
                if let Some(task) = follower.task.take() {
                    task.kill();
                }
            }
            for follower in self.following(reset) {
                let _entered = follower.source.enter();
                let mut context = ResetContext::new(follower.path.clone(), reset);
                follower.component.borrow_mut().reset(&mut context);
            }
        } else {
            let seen = &self.seen;
            for follower in self.followers.iter_mut() {
                let ready = !follower.passive
                    && follower.task.is_none()
                    && follower.resets.contains(&reset)
                    && follower
                        .resets
                        .iter()
                        .all(|r| seen.contains(r) && !r.is_asserted());
                if ready {
                    follower.task = Some(spawn_run(
                        &follower.path,
                        &follower.source,
                        &follower.component,
                    ));
                }
            }
        }
    }

    fn following(&mut self, reset: Reset) -> impl Iterator<Item = &mut Follower> {
        self.followers
            .iter_mut()
            .filter(move |follower| follower.resets.contains(&reset))
    }
}

/// Spawns a component's `run`. It borrows the component for as long as it
/// goes, which is what keeps the component from being reached meanwhile; it
/// first yields, so that every `run` started together is borrowed before
/// any user code runs.
pub(crate) fn spawn_run(
    path: &Rc<str>,
    source: &SeedSource,
    component: &Rc<RefCell<dyn ErasedComponent>>,
) -> TaskHandle {
    let component = component.clone();
    let run_path = path.clone();
    // The borrow is held across the whole run on purpose.
    #[allow(clippy::await_holding_refcell_ref)]
    let task = async move {
        let mut component = component.borrow_mut();
        yield_now().await;
        let mut run_context = RunContext::new(run_path);
        component.run(&mut run_context).await
    };
    testbench::spawn(path, seeded(source.clone(), task))
}
