// Module declarations
pub mod constraint;
pub mod enums;
pub mod range;
pub mod schemes;
pub mod util;

pub use constraint::VersionConstraint;
pub use constraint::{NativeVersionConverter, VersionScheme};
pub use enums::comparator::Comparator;
pub use enums::error::{VersError, VersErrors};
pub use enums::schemes::VersioningScheme;
pub use range::VersionRange;
pub use range::dynamic::DynamicVersionRange;
pub use range::vers::VersVersionRange;

#[cfg(feature = "wasm")]
pub mod wasm;

/// Check if a string is a known versioning scheme (VERS **type**) as defined
/// by the [VERS specification](https://github.com/package-url/vers-spec).
///
/// The comparison is case-sensitive, matching the canonical scheme names
/// represented by [`VersioningScheme`].
///
/// This is independent of implementation status: a registered type may be
/// unsupported, and a supported type may be unregistered.
///
/// # Examples
///
/// ```
/// use vers_rs::is_registered_scheme;
///
/// assert!(is_registered_scheme("npm"));
/// assert!(is_registered_scheme("pypi"));
/// assert!(!is_registered_scheme("semver"));
/// assert!(!is_registered_scheme("not-a-scheme"));
/// ```
pub fn is_registered_scheme(scheme: &str) -> bool {
    scheme
        .parse::<VersioningScheme>()
        .is_ok_and(VersioningScheme::is_registered)
}

/// Check if a string is a scheme this crate can parse.
///
/// # Examples
///
/// ```
/// use vers_rs::is_supported_scheme;
///
/// assert!(is_supported_scheme("semver"));
/// assert!(is_supported_scheme("npm"));
/// assert!(!is_supported_scheme("pypi"));
/// assert!(!is_supported_scheme("not-a-scheme"));
/// ```
pub fn is_supported_scheme(scheme: &str) -> bool {
    scheme
        .parse::<VersioningScheme>()
        .is_ok_and(VersioningScheme::is_supported)
}

