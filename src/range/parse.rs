//! Shared VERS string parsing for the dynamic and typed range parsers.
//!
//! The header, each `|`-delimited segment, and the range-wide checks are scanned
//! once. Diagnostics come in a deterministic order: header and type diagnostics,
//! constraint diagnostics from left to right, then range-wide diagnostics.

use crate::Comparator::*;
use crate::constraint::{ScannedConstraint, VersionType, scan_constraint};
use crate::util::ascii_whitespace::is_ascii_vers_whitespace;
use crate::{Comparator, VersError, VersErrors, VersVersionRange, VersionConstraint};
use std::collections::HashMap;

/// One `|`-delimited segment of the constraint body.
struct Segment<'a> {
    text: &'a str,
    scanned: Result<ScannedConstraint, Vec<VersError>>,
}

/// The result of the scheme-independent scan.
#[derive(Default)]
struct Scan<'a> {
    errors: Vec<VersError>,
    scheme: Option<&'a str>,
    segments: Vec<Segment<'a>>,
    range_errors: Vec<VersError>,
}

/// True when `s` has no non-ASCII characters and no ASCII whitespace/control characters.
fn is_clean(s: &str) -> bool {
    s.is_ascii() && !s.bytes().any(is_ascii_vers_whitespace)
}

fn scan<'a>(s: &'a str, resolve: impl FnOnce(&str) -> Result<(), VersError>) -> Scan<'a> {
    let mut errors = Vec::new();
    if !s.is_ascii() {
        errors.push(VersError::InvalidCharacters(
            "A VERS string shall only contain ASCII characters".to_string(),
        ));
    }
    if s.bytes().any(is_ascii_vers_whitespace) {
        errors.push(VersError::InvalidCharacters(
            "Control characters (tabs, newlines, carriage returns) are not permitted".to_string(),
        ));
    }

    let Some((prefix, rest)) = s.split_once(':') else {
        errors.push(VersError::InvalidScheme);
        return Scan {
            errors,
            ..Scan::default()
        };
    };
    if prefix != "vers" {
        errors.push(VersError::InvalidScheme);
    }
    let Some((scheme, body)) = rest.split_once('/') else {
        if prefix == "vers" {
            errors.push(VersError::MissingVersioningScheme);
        }
        return Scan {
            errors,
            ..Scan::default()
        };
    };

    let mut resolved_scheme = None;
    if scheme.is_empty() {
        errors.push(VersError::MissingVersioningScheme);
    } else if is_clean(scheme) {
        match resolve(scheme) {
            Ok(()) => resolved_scheme = Some(scheme),
            Err(error) => errors.push(error),
        }
    }

    let segments: Vec<Segment<'_>> = body.split('|').map(scan_segment).collect();

    let mut range_errors = Vec::new();
    if body.matches('*').count() > 1 {
        range_errors.push(VersError::MultipleAsterisks(body.to_string()));
    } else if segments
        .iter()
        .any(|segment| matches!(segment.scanned, Ok(ScannedConstraint::Wildcard)))
        && segments.iter().filter(|s| !s.text.is_empty()).count() > 1
    {
        range_errors.push(VersError::InvalidRange(
            "Star constraint must be used alone".to_string(),
        ));
    }

    Scan {
        errors,
        scheme: resolved_scheme,
        segments,
        range_errors,
    }
}

fn scan_segment(text: &str) -> Segment<'_> {
    let scanned = if text.is_empty() {
        Err(vec![VersError::EmptyConstraints])
    } else {
        scan_constraint(text)
    };
    Segment { text, scanned }
}

/// Returns the type token of a VERS string: the text between the first `:` and
/// the following `/`.
pub(crate) fn scheme_token(s: &str) -> Option<&str> {
    s.split_once(':')?
        .1
        .split_once('/')
        .map(|(scheme, _)| scheme)
}

/// The error for a scheme that was rejected without recording an error. `scan`
/// records one for every rejected scheme, so this is only a fallback.
fn unresolved_scheme() -> VersError {
    VersError::InvalidRange("the versioning scheme could not be resolved".to_string())
}

/// Walks the segments in order. Each segment's scan errors are pushed first, then
/// whatever `slot` pushes for that segment, so every error keeps its position.
fn walk_segments<T>(
    segments: Vec<Segment<'_>>,
    errors: &mut Vec<VersError>,
    mut slot: impl FnMut(&str, Option<ScannedConstraint>, &mut Vec<VersError>) -> Option<T>,
) -> Vec<Option<T>> {
    let mut slots = Vec::new();
    for segment in segments {
        let constraint = match segment.scanned {
            Ok(constraint) => Some(constraint),
            Err(segment_errors) => {
                errors.extend(segment_errors);
                None
            }
        };
        slots.push(slot(segment.text, constraint, errors));
    }
    slots
}

