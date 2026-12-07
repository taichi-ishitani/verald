//! Binding references: each node of a block given the block its paths
//! start from, at the end of the block's build.

use crate::error::{BuildError, RefError};
use crate::field::AnyFieldRef;
use crate::model::NullBlock;
use crate::reg::{Reg, Register};

/// A node binding its references (its own, its members') given `top`, the
/// block its paths start from. A node with none binds nothing whatever
/// the block; one with references, only for its block (`block = ..`), so
/// placing it in another does not compile.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` is placed outside `{B}`: its references start from the block its \
               `block = ..` names"
)]
pub trait Bind<B: ?Sized> {
    fn __bind(&self, top: &B) -> Result<(), BuildError>;
}

/// A register's binding: its fields' references and its register type's,
/// as the macro generates it.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` is placed outside `{B}`: its references start from the block its \
               `block = ..` names"
)]
pub trait RegBind<B: ?Sized>: Reg {
    fn __bind(&self, kind: &Self::Kind, top: &B) -> Result<(), BuildError>;
}

/// A node with no references, its members' included: a register file
/// without `block = ..` takes only these.
#[doc(hidden)]
#[diagnostic::on_unimplemented(
    message = "`{Self}` has references: the register file holding it names its block \
               (`#[regfile(block = ..)]`)"
)]
pub trait RefFree {}

/// Checks that `T` has no references.
#[doc(hidden)]
pub const fn ref_free<T: RefFree>() {}

impl<B: ?Sized, R: RegBind<B>> Bind<B> for Register<R> {
    fn __bind(&self, top: &B) -> Result<(), BuildError> {
        R::__bind(self, self.kind(), top)
    }
}

impl<B: ?Sized, T: Bind<B>, const N: usize> Bind<B> for [T; N] {
    fn __bind(&self, top: &B) -> Result<(), BuildError> {
        self.iter().try_for_each(|element| element.__bind(top))
    }
}

impl<B: ?Sized> Bind<B> for NullBlock {
    fn __bind(&self, _: &B) -> Result<(), BuildError> {
        Ok(())
    }
}

impl<R: Reg + RefFree> RefFree for Register<R> {}
impl RefFree for NullBlock {}
impl<T: RefFree, const N: usize> RefFree for [T; N] {}

/// A reference's error, told where: the referring field or register and
/// the references as written.
#[doc(hidden)]
pub fn bind_error(referrer: &str, refs: &str, error: RefError) -> BuildError {
    BuildError::new(format!("`{referrer}`: {refs}: {error}"))
}

/// The references of a path's `[..]`: an array of `elements`, each a field
/// or an array of the same dimensions.
#[doc(hidden)]
pub fn stack(elements: Vec<AnyFieldRef>) -> AnyFieldRef {
    let inner: Vec<usize> = elements.first().map_or(Vec::new(), |e| e.dims().to_vec());
    let mut dims = vec![elements.len()];
    dims.extend_from_slice(&inner);
    let flat = elements
        .into_iter()
        .flat_map(|e| e.into_elements())
        .collect();
    AnyFieldRef::array(dims, flat)
}
