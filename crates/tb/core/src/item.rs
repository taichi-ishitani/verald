//! Items shared once sent: `ItemHandle<T>`.
//!
//! A sequence builds and randomizes an item as a plain value; once sent, it
//! is an `ItemHandle<T>` that the sequence, its driver and the monitors'
//! subscribers share, as UVM passes one object by handle. What the framework
//! records about an item (its ids, its events) lives in the handle, so an
//! item is a plain struct of the user's.

use std::any::TypeId;
use std::cell::{Cell, Ref, RefCell, RefMut};
use std::fmt;
use std::rc::Rc;

use verald_tb_runtime::{Event, host};

/// The names of an item's events, as UVM's event pool names them by string:
/// a fieldless enum with `#[derive(ItemEvent)]`. A VIP names the events of
/// its protocol (`AxiEvent::AddressEnd`); [`Transfer`] names the begin and
/// end of any item.
pub trait ItemEvent: Copy + 'static {
    /// The variant's place in the enum.
    fn index(self) -> u8;
}

/// The begin and end of an item's transfer (UVM's `begin_tr` / `end_tr`),
/// which `mark_begin` and `mark_end` trigger.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Transfer {
    Begin,
    End,
}

impl ItemEvent for Transfer {
    fn index(self) -> u8 {
        self as u8
    }
}

struct Inner<T> {
    value: RefCell<T>,
    transaction_id: Cell<u64>,
    sequence_id: Cell<u64>,
    /// The item's events, each made when first triggered or asked for, as
    /// UVM's event pool makes an event on its first `get`: an item whose
    /// events no one uses allocates none. An event holds whether it is on
    /// and the time it was triggered.
    events: RefCell<Vec<(TypeId, u8, Event<u64>)>>,
}

/// An item once sent, shared by handle. Cloning shares the item.
///
/// The contents are reached with `borrow()` / `borrow_mut()`; a borrow must
/// not be held across an `.await`, where another holder's borrow would
/// panic (Clippy's `await_holding_refcell_ref` lint catches it).
pub struct ItemHandle<T> {
    inner: Rc<Inner<T>>,
}

impl<T> Clone for ItemHandle<T> {
    fn clone(&self) -> Self {
        ItemHandle {
            inner: self.inner.clone(),
        }
    }
}

impl<T: fmt::Debug> fmt::Debug for ItemHandle<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.inner.value.try_borrow() {
            Ok(value) => value.fmt(f),
            Err(_) => f.write_str("ItemHandle(<borrowed>)"),
        }
    }
}

/// `item.into()` where a handle is expected: `port.write(&item.into())`.
impl<T> From<T> for ItemHandle<T> {
    fn from(value: T) -> Self {
        ItemHandle::new(value)
    }
}

/// `item.into_handle()`: an item, made, put in a handle (a monitor's, to
/// publish).
pub trait IntoHandle: Sized {
    fn into_handle(self) -> ItemHandle<Self> {
        ItemHandle::new(self)
    }
}

impl<T> IntoHandle for T {}

impl<T> ItemHandle<T> {
    /// Shares `value` as a sent item.
    pub fn new(value: T) -> Self {
        ItemHandle {
            inner: Rc::new(Inner {
                value: RefCell::new(value),
                transaction_id: Cell::new(0),
                sequence_id: Cell::new(0),
                events: RefCell::new(Vec::new()),
            }),
        }
    }

    /// Borrows the item. Panics if it is borrowed mutably.
    pub fn borrow(&self) -> Ref<'_, T> {
        self.inner.value.borrow()
    }

    /// Borrows the item mutably. Panics if it is borrowed.
    pub fn borrow_mut(&self) -> RefMut<'_, T> {
        self.inner.value.borrow_mut()
    }

    /// Whether two handles share one item.
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.inner, &other.inner)
    }

    /// The id the sequencer gave the item's transaction; responses are
    /// matched to requests by it. 0 before the item is sent.
    pub fn transaction_id(&self) -> u64 {
        self.inner.transaction_id.get()
    }

    /// The id of the sequence that sent the item; 0 if none did.
    pub fn sequence_id(&self) -> u64 {
        self.inner.sequence_id.get()
    }

    pub(crate) fn set_ids(&self, sequence_id: u64, transaction_id: u64) {
        self.inner.sequence_id.set(sequence_id);
        self.inner.transaction_id.set(transaction_id);
    }

    /// The event `key`, made if it is not yet; clones share it.
    pub fn event<E: ItemEvent>(&self, key: E) -> Event<u64> {
        let (ty, index) = (TypeId::of::<E>(), key.index());
        let mut events = self.inner.events.borrow_mut();
        if let Some((.., event)) = events.iter().find(|(t, i, _)| *t == ty && *i == index) {
            return event.clone();
        }
        let event = Event::new();
        events.push((ty, index, event.clone()));
        event
    }

    /// Triggers the event `key` with the current time, waking its waiters.
    pub fn trigger<E: ItemEvent>(&self, key: E) {
        self.event(key).trigger_with(host::time());
    }

    /// Whether the event `key` has been triggered.
    pub fn is_on<E: ItemEvent>(&self, key: E) -> bool {
        self.time(key).is_some()
    }

    /// The time the event `key` was triggered, if it has been.
    pub fn time<E: ItemEvent>(&self, key: E) -> Option<u64> {
        let (ty, index) = (TypeId::of::<E>(), key.index());
        let events = self.inner.events.borrow();
        events
            .iter()
            .find(|(t, i, _)| *t == ty && *i == index)
            .and_then(|(.., event)| event.data())
    }

    /// Marks the transfer begun: a driver or monitor, when it begins
    /// (`trigger(Transfer::Begin)`).
    pub fn mark_begin(&self) {
        self.trigger(Transfer::Begin);
    }

    /// Marks the transfer ended: a driver or monitor, when it ends
    /// (`trigger(Transfer::End)`).
    pub fn mark_end(&self) {
        self.trigger(Transfer::End);
    }

    pub fn began(&self) -> bool {
        self.is_on(Transfer::Begin)
    }

    pub fn ended(&self) -> bool {
        self.is_on(Transfer::End)
    }

    /// The event triggered when the transfer begins, with its time:
    /// `item.begin_event().wait_on().await`.
    pub fn begin_event(&self) -> Event<u64> {
        self.event(Transfer::Begin)
    }

    /// The event triggered when the transfer ends, with its time:
    /// `item.end_event().wait_on().await`.
    pub fn end_event(&self) -> Event<u64> {
        self.event(Transfer::End)
    }
}
