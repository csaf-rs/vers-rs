//! Error types for the vers-rs library.
//!
//! This module contains the error types used throughout the library.
//! The main error type is `VersError`, which represents all possible
//! errors that can occur when working with version range specifiers.
//! Range parsing and validation report one or more of them as `VersErrors`.

use std::fmt::{self, Display, Formatter};

#[cfg(feature = "wasm")]
use {
    js_sys::{Array, Error as JsError, Reflect},
    tsify::Tsify,
    wasm_bindgen::JsValue,
};

/// Errors that can occur when working with version range specifiers.
///
/// This enum represents all the possible errors that can occur when parsing,
/// validating, or using version range specifiers.
#[derive(thiserror::Error, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "wasm", derive(Tsify))]
pub enum VersError {
    /// Invalid characters were found somewhere in the string
    #[error("Invalid characters in version range specifier: {0}")]
    InvalidCharacters(String),

    /// vers is the only allowed scheme
    #[error("Invalid URI scheme, expected 'vers'")]
    InvalidScheme,

    /// The string has no versioning scheme.
    #[error("Missing versioning scheme")]
    MissingVersioningScheme,

    /// The string has no constraints.
    #[error("Empty version constraints")]
    EmptyConstraints,

    /// There are invalid constraints.
    #[error("Invalid version constraint: {0}")]
    InvalidConstraint(String),

    /// Duplicate versions were found.
    #[error("Duplicate versions found: {0}")]
    DuplicateVersions(String),

    /// Represents all errors not specified otherwise
    #[error("Invalid version range: {0}")]
    InvalidRange(String),

    /// Different versioning schemes cannot be compared with each other.
    #[error("Incompatible versioning schemes: {0} and {1}")]
    IncompatibleVersioningSchemes(String, String),

    /// The versioning scheme is not one of the schemes defined by the VERS specification (see [`crate::VersioningScheme`]).
    #[error("Unknown versioning scheme: {0}")]
    UnknownVersioningScheme(String),

    /// The versioning scheme is defined by VERS but not (yet) implemented by this library.
    #[error("Unsupported versioning scheme: {0}")]
    UnsupportedVersioningScheme(String),

    /// The versioning scheme supports VERS ranges but has no native range parser.
    #[error("Native range parsing is not supported for versioning scheme: {0}")]
    NativeParsingUnsupported(String),

    /// A version is missing in a constraint
    #[error("Missing version in constraint")]
    MissingVersionInConstraint,

    /// The given string cannot be parsed for this version scheme.
    #[error("Invalid version format for scheme {0}: {1}, error was: {2}")]
    InvalidVersionFormat(String, String, String),

    /// Versions are not ordered canonically.
    #[error("Versions must be canonically ordered, but {0} is not less than {1}")]
    UnorderedVersions(String, String),

    /// An unencoded operator was found in the string.
    #[error("Version contains an unencoded operator: {0}")]
    UnencodedOperator(String),

    /// Multiple asterisks were found in the string.
    #[error("Multiple asterisks in version range specifier: {0}")]
    MultipleAsterisks(String),

    /// An unallowed operator sequence was found in the string.
    #[error("Unallowed consecutive operator sequence found in version range specifier: {0}")]
    ConsecutiveOperators(String),

    /// A value could not be (de)serialized across the wasm ABI boundary.
    #[cfg(feature = "wasm")]
    #[error("WASM (de)serialization error: {0}")]
    Serialization(String),
}

/// A non-empty, ordered collection of [`VersError`] values.
///
/// The only constructor is `From<VersError>`, which creates one entry, and no
/// method removes entries, so the collection always holds at least one error.
#[derive(Debug, PartialEq, Eq)]
pub struct VersErrors(Vec<VersError>);

impl VersErrors {
    /// Build a collection from `errors`, or `None` when `errors` is empty.
    pub(crate) fn from_vec(errors: Vec<VersError>) -> Option<Self> {
        (!errors.is_empty()).then_some(Self(errors))
    }

    /// Append an error after the entries already in the collection.
    pub fn push(&mut self, error: VersError) {
        self.0.push(error);
    }

    /// Iterate over the entries in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = &VersError> {
        self.0.iter()
    }
}

impl From<VersError> for VersErrors {
    fn from(error: VersError) -> Self {
        Self(vec![error])
    }
}