/// Collects every diagnostic for a scheme that has no version type. Only the
/// syntax checks run, so no version-format error is reported.
pub(crate) fn syntax_errors(
    s: &str,
    resolve: impl FnOnce(&str) -> Result<(), VersError>,
) -> VersErrors {
    let scan = scan(s, resolve);
    let mut errors = scan.errors;
    walk_segments::<()>(scan.segments, &mut errors, |_, _, _| None);
    errors.extend(scan.range_errors);
    VersErrors::from_vec(errors).unwrap_or_else(|| unresolved_scheme().into())
}

/// Parses a VERS string into a range over the version type `V`.
///
/// `resolve` checks the versioning scheme, and `parse_version` parses one
/// decoded version. Version parsing is skipped when the scheme is rejected.
pub(crate) fn parse_range<V: VersionType>(
    s: &str,
    resolve: impl FnOnce(&str) -> Result<(), VersError>,
    parse_version: impl Fn(&str) -> Result<V, VersError>,
) -> Result<VersVersionRange<V>, VersErrors> {
    let scan = scan(s, resolve);
    let mut errors = scan.errors;

    let scheme_resolved = scan.scheme.is_some();
    let slots = walk_segments(scan.segments, &mut errors, |text, constraint, errors| {
        typed_slot(text, constraint, scheme_resolved, &parse_version, errors)
    });

    errors.extend(scan.range_errors);
    check_versions(&slots, &mut errors);
    check_comparator_sequences(&slots, &mut errors);

    if let Some(errors) = VersErrors::from_vec(errors) {
        return Err(errors);
    }

    let Some(scheme) = scan.scheme else {
        return Err(unresolved_scheme().into());
    };
    let constraints = slots.into_iter().flatten().collect();
    Ok(VersVersionRange::new(scheme.to_string(), constraints))
}

/// Converts one scanned segment into a typed slot. Malformed segments and
/// wildcards leave a `None` or `Any` slot, so they break comparator adjacency.
fn typed_slot<V: VersionType>(
    text: &str,
    constraint: Option<ScannedConstraint>,
    scheme_resolved: bool,
    parse_version: &impl Fn(&str) -> Result<V, VersError>,
    errors: &mut Vec<VersError>,
) -> Option<VersionConstraint<V>> {
    match constraint? {
        ScannedConstraint::Wildcard => Some(VersionConstraint::new(Any, V::default())),
        ScannedConstraint::Version {
            comparator,
            version,
        } => {
            // Segments with characters already reported by the header are ambiguous.
            if !scheme_resolved || !is_clean(text) {
                return None;
            }
            match parse_version(&version) {
                Ok(version) => Some(VersionConstraint::new(comparator, version)),
                Err(error) => {
                    errors.push(error);
                    None
                }
            }
        }
    }
}

/// Checks duplicates and ordering over the successfully parsed versions.
fn check_versions<V: VersionType>(
    slots: &[Option<VersionConstraint<V>>],
    errors: &mut Vec<VersError>,
) {
    let known: Vec<&VersionConstraint<V>> = slots
        .iter()
        .flatten()
        .filter(|c| c.comparator != Any)
        .collect();

    let mut counts: HashMap<&V, usize> = HashMap::new();
    let mut duplicates: Vec<String> = Vec::new();
    for constraint in &known {
        let count = counts.entry(&constraint.version).or_insert(0);
        *count += 1;
        if *count == 2 {
            duplicates.push(constraint.version.to_string());
        }
    }
    if !duplicates.is_empty() {
        errors.push(VersError::DuplicateVersions(duplicates.join(", ")));
    }

    for pair in known.windows(2) {
        if pair[0].version > pair[1].version {
            errors.push(VersError::UnorderedVersions(
                pair[0].version.to_string(),
                pair[1].version.to_string(),
            ));
        }
    }
}

/// Checks comparator adjacency. The first pass ignores `!=`; the second also
/// ignores `=`. A pair is reported only when its versions strictly increase.
fn check_comparator_sequences<V: VersionType>(
    slots: &[Option<VersionConstraint<V>>],
    errors: &mut Vec<VersError>,
) {
    let runs: Vec<Vec<&VersionConstraint<V>>> = slots
        .split(|slot| slot.as_ref().is_none_or(|c| c.comparator == Any))
        .map(|run| run.iter().flatten().collect())
        .collect();

    report_adjacent(&runs, |c| c == NotEqual, invalid_with_equal, errors);
    report_adjacent(
        &runs,
        |c| matches!(c, NotEqual | Equal),
        invalid_without_equal,
        errors,
    );
}

