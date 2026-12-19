//! Nonnegative domain integers, independent of local collection sizes.

use std::{fmt, str::FromStr, sync::LazyLock};

use crate::python::MAX_INT_DIGITS;

use num_bigint::BigUint;
use serde::{Serialize, Serializer};
use serde_json::{Number, Value};

#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Magnitude(BigUint);

impl Magnitude {
    pub(crate) fn from_ascii(digits: &str) -> Option<Self> {
        Self::from_radix(digits, 10)
    }

    pub(crate) fn from_radix(digits: &str, radix: u32) -> Option<Self> {
        BigUint::parse_bytes(digits.as_bytes(), radix).map(Self)
    }

    pub(crate) fn from_json(value: &Value) -> Option<Self> {
        let text = value.as_number()?.as_str();
        // JSON's negative zero is an integer zero, unlike -0.0 or -0e0.
        let digits = if text == "-0" { "0" } else { text };
        if digits.len() > MAX_INT_DIGITS || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Self::from_ascii(digits)
    }

    pub fn is_zero(&self) -> bool {
        self.0 == BigUint::ZERO
    }

    /// Can the reference convert this integer to decimal text? A radix input
    /// need not meet that bound until a Python projection actually prints it.
    pub(crate) fn fits_python_decimal(&self) -> bool {
        static LIMIT: LazyLock<BigUint> =
            LazyLock::new(|| BigUint::from(10u8).pow(MAX_INT_DIGITS as u32));
        self.0 < *LIMIT
    }

    /// A display cap can only select rows that actually exist.
    #[cfg(feature = "terminal")]
    pub(crate) fn capped_len(&self, available: usize) -> usize {
        let bound = BigUint::from(available);
        usize::try_from((&self.0).min(&bound)).expect("bounded by available rows")
    }

    pub(crate) fn as_biguint(&self) -> &BigUint {
        &self.0
    }
}

impl From<u64> for Magnitude {
    fn from(value: u64) -> Self {
        Self(value.into())
    }
}

impl fmt::Display for Magnitude {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Serialize for Magnitude {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Number::from_str(&self.to_string())
            .map_err(serde::ser::Error::custom)?
            .serialize(serializer)
    }
}