/// Displays each entry on its own line, in order. A collection with one entry
/// displays exactly like that error.
impl Display for VersErrors {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        for (index, error) in self.iter().enumerate() {
            if index > 0 {
                writeln!(f)?;
            }
            write!(f, "{error}")?;
        }
        Ok(())
    }
}

impl std::error::Error for VersErrors {}

#[cfg(test)]
impl VersErrors {
    /// Unwrap a collection that must hold exactly one error.
    pub(crate) fn into_sole_error(mut self) -> VersError {
        assert_eq!(self.0.len(), 1, "expected exactly one error");
        self.0.remove(0)
    }

    /// The error reported first, which is the only one for a singleton.
    pub(crate) fn first_error(&self) -> &VersError {
        self.0.first().expect("VersErrors is never empty")
    }
}

/// Asserts that `$result` is an `Err` holding at least one error that matches
/// `$pattern`, with an optional `if` guard.
#[cfg(test)]
macro_rules! assert_contains_error {
    ($result:expr, $pattern:pat $(if $guard:expr)?) => {
        match &$result {
            Err(errors) => assert!(
                errors
                    .iter()
                    .any(|error| matches!(error, $pattern $(if $guard)?)),
                "no matching error in:\n{errors}"
            ),
            Ok(_) => panic!("expected an error, got Ok"),
        }
    };
}
#[cfg(test)]
pub(crate) use assert_contains_error;

/// Convert VersError into a JS exception value when targeting wasm.
#[cfg(feature = "wasm")]
impl From<VersError> for JsValue {
    fn from(e: VersError) -> JsValue {
        JsValue::from(JsError::new(&e.to_string()))
    }
}

/// Convert VersErrors into a JS exception value when targeting wasm. The
/// `message` is the combined display text, and `errors` holds one `Error` per
/// entry, in order, mirroring `AggregateError`.
#[cfg(feature = "wasm")]
impl From<VersErrors> for JsValue {
    fn from(e: VersErrors) -> JsValue {
        let exception = JsValue::from(JsError::new(&e.to_string()));
        let errors = Array::new();
        for error in e.iter() {
            errors.push(&JsValue::from(JsError::new(&error.to_string())));
        }
        // `exception` is a freshly created object, so setting a property on it cannot fail.
        let _ = Reflect::set(&exception, &JsValue::from_str("errors"), &errors);
        exception
    }
}

/// Convert a `tsify` (de)serialization error into a `VersError` when a value
/// fails to cross the wasm ABI boundary via [`tsify::Ts`].
#[cfg(feature = "wasm")]
impl From<tsify::Error> for VersError {
    fn from(e: tsify::Error) -> Self {
        VersError::Serialization(e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vers_error_round_trips_through_json() {
        let original = VersError::InvalidVersionFormat(
            "deb".to_string(),
            "<<1.0.0!".to_string(),
            "unexpected character '!'".to_string(),
        );

        // Serialisation works fine, as Serialize has no lifetime constraints
        let json: String = serde_json::to_string(&original).unwrap();
        assert_eq!(
            json,
            r#"{"InvalidVersionFormat":["deb","<<1.0.0!","unexpected character '!'"]}"#
        );

        // Deserialisation from a runtime String successfully compiles and roundtrips
        let roundtripped: VersError = serde_json::from_str(&json).unwrap();
        assert_eq!(roundtripped, original);
    }

    #[test]
    fn vers_errors_holds_multiple_errors_in_insertion_order() {
        let mut errors = VersErrors::from(VersError::InvalidScheme);
        errors.push(VersError::EmptyConstraints);
        errors.push(VersError::MissingVersionInConstraint);

        let collected: Vec<&VersError> = errors.iter().collect();
        assert_eq!(
            collected,
            vec![
                &VersError::InvalidScheme,
                &VersError::EmptyConstraints,
                &VersError::MissingVersionInConstraint,
            ]
        );
    }

    #[test]
    fn vers_errors_singleton_preserves_original_display_text() {
        let errors = VersErrors::from(VersError::InvalidConstraint("<<1.0!".to_string()));

        assert_eq!(errors.to_string(), "Invalid version constraint: <<1.0!");
        assert_eq!(errors.iter().count(), 1);
    }

    #[test]
    fn vers_errors_multiple_entries_display_each_error_in_order() {
        let mut errors = VersErrors::from(VersError::InvalidScheme);
        errors.push(VersError::EmptyConstraints);

        assert_eq!(
            errors.to_string(),
            "Invalid URI scheme, expected 'vers'\nEmpty version constraints"
        );
    }
}