fn report_adjacent<V: VersionType>(
    runs: &[Vec<&VersionConstraint<V>>],
    skip: impl Fn(Comparator) -> bool,
    is_invalid: impl Fn(Comparator, Comparator) -> bool,
    errors: &mut Vec<VersError>,
) {
    for run in runs {
        let filtered: Vec<&VersionConstraint<V>> = run
            .iter()
            .copied()
            .filter(|c| !skip(c.comparator))
            .collect();
        for pair in filtered.windows(2) {
            let (current, next) = (pair[0], pair[1]);
            if current.version < next.version && is_invalid(current.comparator, next.comparator) {
                errors.push(VersError::ConsecutiveOperators(format!(
                    "{} | {}",
                    current.comparator, next.comparator
                )));
            }
        }
    }
}

fn invalid_with_equal(current: Comparator, next: Comparator) -> bool {
    matches!(
        (current, next),
        (Equal, LessThan | LessThanOrEqual) | (GreaterThan | GreaterThanOrEqual, Equal)
    )
}

fn invalid_without_equal(current: Comparator, next: Comparator) -> bool {
    matches!(
        (current, next),
        (LessThan | LessThanOrEqual, LessThan | LessThanOrEqual)
            | (
                GreaterThan | GreaterThanOrEqual,
                GreaterThan | GreaterThanOrEqual
            )
    )
}

#[cfg(test)]
mod tests {
    use crate::range::dynamic::DynamicVersionRange;
    use crate::schemes::semver::SemVer;
    use crate::{VersError, VersErrors, VersVersionRange};
    use std::fmt::Debug;

    fn assert_errors<T: Debug>(result: Result<T, VersErrors>, expected: &[VersError]) {
        let errors = result.unwrap_err();
        let actual: Vec<&VersError> = errors.iter().collect();
        let expected: Vec<&VersError> = expected.iter().collect();
        assert_eq!(actual, expected);
    }

    fn assert_errors_both(input: &str, expected: &[VersError]) {
        assert_errors(input.parse::<DynamicVersionRange>(), expected);
        assert_errors(input.parse::<VersVersionRange<SemVer>>(), expected);
    }

    #[test]
    fn unknown_type_reports_syntax_errors_in_order() {
        assert_errors_both(
            "vers:not-a-scheme/>|=1.2.3|1%ZZ",
            &[
                VersError::UnknownVersioningScheme("not-a-scheme".to_string()),
                VersError::MissingVersionInConstraint,
                VersError::InvalidConstraint(
                    "Explicit equality operator is not allowed; use a bare version without a leading '=': =1.2.3"
                        .to_string(),
                ),
                VersError::InvalidConstraint("Invalid URL encoding: 1%ZZ".to_string()),
            ],
        );
    }

    #[test]
    fn unknown_type_reports_wildcard_placement_only() {
        assert_errors_both(
            "vers:foo/*|1.2.3",
            &[
                VersError::UnknownVersioningScheme("foo".to_string()),
                VersError::InvalidRange("Star constraint must be used alone".to_string()),
            ],
        );
    }

    #[test]
    fn unsupported_type_skips_version_format_checks() {
        assert_errors(
            "vers:pypi/>|not-a-version|*|1.2.3".parse::<DynamicVersionRange>(),
            &[
                VersError::UnsupportedVersioningScheme("pypi".to_string()),
                VersError::MissingVersionInConstraint,
                VersError::InvalidRange("Star constraint must be used alone".to_string()),
            ],
        );
        assert_errors(
            "vers:pypi/>|not-a-version|*|1.2.3".parse::<VersVersionRange<SemVer>>(),
            &[
                VersError::InvalidRange(
                    "versioning scheme `pypi` is not valid for this range's version type (expected one of: semver, npm)"
                        .to_string(),
                ),
                VersError::MissingVersionInConstraint,
                VersError::InvalidRange("Star constraint must be used alone".to_string()),
            ],
        );
    }

    #[test]
    fn empty_and_malformed_segments_recover_at_boundaries() {
        assert_errors_both(
            "vers:npm/|>1>2%ZZ||>",
            &[
                VersError::EmptyConstraints,
                VersError::UnencodedOperator("1>2%ZZ".to_string()),
                VersError::InvalidConstraint("Invalid URL encoding: 1>2%ZZ".to_string()),
                VersError::EmptyConstraints,
                VersError::MissingVersionInConstraint,
            ],
        );
    }

    #[test]
    fn header_errors_keep_a_reliable_body_boundary() {
        assert_errors_both(
            "foo:npm/>",
            &[
                VersError::InvalidScheme,
                VersError::MissingVersionInConstraint,
            ],
        );
        assert_errors_both(
            "vers:/>",
            &[
                VersError::MissingVersioningScheme,
                VersError::MissingVersionInConstraint,
            ],
        );
    }

