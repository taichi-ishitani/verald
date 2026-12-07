//! The errors of an access, of building a model, and of binding references.

use std::fmt;

use verald_tb_runtime::TestError;

use crate::access::Direction;

/// An access's error: an error response from the bus, or a fatal error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RalError {
    /// An error response (APB's PSLVERR, AXI's SLVERR / DECERR) to the
    /// access of the register at `addr`.
    Bus { addr: u64, direction: Direction },
    /// The front door's error, or the model's (an explicitly predicted model
    /// with no subscriber, ..).
    Fatal(TestError),
}

impl fmt::Display for RalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RalError::Bus { addr, direction } => {
                write!(f, "an error response to the {direction} of {addr:#x}")
            }
            RalError::Fatal(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for RalError {}

impl From<RalError> for TestError {
    fn from(error: RalError) -> Self {
        match error {
            RalError::Fatal(error) => error,
            other => TestError::new(other.to_string()),
        }
    }
}

impl From<TestError> for RalError {
    fn from(error: TestError) -> Self {
        RalError::Fatal(error)
    }
}

/// A reference a field or register type cannot take, from its `set_refs`:
/// their number, their values' number, a referred array's shape, a field
/// too wide for the type it is read as. The model's build adds where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefError {
    message: String,
}

impl RefError {
    pub fn new(message: impl Into<String>) -> Self {
        RefError {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    /// `Ok` if there are `n` references.
    pub fn expect_count<T>(refs: &[T], n: usize) -> Result<(), RefError> {
        if refs.len() == n {
            Ok(())
        } else {
            Err(RefError::new(format!(
                "takes {n} reference{}, given {}",
                if n == 1 { "" } else { "s" },
                refs.len()
            )))
        }
    }

    /// `Ok` if a reference has `n` values after its path.
    pub fn expect_values(values: &[u128], n: usize) -> Result<(), RefError> {
        if values.len() == n {
            Ok(())
        } else {
            Err(RefError::new(format!(
                "a reference takes {n} value{}, given {}",
                if n == 1 { "" } else { "s" },
                values.len()
            )))
        }
    }
}

impl fmt::Display for RefError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RefError {}

/// A model that cannot be built: overlapping addresses, reset values of
/// the wrong number, references a type cannot take, ..
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildError {
    message: String,
}

impl BuildError {
    pub fn new(message: impl Into<String>) -> Self {
        BuildError {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BuildError {}

impl From<BuildError> for TestError {
    fn from(error: BuildError) -> Self {
        TestError::new(format!("building the register model: {error}"))
    }
}
