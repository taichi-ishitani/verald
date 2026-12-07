//! The UVM-like methodology of verald: components and their tree, the
//! phases, tests and their specs, and the runner, on the runtime.

#![allow(async_fn_in_trait)]

mod agent;
mod component;
mod context;
mod item;
mod report;
mod resets;
mod seeds;
mod sequence;
mod sequencer;
mod test;
mod tlm;

pub use agent::{
    AgentConfig, DriverPort, MonitorPort, ReactiveSequence, ReactiveSequencer, RequestPort,
};
pub use component::{
    CheckContext, Component, Instance, Kind, OptInstance, ReportContext, ResetContext, RunContext,
    Scope,
};
pub use context::{HasContext, InstanceContext, IntoContext, Knob};
pub use item::{IntoHandle, ItemEvent, ItemHandle, Transfer};
pub use report::Severity;
pub use sequence::{HasBase, Sequence, SequenceCore};
pub use sequencer::{
    ArbRequest, Arbiter, DefaultSequence, FifoArbiter, ResponseDropped, SeqItemPort, Sequencer,
    SequencerHandle,
};
pub use test::{BundledSpecs, FromSetting, Methodology, Scenario, SetupContext, Spec, Test};
pub use tlm::{AnalysisExport, AnalysisFifo, AnalysisPort, ItemWaiter, Subscriber};
pub use verald_random::SeedSource;
pub use verald_tb_macros::{
    ItemEvent, component, register_test, sequence, sequence_item, testcase,
};

/// Bundles specs, applied in the order given: `bundled_specs![SlowWrites,
/// InjectErrors]` is `BundledSpecs::new().with(SlowWrites).with(InjectErrors)`.
#[macro_export]
macro_rules! bundled_specs {
    ($($spec:expr),* $(,)?) => {
        $crate::BundledSpecs::new()$(.with($spec))*
    };
}

/// The names a testbench usually needs.
pub mod prelude {
    pub use crate::{
        AgentConfig, AnalysisExport, AnalysisFifo, AnalysisPort, BundledSpecs, CheckContext,
        Component, DefaultSequence, DriverPort, HasBase, HasContext, Instance, InstanceContext,
        IntoContext, IntoHandle, ItemEvent, ItemHandle, ItemWaiter, Kind, Knob, Methodology,
        MonitorPort, OptInstance, ReactiveSequence, ReactiveSequencer, ReportContext, RequestPort,
        ResetContext, ResponseDropped, RunContext, Scenario, Scope, SeqItemPort, Sequence,
        SequenceCore, Sequencer, SequencerHandle, SetupContext, Spec, Subscriber, Test, Transfer,
        bundled_specs, component, register_test, sequence, sequence_item, testcase,
    };
}

#[doc(hidden)]
pub mod __private {
    pub use crate::agent::AgentContext;
    pub use crate::component::TaskFuture;
    pub use crate::context::{ContextParts, DeclaredKind};
    pub use crate::report::message as report;
    pub use crate::sequence::SequenceFields;
    pub use crate::sequencer::{SequencerCore, attach_sequencer};
    pub use crate::test::{Registrable, SpecTarget, TestEntry, start_test};
    pub use inventory;
    pub use verald_tb_runtime::TestError;
}