    #[test]
    fn missing_body_boundary_reports_only_header_errors() {
        assert_errors_both("vers:npm", &[VersError::MissingVersioningScheme]);
        assert_errors_both("foo:npm", &[VersError::InvalidScheme]);
        assert_errors_both("npm/1.2.3", &[VersError::InvalidScheme]);
    }

    #[test]
    fn character_error_does_not_stop_segment_checks() {
        assert_errors_both(
            "vers:npm/1.2.3é|>",
            &[
                VersError::InvalidCharacters(
                    "A VERS string shall only contain ASCII characters".to_string(),
                ),
                VersError::MissingVersionInConstraint,
            ],
        );
    }

    #[test]
    fn duplicates_ordering_and_sequences_are_reported_in_order() {
        let result = "vers:npm/3.0.0|>|invalid|2.0.0|2.0.0|>4.0.0|>5.0.0"
            .parse::<VersVersionRange<SemVer>>();
        let errors = result.unwrap_err();
        let errors: Vec<&VersError> = errors.iter().collect();
        assert_eq!(errors.len(), 5);
        assert_eq!(errors[0], &VersError::MissingVersionInConstraint);
        assert!(matches!(
            errors[1],
            VersError::InvalidVersionFormat(_, _, _)
        ));
        assert_eq!(
            &errors[2..],
            &[
                &VersError::DuplicateVersions("2.0.0".to_string()),
                &VersError::UnorderedVersions("3.0.0".to_string(), "2.0.0".to_string()),
                &VersError::ConsecutiveOperators("> | >".to_string()),
            ]
        );
    }

    #[test]
    fn duplicate_groups_are_listed_in_first_appearance_order() {
        assert_errors_both(
            "vers:npm/1.0.0|1.0.0|2.0.0|2.0.0",
            &[VersError::DuplicateVersions("1.0.0, 2.0.0".to_string())],
        );
    }

    #[test]
    fn malformed_segment_breaks_comparator_adjacency() {
        assert_errors_both("vers:npm/>1.0.0||>2.0.0", &[VersError::EmptyConstraints]);

        let result = "vers:npm/>1.0.0|invalid|>2.0.0".parse::<VersVersionRange<SemVer>>();
        let errors = result.unwrap_err();
        let errors: Vec<&VersError> = errors.iter().collect();
        assert_eq!(errors.len(), 1);
        assert!(matches!(
            errors[0],
            VersError::InvalidVersionFormat(_, _, _)
        ));

        assert_errors_both(
            "vers:npm/>1.0.0|!=1.5.0|>2.0.0",
            &[VersError::ConsecutiveOperators("> | >".to_string())],
        );
    }

    #[test]
    fn version_error_stays_before_a_later_segment_error() {
        let errors = "vers:npm/invalid|>"
            .parse::<VersVersionRange<SemVer>>()
            .unwrap_err();
        let errors: Vec<&VersError> = errors.iter().collect();
        assert_eq!(errors.len(), 2);
        assert!(matches!(
            errors[0],
            VersError::InvalidVersionFormat(_, _, _)
        ));
        assert_eq!(errors[1], &VersError::MissingVersionInConstraint);
    }

    #[test]
    fn version_error_stays_before_range_error() {
        let errors = "vers:npm/invalid|*"
            .parse::<VersVersionRange<SemVer>>()
            .unwrap_err();
        let errors: Vec<&VersError> = errors.iter().collect();
        assert_eq!(errors.len(), 2);
        assert!(matches!(
            errors[0],
            VersError::InvalidVersionFormat(_, _, _)
        ));
        assert_eq!(
            errors[1],
            &VersError::InvalidRange("Star constraint must be used alone".to_string())
        );
    }

    #[test]
    fn range_helpers_return_the_same_errors_as_parse() {
        let input = "vers:not-a-scheme/>|=1.2.3|1%ZZ";
        let expected = input.parse::<DynamicVersionRange>().unwrap_err();
        assert_eq!(crate::is_single_version(input).unwrap_err(), expected);
        assert_eq!(crate::single_version(input).unwrap_err(), expected);
    }

    #[test]
    fn valid_input_parses_identically_through_both_parsers() {
        let input = "vers:npm/>=1.0.0|!=1.5.0|<2.0.0";
        let dynamic = input.parse::<DynamicVersionRange>().unwrap();
        let typed = input.parse::<VersVersionRange<SemVer>>().unwrap();
        assert_eq!(dynamic.to_string(), input);
        assert_eq!(typed.to_string(), input);
    }
}
