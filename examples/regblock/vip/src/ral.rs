//! The bus for a register model: its front door, on the sequencer, and
//! its subscriber, predicting from the monitor's items. The bus's address
//! is a register's number, each register 16 bits: the model's address, in
//! bytes, is twice it.

use verald::prelude::*;
use verald::tb::ral::ral_subscriber;

use crate::agent::*;

/// Each access through the VIP's BFM: a beat of 16 bits per register.
impl RalFrontdoor for BusSequencer {
    async fn ral_access(
        sequencer: &SequencerHandle<Self>,
        access: &mut RalAccess<'_>,
    ) -> Result<(), TestError> {
        let mut bus = BusBfm::new(sequencer);
        for mut beat in access.beats::<u16, u8>(2) {
            let addr = (beat.addr() / 2) as u8;
            match beat.direction() {
                Direction::Write => bus.write(addr, beat.data()).await?,
                Direction::Read => beat.set_data(bus.read(addr).await?),
            }
        }
        // the bus has no error response
        access.status = Status::Ok;
        Ok(())
    }
}

/// Predicts the model `M` from the monitor's transfers, its mirrors reset
/// at each reset (`rst`).
#[component(subscriber)]
#[ral_subscriber]
pub struct BusRalSubscriber<M: RalModel> {
    #[context]
    context: BusContext,
    #[ral_model]
    model: RalModelRef<M>,
}

#[component(subscriber, passive)]
#[ral_subscriber]
impl<M: RalModel> Component for BusRalSubscriber<M> {
    type Context = BusContext;

    fn build(scope: &Scope, context: BusContext) -> Result<Self, TestError> {
        scope.reset("rst")?;
        Ok(BusRalSubscriber {
            context,
            model: RalModelRef::new(),
        })
    }
}

impl<M: RalModel> RalSubscriber for BusRalSubscriber<M> {
    type Item = BusItemHandle;

    fn convert(&self, item: &BusItemHandle) -> Vec<RalObserved> {
        let item = item.borrow();
        let direction = if item.write {
            Direction::Write
        } else {
            Direction::Read
        };
        vec![RalObserved::new(
            u64::from(item.addr) * 2,
            &item.data,
            2,
            direction,
            Status::Ok,
        )]
    }
}
