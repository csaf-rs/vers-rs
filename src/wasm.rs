//! WASM ABI boundary for the `vers-rs` crate.
//!
//! This module exposes the crate's public API to JavaScript/TypeScript
//! consumers via `wasm-bindgen`. Values that implement [`tsify::Tsify`] are
//! wrapped in [`tsify::Ts`] rather than being passed across the ABI directly,
//! since `#[tsify(into_wasm_abi, from_wasm_abi)]` can leak memory when
//! (de)serialization fails, whereas `Ts<T>` handles that failure gracefully.

use crate::range::VersionRange;
use crate::range::dynamic::DynamicVersionRange;
use crate::{VersError, VersErrors};
use serde::Serialize;
use tsify::Ts;
use tsify::Tsify;
use wasm_bindgen::prelude::*;

/// Parse a version range specifier string into a `DynamicVersionRange`.
///
/// This function automatically detects the versioning scheme and constructs
/// the appropriate typed version range.
///
/// # Arguments
///
/// * `s` - The version range specifier string to parse
///
/// # Returns
///
/// A `Result` containing either the parsed `DynamicVersionRange`, wrapped for
/// the wasm ABI, or an error.
#[wasm_bindgen]
pub fn parse(s: &str) -> Result<Ts<DynamicVersionRange>, VersErrors> {
    let range: DynamicVersionRange = s.parse()?;
    Ok(range.into_ts().map_err(VersError::from)?)
}

/// Check if a version string is contained within a dynamic version range.
///
/// This function checks if a version string satisfies the constraints defined
/// in a dynamic version range, automatically handling version parsing.
///
/// # Arguments
///
/// * `range` - The dynamic version range to check against
/// * `version_str` - The version string to check
///
/// # Returns
///
/// A `Result` containing a boolean indicating whether the version is in the range
#[wasm_bindgen]
pub fn contains(range: Ts<DynamicVersionRange>, version_str: String) -> Result<bool, VersError> {
    let range = range.to_rust()?;
    range.contains(version_str)
}

/// Parse a native range string for the given versioning scheme into a `DynamicVersionRange`.
///
/// This function accepts a scheme name and a native range string directly, without
/// requiring the `vers:scheme/` prefix. Only schemes with a native range syntax are
/// accepted (`cargo` and `deb`). Other schemes supported for VERS ranges return
/// [`VersError::NativeParsingUnsupported`]; use `parse` with the `vers:scheme/` form
/// instead.
///
/// # Arguments
///
/// * `scheme` - The versioning scheme name (`"deb"` or `"cargo"`)
/// * `raw` - The native range string (e.g. `"<<1.0"`, `">=1.2, <2.0.0"`)
///
/// # Returns
///
/// A `Result` containing the parsed `DynamicVersionRange`, wrapped for the
/// wasm ABI, or an error.
#[wasm_bindgen]
pub fn parse_native(scheme: &str, raw: &str) -> Result<Ts<DynamicVersionRange>, VersErrors> {
    let range = DynamicVersionRange::parse_native(scheme, raw)?;
    Ok(range.into_ts().map_err(VersError::from)?)
}
#[derive(Debug, Clone, Serialize, Tsify)]
pub struct SupportedSchemes(pub Vec<String>);

/// Names of all schemes this crate can parse.
#[wasm_bindgen]
pub fn supported_schemes() -> Result<Ts<SupportedSchemes>, VersError> {
    let schemes = SupportedSchemes(
        crate::supported_schemes()
            .into_iter()
            .map(str::to_owned)
            .collect(),
    );
    Ok(schemes.into_ts()?)
}

#[cfg(all(test, target_arch = "wasm32"))]
mod tests {

    use super::*;
    use wasm_bindgen_test::*;

    #[wasm_bindgen_test]
    fn parse_valid_vers_string_returns_expected_result() {
        let s = "vers:semver/>=1.0.0";
        let parse_result = parse(s);
        let ts_type = parse_result.expect("Found an error when parsing a valid vers string");
        let dynamic_range = ts_type.to_rust().expect("Could not extract rust type");
        assert_eq!(dynamic_range.versioning_scheme(), "semver");
        assert_eq!(dynamic_range.constraints().len(), 1);
    }

