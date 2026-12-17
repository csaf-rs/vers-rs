//! Error types for the vers-rs library.
//!
//! This module contains the error types used throughout the library.
//! The main error type is `VersError`, which represents all possible
//! errors that can occur when working with version range specifiers.

#[cfg(feature = "wasm")]
use {js_sys::Error as JsError, tsify::Tsify, wasm_bindgen::JsValue};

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

/// Convert VersError into a JS exception value when targeting wasm.
#[cfg(feature = "wasm")]
impl From<VersError> for JsValue {
    fn from(e: VersError) -> JsValue {
        JsValue::from(JsError::new(&e.to_string()))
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
}