/// Return the names of all schemes this crate can parse.
///
/// The names are the canonical scheme strings, in the order of
/// [`VersioningScheme::SUPPORTED`]. Use this instead of parsing a range and
/// inspecting the error.
///
/// # Examples
///
/// ```
/// use vers_rs::supported_schemes;
///
/// let schemes = supported_schemes();
/// assert!(schemes.contains(&"semver"));
/// assert!(schemes.contains(&"npm"));
/// assert!(!schemes.contains(&"pypi"));
/// ```
pub fn supported_schemes() -> Vec<&'static str> {
    VersioningScheme::SUPPORTED
        .iter()
        .map(|s| s.as_ref())
        .collect()
}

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
/// A `Result` containing either the parsed `DynamicVersionRange` or an error
///
/// # Examples
///
/// ```
/// use vers_rs::parse;
/// use vers_rs::range::VersionRange;
///
/// let range = parse("vers:npm/>=1.0.0|<2.0.0").unwrap();
/// assert_eq!(range.versioning_scheme(), "npm");
/// assert_eq!(range.constraints().len(), 2);
/// ```
pub fn parse(s: &str) -> Result<DynamicVersionRange, VersErrors> {
    s.parse()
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
///
/// # Examples
///
/// ```
/// use vers_rs::{parse, contains};
///
/// let range = parse("vers:npm/>=1.0.0|<2.0.0").unwrap();
/// assert!(contains(&range, "1.5.0".to_string()).unwrap());
/// assert!(!contains(&range, "2.0.0".to_string()).unwrap());
/// ```
pub fn contains(range: &DynamicVersionRange, version_str: String) -> Result<bool, VersError> {
    range.contains(version_str)
}

/// Determine if a parsed vers string only consists of a single version.
///
/// A vers string is a single version when it has exactly one constraint using
/// the implicit equality comparator (e.g. `vers:npm/1.2.3`). Strings using `*`,
/// `!=`, or any comparison operator (even just one, e.g. `vers:npm/>=1.0.0`)
/// are not single versions, since they match more than one version.
///
/// # Arguments
///
/// * `s` - The version range specifier string to parse and check
///
/// # Returns
///
/// A `Result` containing a boolean indicating whether the string is a single version
///
/// # Examples
///
/// ```
/// use vers_rs::is_single_version;
///
/// assert!(is_single_version("vers:npm/1.2.3").unwrap());
/// assert!(!is_single_version("vers:npm/>=1.0.0|<2.0.0").unwrap());
/// assert!(!is_single_version("vers:npm/>=1.0.0").unwrap());
/// ```
pub fn is_single_version(s: &str) -> Result<bool, VersErrors> {
    Ok(parse(s)?.is_single_version())
}

/// Retrieve the single version of a parsed vers string, if there is one.
///
/// Returns `Some` with the version string when the range has exactly one
/// constraint using the implicit equality comparator (e.g. `vers:npm/1.2.3`).
/// Returns `None` for ranges using `*`, `!=`, or any comparison operator (even
/// just one, e.g. `vers:npm/>=1.0.0`), since those match more than one version.
///
/// # Arguments
///
/// * `s` - The version range specifier string to parse and check
///
/// # Returns
///
/// A `Result` containing `Some(version)` if the string is a single version, or `None` otherwise
///
/// # Examples
///
/// ```
/// use vers_rs::single_version;
///
/// assert_eq!(single_version("vers:npm/1.2.3").unwrap(), Some("1.2.3".to_string()));
/// assert_eq!(single_version("vers:npm/>=1.0.0|<2.0.0").unwrap(), None);
/// assert_eq!(single_version("vers:npm/>=1.0.0").unwrap(), None);
/// ```
pub fn single_version(s: &str) -> Result<Option<String>, VersErrors> {
    let range = parse(s)?;
    Ok(range.single_version().cloned())
}

/// Parse a native range string for the given versioning scheme into a `DynamicVersionRange`.
///
/// This function accepts a scheme name and a native range string directly, without
/// requiring the `vers:scheme/` prefix. Only schemes with a native range syntax are
/// accepted (`cargo` and `deb`). Other schemes supported for VERS ranges return
/// [`VersError::NativeParsingUnsupported`]; use [`parse`] with the `vers:scheme/` form
/// instead.
///
/// # Arguments
///
/// * `scheme` - The versioning scheme name (`"deb"` or `"cargo"`)
/// * `raw` - The native range string (e.g. `"<<1.0"`, `">=1.2, <2.0.0"`)
///
/// # Returns
///
/// A `Result` containing the parsed `DynamicVersionRange` or an error.
///
/// # Examples
///
/// ```
/// use vers_rs::parse_native;
/// use vers_rs::range::VersionRange;
///
/// let range = parse_native("deb", "<<1.0").unwrap();
/// assert_eq!(range.versioning_scheme(), "deb");
/// assert!(range.contains("0.9".to_string()).unwrap());
/// ```
pub fn parse_native(scheme: &str, raw: &str) -> Result<DynamicVersionRange, VersErrors> {
    DynamicVersionRange::parse_native(scheme, raw)
}

#[cfg(test)]
mod supported_schemes_tests {
    use super::*;

    #[test]
    fn list_matches_is_supported_scheme() {
        let listed = supported_schemes();
        assert_eq!(listed.len(), VersioningScheme::SUPPORTED.len());
        for scheme in &listed {
            assert!(
                is_supported_scheme(scheme),
                "{scheme} listed but not supported"
            );
        }
    }

    #[test]
    fn every_supported_scheme_parses_without_unsupported_error() {
        for scheme in supported_schemes() {
            let input = format!("vers:{scheme}/*");
            let result: Result<DynamicVersionRange, VersErrors> = input.parse();
            assert!(
                !matches!(
                    result,
                    Err(ref e) if matches!(e.first_error(), VersError::UnsupportedVersioningScheme(_))
                ),
                "{scheme} is listed as supported but is rejected by the parser"
            );
        }
    }
}