    #[wasm_bindgen_test]
    fn parse_invalid_vers_string_returns_error() {
        let s = "vers:semver/invalid";
        let parse_result = parse(s);
        assert!(parse_result.is_err());
    }

    #[wasm_bindgen_test]
    fn parse_native_valid_range_returns_expected_result() {
        let scheme = "deb";
        let raw = "<<1.0";
        let parse_result = parse_native(scheme, raw);
        let ts_type = parse_result.expect("Found an error when parsing a valid native range");
        let dynamic_range = ts_type.to_rust().expect("Could not extract rust type");
        assert_eq!(dynamic_range.versioning_scheme(), "deb");
        assert_eq!(dynamic_range.constraints().len(), 1);
    }

    #[wasm_bindgen_test]
    fn parse_native_invalid_range_returns_error() {
        let scheme = "cargo";
        let raw = "invalid";
        let parse_result = parse_native(scheme, raw);
        assert!(matches!(
            parse_result,
            Err(ref e) if matches!(e.first_error(), VersError::InvalidVersionFormat(_, _, _))
        ));
    }

    #[wasm_bindgen_test]
    fn parse_native_unsupported_scheme_returns_error() {
        let parse_result = parse_native("npm", ">=1.0.0|<2.0.0");
        assert!(matches!(
            parse_result,
            Err(ref e) if matches!(e.first_error(), VersError::NativeParsingUnsupported(_))
        ));
    }

    #[wasm_bindgen_test]
    fn contains_version_in_range_returns_true() {
        let range_str = "vers:semver/>=1.0.0";
        let version_str = "1.2.3";
        let range = parse(range_str).expect("Failed to parse range");
        let result = contains(range, version_str.to_string());
        assert!(result.expect("Failed to check if version is in range"));
    }

    #[wasm_bindgen_test]
    fn parse_error_exception_exposes_single_message_and_errors() {
        let error = parse("vers:semver/invalid").err().expect("should fail");
        let expected = error.to_string();
        let exception: JsValue = error.into();

        let message = js_sys::Reflect::get(&exception, &JsValue::from_str("message")).unwrap();
        assert_eq!(message.as_string().unwrap(), expected);

        let errors = js_sys::Reflect::get(&exception, &JsValue::from_str("errors")).unwrap();
        let errors = js_sys::Array::from(&errors);
        assert_eq!(errors.length(), 1);
        let first = js_sys::Reflect::get(&errors.get(0), &JsValue::from_str("message")).unwrap();
        assert_eq!(first.as_string().unwrap(), expected);
    }

    #[wasm_bindgen_test]
    fn parse_error_exception_lists_every_entry_in_order() {
        let error = parse("vers:not-a-scheme/>|=1.2.3|1%ZZ")
            .err()
            .expect("should fail");
        let exception: JsValue = error.into();

        let errors = js_sys::Reflect::get(&exception, &JsValue::from_str("errors")).unwrap();
        let errors = js_sys::Array::from(&errors);
        assert_eq!(errors.length(), 4);

        let messages: Vec<String> = (0..errors.length())
            .map(|i| {
                js_sys::Reflect::get(&errors.get(i), &JsValue::from_str("message"))
                    .unwrap()
                    .as_string()
                    .unwrap()
            })
            .collect();
        assert_eq!(
            messages,
            vec![
                VersError::UnknownVersioningScheme("not-a-scheme".to_string()).to_string(),
                VersError::MissingVersionInConstraint.to_string(),
                VersError::InvalidConstraint(
                    "Explicit equality operator is not allowed; use a bare version without a leading '=': =1.2.3"
                        .to_string(),
                )
                .to_string(),
                VersError::InvalidConstraint("Invalid URL encoding: 1%ZZ".to_string()).to_string(),
            ]
        );
    }

    #[wasm_bindgen_test]
    fn contains_with_malformed_input_returns_serialization_error() {
        let invalid_ts = Ts::<DynamicVersionRange>::new_unchecked(JsValue::from_str("invalid"));
        let version_str = "1.2.3";
        let result = contains(invalid_ts, version_str.to_string());
        assert!(result.is_err());
        assert!(matches!(result, Err(VersError::Serialization(_))))
    }
}
