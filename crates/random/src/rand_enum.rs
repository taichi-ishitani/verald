//! `impl_rand_enum!`: an enum `import!` generates made a random variable
//! of `verald::random`, through what the component SDK gives it.

/// Implements `verald::random`'s `RandValue` for enums implementing the
/// component SDK's `Enum`, those `import!` generates, so that they can be
/// `#[rand]` fields and constants in constraints:
///
/// ```ignore
/// veryl_component::import!(axi_pkg);
/// verald::random::impl_rand_enum!(axi_pkg::AxiBurstSize, axi_pkg::AxiResponse);
/// ```
///
/// The width is `FixedWidth::WIDTH`, the values and the conversions those
/// of `Enum::VARIANTS`. It is called in the crate defining the types
/// (Rust's orphan rule). An enum defined in Rust derives `RandEnum`
/// instead. With the feature `veryl`.
#[macro_export]
macro_rules! impl_rand_enum {
    ($($ty:ty),+ $(,)?) => {$(
        impl $crate::__rand::RandValue for $ty {
            const TY: ::core::option::Option<$crate::__rand::Ty> = ::core::option::Option::Some(
                $crate::__rand::Ty::unsigned(<$ty as $crate::__rand::FixedWidth>::WIDTH),
            );

            fn domain() -> ::core::option::Option<::std::vec::Vec<$crate::__rand::BigInt>> {
                ::core::option::Option::Some($crate::__rand::domain::<$ty>())
            }

            fn to_bigint(&self) -> $crate::__rand::BigInt {
                $crate::__rand::to_bigint(self)
            }

            fn from_bigint(v: &$crate::__rand::BigInt) -> Self {
                $crate::__rand::from_bigint(v)
            }
        }
    )+};
}

#[doc(hidden)]
pub mod __rand {
    pub use crate::value::{RandValue, Ty};
    pub use num_bigint::BigInt;
    pub use veryl_component::{Enum, FixedWidth};

    /// The values `T` takes.
    pub fn domain<T: Enum>() -> Vec<BigInt> {
        T::VARIANTS.iter().map(|(_, v)| BigInt::from(*v)).collect()
    }

    pub fn to_bigint<T: Enum + PartialEq>(x: &T) -> BigInt {
        let (_, v) = T::VARIANTS
            .iter()
            .find(|(variant, _)| variant == x)
            .expect("a variant of the enum");
        BigInt::from(*v)
    }

    pub fn from_bigint<T: Enum>(v: &BigInt) -> T {
        let v = u128::try_from(v).expect("a solved value within the width");
        T::VARIANTS
            .iter()
            .find(|(_, value)| *value == v)
            .map(|(variant, _)| *variant)
            .expect("a solved value of the enum")
    }
}
