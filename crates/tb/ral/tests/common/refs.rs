//! A model with references: a field type taking one (RgGen's RWE), fields
//! referring to fields of the block, from a register and from a register
//! file, and two indirect registers sharing an address.

use std::marker::PhantomData;

use verald_tb_ral::field_types::*;
use verald_tb_ral::*;

/// RgGen's RWE: writable while its mode field is 1. An arrayed one takes
/// the mode of its own index from an arrayed reference.
pub struct Rwe<V> {
    base: FieldBase,
    mode: BoundRef<bool>,
    _value: PhantomData<V>,
}

impl<V: RalValue> FieldType for Rwe<V> {
    type Value = V;
    type State = ();

    fn new(base: FieldBase) -> Self {
        Rwe {
            base,
            mode: BoundRef::new(),
            _value: PhantomData,
        }
    }

    fn base(&self) -> &FieldBase {
        &self.base
    }

    fn set_refs(&self, refs: &[RefArg]) -> Result<(), RefError> {
        RefError::expect_count(refs, 1)?;
        let r = &refs[0].field;
        let mode = match self.base.index() {
            Some(i) if r.is_array() => r.at(&[i])?,
            _ => r.clone(),
        };
        self.mode.set(mode)
    }

    fn writable(&self, context: &FieldContext<()>) -> bool {
        context.rights.writable() && self.mode.get().get()
    }
}

/// 0x00: the modes, the index and the select of the registers below.
#[reg(width = 32)]
pub struct Ctrl {
    #[field(lsb = 0, width = 1)]
    pub mode: Rw,
    #[field(lsb = 4, width = 1, array = [2])]
    pub modes: Rw,
    #[field(lsb = 8, width = 4)]
    pub index: Rw,
    #[field(lsb = 16, width = 2)]
    pub select: Rw,
}

/// 0x04: `a` by `ctrl.mode`, `b[i]` by `ctrl.modes[i]`.
#[reg(width = 16, block = RefBlock)]
pub struct Guarded {
    #[field(lsb = 0, width = 4, ref(ctrl.mode))]
    pub a: Rwe,
    #[field(lsb = 8, width = 4, array = [2], ref(ctrl.modes[..]))]
    pub b: Rwe,
}

#[reg(width = 8, block = RefBlock)]
pub struct InFile {
    #[field(lsb = 0, width = 8, ref(ctrl.modes[1]))]
    pub value: Rwe,
}

#[regfile(block = RefBlock)]
pub struct File {
    #[addrmap(0x0)]
    pub in_file: InFile,
}

/// 0x10, while `ctrl.select` is 1: `table[ctrl.index]`.
#[reg(width = 16, kind = indirect, array = [3], block = RefBlock,
      ref(ctrl.index), ref(ctrl.select, 1))]
pub struct Table {
    #[field(lsb = 0, width = 16)]
    pub value: Rw,
}

/// 0x10, while `ctrl.select` is 2.
#[reg(width = 16, kind = indirect, block = RefBlock, ref(ctrl.select, 2))]
pub struct Extra {
    #[field(lsb = 0, width = 16)]
    pub value: Rw,
}

#[block]
pub struct RefBlock {
    #[addrmap(0x00)]
    pub ctrl: Ctrl,
    #[addrmap(0x04)]
    pub guarded: Guarded,
    #[addrmap(0x08, step = 4, array = [2])]
    pub file: File,
    #[addrmap(0x10)]
    pub table: Table,
    #[addrmap(0x10)]
    pub extra: Extra,
}
