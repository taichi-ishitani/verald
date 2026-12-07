//! The environment: the bus's agent, a scoreboard holding a model of the
//! registers, and the register model with the VIP's subscriber predicting
//! it.

use std::rc::Rc;

use regblock_vip::agent::*;
use regblock_vip::ral::BusRalSubscriber;
use verald::prelude::*;

use crate::ral::RegModel;

/// Checks every read against a model of the registers, which the writes
/// keep up to date.
#[component(scoreboard)]
pub struct RegScoreboard {
    model: [u16; 8],
    reads: usize,
    writes: usize,
    mismatches: Vec<String>,
}

#[component(scoreboard, passive)]
impl Component for RegScoreboard {
    type Context = ();

    fn build(_scope: &Scope, (): ()) -> Result<Self, TestError> {
        Ok(RegScoreboard {
            model: [0; 8],
            reads: 0,
            writes: 0,
            mismatches: Vec::new(),
        })
    }

    fn check(&mut self, check_context: &mut CheckContext) {
        for mismatch in &self.mismatches {
            check_context.error(mismatch);
        }
        if self.reads == 0 {
            check_context.error("no read was checked");
        }
    }

    fn report(&self, report_context: &ReportContext) {
        report_context.info(format!(
            "{} writes, {} reads checked, {} mismatches",
            self.writes,
            self.reads,
            self.mismatches.len()
        ));
    }
}

impl Subscriber<BusItemHandle> for RegScoreboard {
    type Id = ();

    fn write(&mut self, (): (), item: &BusItemHandle, _run_context: &mut RunContext) {
        let item = item.borrow();
        let reg = &mut self.model[usize::from(item.addr)];
        if item.write {
            *reg = item.data;
            self.writes += 1;
        } else {
            self.reads += 1;
            if item.data != *reg {
                self.mismatches.push(format!(
                    "read {}: expected {:#06x}, got {:#06x}",
                    item.addr, *reg, item.data
                ));
            }
        }
    }
}

/// The bus's agent, the scoreboard, and the register model with the
/// subscriber predicting it from the monitor (checking reads too).
#[component(env)]
pub struct RegEnv {
    pub bus: Instance<BusAgent>,
    pub scoreboard: Instance<RegScoreboard>,
    pub model: Rc<RegModel>,
    pub ral: Instance<BusRalSubscriber<RegModel>>,
}

#[component(env, passive)]
impl Component for RegEnv {
    type Context = BusContext;

    fn build(scope: &Scope, context: BusContext) -> Result<Self, TestError> {
        let bus = scope.create_instance::<BusAgent>("bus", context.clone())?;
        let scoreboard = scope.create_instance::<RegScoreboard>("scoreboard", ())?;
        bus.analysis_port().connect(&scoreboard, ());
        let model = Rc::new(RegModel::new(0, Prediction::Explicit, ReadCheck::On)?);
        let ral = scope.create_instance::<BusRalSubscriber<RegModel>>("ral", context)?;
        ral.connect_model(&model)?;
        bus.analysis_port().connect(&ral, ());
        Ok(RegEnv {
            bus,
            scoreboard,
            model,
            ral,
        })
    }
}
