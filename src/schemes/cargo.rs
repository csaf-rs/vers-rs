//! Version constraint type for the Cargo versioning scheme.
//!
//! This module contains the `CargoVersion` struct and its implementation of the
//! `NativeVersionConverter` trait, supporting Cargo dependency specification rules
//! based on semver rules.
//!
//! # Pre-releases
//!
//! Pre-release matching mirrors the `semver` crate that Cargo uses, both for native
//! requirements and for `vers:cargo/...`. A version matches when:
//! 1. it lies within the bounds, and
//! 2. it is stable, or some constraint whose comparator is not `!=` and not `*` names a
//!    pre-release with the same `major.minor.patch`.
//!
//! So `vers:cargo/*` does not match pre-releases, and neither does a bounds-only range such
//! as `vers:cargo/>=1.0.0|<2.0.0`. Opt in by naming a pre-release, for example
//! `vers:cargo/>=1.3.0-rc.0|<2.0.0`.
//!
//! A requirement that combines a pre-release with a partial version, such as `>=1, 1.3.0-alpha`
//! or `^1.2, >=1.2.0-rc`, is rejected. Write full `X.Y.Z` versions instead.
//!
//! ## Advisory use
//!
//! `vers:cargo/>=1.0.0|<1.5.0` does **not** contain `1.3.0-rc.1`, and `vers:cargo/*` does not
//! match pre-releases either (use `vers:all/*` to mean every version). "Not contained" must not
//! be read as "not affected" for pre-releases. To cover a pre-release, name one, for example
//! `vers:cargo/>=1.3.0-0|<1.4.0`.

use crate::VersionConstraint;
use crate::constraint::NativeVersionConverter;
use crate::util::ascii_whitespace::is_ascii_vers_whitespace;
use crate::{Comparator, VersError, VersioningScheme};
use derive_more::Display;
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::hash::{Hash, Hasher};
use std::ops::Bound::{self, Excluded, Included, Unbounded};
use std::str::FromStr;

#[derive(Display, Clone, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "wasm", derive(tsify::Tsify))]
pub struct CargoVersion(Version);

impl Default for CargoVersion {
    fn default() -> Self {
        CargoVersion(Version::new(0, 0, 0))
    }
}

impl NativeVersionConverter for CargoVersion {
    fn scheme_name() -> &'static str {
        VersioningScheme::Cargo.as_ref()
    }

    fn versioning_schemes() -> Option<&'static [VersioningScheme]> {
        Some(&[VersioningScheme::Cargo])
    }

    fn admits_prerelease(constraints: &[VersionConstraint<Self>], version: &Self) -> bool {
        if version.0.pre.is_empty() {
            return true;
        }
        constraints.iter().any(|c| {
            if matches!(c.comparator, Comparator::NotEqual | Comparator::Any) {
                return false;
            }
            let named = &c.version.0;
            !named.pre.is_empty()
                && named.major == version.0.major
                && named.minor == version.0.minor
                && named.patch == version.0.patch
        })
    }

    fn from_native(raw: &str) -> Result<Vec<VersionConstraint<Self>>, VersError> {
        if raw
            .bytes()
            .any(|b| b != b' ' && is_ascii_vers_whitespace(b))
        {
            return Err(VersError::InvalidCharacters(
                "Control characters (tabs, newlines, carriage returns) are not permitted"
                    .to_string(),
            ));
        }

        let raw = raw.trim();
        if raw.is_empty() {
            return Err(VersError::EmptyConstraints);
        }

        let req = VersionReq::parse(raw).map_err(|e| {
            VersError::InvalidVersionFormat(
                Self::scheme_name().to_string(),
                raw.to_string(),
                e.to_string(),
            )
        })?;

        let names_prerelease = req.comparators.iter().any(|c| !c.pre.is_empty());
        let has_partial = req.comparators.iter().any(|c| c.patch.is_none());
        if names_prerelease && has_partial {
            return Err(VersError::InvalidRange(format!(
                "'{raw}' combines a pre-release with a partial version; write full X.Y.Z versions"
            )));
        }

        // Comma-separated comparators are ANDed, so the range is their intersection.
        let mut interval = Interval::unbounded();
        for pred in &req.comparators {
            interval = interval.intersect(comparator_interval(pred)?);
        }
        if interval.is_empty() {
            return Err(VersError::InvalidRange(format!(
                "'{raw}' matches no versions"
            )));
        }

        Ok(interval.into_constraints())
    }

    fn from_native_constraint(raw: &str) -> Result<VersionConstraint<Self>, VersError> {
        let constraints = Self::from_native(raw)?;
        if constraints.len() == 1 {
            Ok(constraints.into_iter().next().unwrap())
        } else {
            Err(VersError::InvalidConstraint(format!(
                "Constraint '{}' expands to multiple bounds; please use from_native instead",
                raw
            )))
        }
    }
}

/// The set of versions admitted by a Cargo requirement, as bounds.
struct Interval {
    lower: Bound<Version>,
    upper: Bound<Version>,
    /// Whether `upper` was derived by this crate (partial, `~`, `^`) rather than written by the user.
    upper_is_derived: bool,
}

impl Interval {
    fn unbounded() -> Self {
        Self {
            lower: Unbounded,
            upper: Unbounded,
            upper_is_derived: false,
        }
    }

    fn bounded(lower: Version, upper: Version) -> Self {
        Self {
            lower: Included(lower),
            upper: Excluded(derived_upper(upper)),
            upper_is_derived: true,
        }
    }

    fn intersect(self, other: Self) -> Self {
        let (upper, upper_is_derived) = tighter_upper(
            &self.upper,
            self.upper_is_derived,
            &other.upper,
            other.upper_is_derived,
        );
        Self {
            lower: tighter_lower(&self.lower, &other.lower),
            upper,
            upper_is_derived,
        }
    }

    fn is_empty(&self) -> bool {
        match (&self.lower, &self.upper) {
            (Included(lower), Included(upper)) => lower > upper,
            (Unbounded, _) | (_, Unbounded) => false,
            (Included(lower) | Excluded(lower), Included(upper) | Excluded(upper)) => {
                lower >= upper
            }
        }
    }

    fn into_constraints(self) -> Vec<VersionConstraint<CargoVersion>> {
        let upper_is_derived = self.upper_is_derived;
        let lower_names_upper_prerelease = match (&self.lower, &self.upper) {
            (Included(lower) | Excluded(lower), Excluded(upper)) => {
                !lower.pre.is_empty()
                    && (lower.major, lower.minor, lower.patch)
                        == (upper.major, upper.minor, upper.patch)
            }
            _ => false,
        };
        match (self.lower, self.upper) {
            (Included(lower), Included(upper)) if lower == upper => {
                vec![constraint(Comparator::Equal, lower)]
            }
            (lower, upper) => {
                let mut constraints = Vec::new();
                match lower {
                    Included(version) => {
                        constraints.push(constraint(Comparator::GreaterThanOrEqual, version))
                    }
                    Excluded(version) => {
                        constraints.push(constraint(Comparator::GreaterThan, version))
                    }
                    Unbounded => {}
                }
                match upper {
                    Included(version) => {
                        constraints.push(constraint(Comparator::LessThanOrEqual, version))
                    }
                    Excluded(version)
                        if upper_is_derived
                            && version.pre.as_str() == "0"
                            && !lower_names_upper_prerelease =>
                    {
                        let version = Version {
                            pre: semver::Prerelease::EMPTY,
                            ..version
                        };
                        constraints.push(constraint(Comparator::LessThan, version))
                    }
                    Excluded(version) => {
                        constraints.push(constraint(Comparator::LessThan, version))
                    }
                    Unbounded => {}
                }
                if constraints.is_empty() {
                    constraints.push(constraint(
                        Comparator::GreaterThanOrEqual,
                        Version::new(0, 0, 0),
                    ));
                }
                constraints
            }
        }
    }
}

fn tighter_lower(a: &Bound<Version>, b: &Bound<Version>) -> Bound<Version> {
    match (a, b) {
        (Unbounded, other) | (other, Unbounded) => other.clone(),
        (Included(x), Included(y)) => Included(x.max(y).clone()),
        (Excluded(x), Excluded(y)) => Excluded(x.max(y).clone()),
        (Excluded(x), Included(y)) | (Included(y), Excluded(x)) => {
            if x >= y {
                Excluded(x.clone())
            } else {
                Included(y.clone())
            }
        }
    }
}

fn tighter_upper(
    a: &Bound<Version>,
    a_derived: bool,
    b: &Bound<Version>,
    b_derived: bool,
) -> (Bound<Version>, bool) {
    let a_is_tighter = match (a, b) {
        (Unbounded, _) => false,
        (_, Unbounded) => true,
        (Included(x), Included(y)) | (Excluded(x), Excluded(y)) => match x.cmp(y) {
            Ordering::Equal => !a_derived,
            ordering => ordering == Ordering::Less,
        },
        (Excluded(x), Included(y)) => x <= y,
        (Included(x), Excluded(y)) => x < y,
    };
    if a_is_tighter {
        (a.clone(), a_derived)
    } else {
        (b.clone(), b_derived)
    }
}

fn comparator_interval(pred: &semver::Comparator) -> Result<Interval, VersError> {
    let base = Version {
        major: pred.major,
        minor: pred.minor.unwrap_or(0),
        patch: pred.patch.unwrap_or(0),
        pre: pred.pre.clone(),
        build: semver::BuildMetadata::EMPTY,
    };

    let interval = match pred.op {
        semver::Op::Exact if pred.patch.is_some() => Interval {
            lower: Included(base.clone()),
            upper: Included(base),
            upper_is_derived: false,
        },
        semver::Op::Exact | semver::Op::Wildcard | semver::Op::Tilde => {
            Interval::bounded(base, next_partial(pred)?)
        }
        semver::Op::Greater => Interval {
            lower: match pred.patch {
                Some(_) => Excluded(base),
                None => Included(next_partial(pred)?),
            },
            ..Interval::unbounded()
        },
        semver::Op::GreaterEq => Interval {
            lower: Included(base),
            ..Interval::unbounded()
        },
        semver::Op::Less => Interval {
            upper: Excluded(base),
            ..Interval::unbounded()
        },
        semver::Op::LessEq => Interval {
            upper: match pred.patch {
                Some(_) => Included(base),
                None => Excluded(derived_upper(next_partial(pred)?)),
            },
            upper_is_derived: pred.patch.is_none(),
            ..Interval::unbounded()
        },
        semver::Op::Caret => {
            let upper = match (pred.major, pred.minor, pred.patch) {
                (major, _, _) if major > 0 => Version::new(bump(major)?, 0, 0),
                (_, None, _) => Version::new(1, 0, 0),
                (_, Some(minor), _) if minor > 0 => Version::new(0, bump(minor)?, 0),
                (_, Some(_), None) => Version::new(0, 1, 0),
                (_, Some(_), Some(patch)) => Version::new(0, 0, bump(patch)?),
            };
            Interval::bounded(base, upper)
        }
        _ => return Err(VersError::InvalidConstraint(pred.to_string())),
    };

    Ok(interval)
}

/// The smallest pre-release of `upper`, used as an exclusive bound: it excludes every
/// pre-release of `upper` while keeping every version below it.
fn derived_upper(mut upper: Version) -> Version {
    upper.pre = semver::Prerelease::new("0").expect("\"0\" is a valid pre-release");
    upper
}

fn next_partial(pred: &semver::Comparator) -> Result<Version, VersError> {
    match pred.minor {
        Some(minor) => Ok(Version::new(pred.major, bump(minor)?, 0)),
        None => Ok(Version::new(bump(pred.major)?, 0, 0)),
    }
}

fn constraint(comparator: Comparator, version: Version) -> VersionConstraint<CargoVersion> {
    VersionConstraint::new(comparator, CargoVersion(version))
}

fn bump(component: u64) -> Result<u64, VersError> {
    component.checked_add(1).ok_or_else(|| {
        VersError::InvalidConstraint(format!("version component {component} is too large"))
    })
}

impl PartialEq for CargoVersion {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Hash for CargoVersion {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.major.hash(state);
        self.0.minor.hash(state);
        self.0.patch.hash(state);
        self.0.pre.hash(state);
    }
}

impl Eq for CargoVersion {}

impl PartialOrd for CargoVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for CargoVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        self.0.cmp_precedence(&other.0)
    }
}

impl FromStr for CargoVersion {
    type Err = VersError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let v = Version::parse(s).map_err(|e| {
            VersError::InvalidVersionFormat(
                Self::scheme_name().to_string(),
                s.to_string(),
                e.to_string(),
            )
        })?;
        Ok(CargoVersion(v))
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;
    use crate::{DynamicVersionRange, VersionRange};

    #[test]
    fn test_cargo_malformed_clauses_fails() {
        let result = CargoVersion::from_native("    1.2.3,,2.0.0");
        assert!(result.is_err());
    }

    #[test]
    fn test_cargo_literal_tab_fails() {
        let result = CargoVersion::from_native(">=1.2.3,\t<2.0.0");
        assert!(result.is_err());
    }

    #[test]
    fn test_cargo_native_partial_version_is_normalized() {
        let result = CargoVersion::from_native(">=1.2")
            .expect("Cargo-native parsing should accept partial versions");

        assert_eq!(result[0].comparator, Comparator::GreaterThanOrEqual);
        assert_eq!(result[0].version.0.major, 1);
        assert_eq!(result[0].version.0.minor, 2);
        assert_eq!(result[0].version.0.patch, 0);
    }

    #[test]
    fn test_dynamic_native_cargo_partial_version_is_canonicalized() {
        let range = DynamicVersionRange::parse_native("cargo", ">=1.2").unwrap();
        assert_eq!(range.to_string(), "vers:cargo/>=1.2.0");
    }

    #[rstest]
    #[case("^1.2.3", ">=1.2.3|<2.0.0")]
    #[case("^1.2", ">=1.2.0|<2.0.0")]
    #[case("^1", ">=1.0.0|<2.0.0")]
    #[case("^0.2.3", ">=0.2.3|<0.3.0")]
    #[case("^0.2", ">=0.2.0|<0.3.0")]
    #[case("^0.0.3", ">=0.0.3|<0.0.4")]
    #[case("^0.0", ">=0.0.0|<0.1.0")]
    #[case("^0", ">=0.0.0|<1.0.0")]
    fn test_dynamic_native_cargo_caret_is_canonicalized(
        #[case] input: &str,
        #[case] expected: &str,
    ) {
        let range = DynamicVersionRange::parse_native("cargo", input).unwrap();
        assert_eq!(range.to_string(), format!("vers:cargo/{expected}"));
    }

    #[rstest]
    #[case("~1.2.3", ">=1.2.3|<1.3.0")]
    #[case("~1.2", ">=1.2.0|<1.3.0")]
    #[case("~1", ">=1.0.0|<2.0.0")]
    fn test_dynamic_native_cargo_tilde_is_canonicalized(
        #[case] input: &str,
        #[case] expected: &str,
    ) {
        let range = DynamicVersionRange::parse_native("cargo", input).unwrap();
        assert_eq!(range.to_string(), format!("vers:cargo/{expected}"));
    }

    #[rstest]
    #[case("*", ">=0.0.0")]
    #[case("1.*", ">=1.0.0|<2.0.0")]
    #[case("1.2.*", ">=1.2.0|<1.3.0")]
    fn test_dynamic_native_cargo_wildcard_is_canonicalized(
        #[case] input: &str,
        #[case] expected: &str,
    ) {
        let range = DynamicVersionRange::parse_native("cargo", input).unwrap();
        assert_eq!(range.to_string(), format!("vers:cargo/{expected}"));
    }

    #[rstest]
    #[case("> 1", ">=2.0.0")]
    #[case("> 1.2.0", ">1.2.0")]
    #[case("< 2", "<2.0.0")]
    #[case("= 1.2.3", "1.2.3")]
    fn test_dynamic_native_cargo_comparison_is_canonicalized(
        #[case] input: &str,
        #[case] expected: &str,
    ) {
        let range = DynamicVersionRange::parse_native("cargo", input).unwrap();
        assert_eq!(range.to_string(), format!("vers:cargo/{expected}"));
    }

    #[rstest]
    #[case(">= 1.2, < 1.5", ">=1.2.0|<1.5.0")]
    #[case(">= 1.2, >1.3, < 1.5", ">=1.4.0|<1.5.0")]
    #[case(">= 1.2, < 1.5, <= 1.4", ">=1.2.0|<1.5.0")]
    #[case(">= 1.2, < 1.5, <= 1.3", ">=1.2.0|<1.4.0")]
    #[case(">= 1.2, < 1.5, <= 2", ">=1.2.0|<1.5.0")]
    #[case(">= 1.2, < 1.5, < 1.5.0", ">=1.2.0|<1.5.0")]
    fn test_dynamic_native_cargo_ranges_are_canonicalized(
        #[case] input: &str,
        #[case] expected: &str,
    ) {
        let range = DynamicVersionRange::parse_native("cargo", input).unwrap();
        assert_eq!(range.to_string(), format!("vers:cargo/{expected}"));
    }

    #[test]
    fn test_dynamic_native_cargo_invalid_range() {
        let range = DynamicVersionRange::parse_native("cargo", "< 1.2, ^1.2.2");
        assert!(range.is_err());
    }

    #[rstest]
    #[case("<=1.4.0", "1.4.0+build.1", true)]
    #[case("=1.4.0", "1.4.0+build.1", true)]
    #[case(">1.4.0", "1.4.0+build.1", false)]
    #[case(">=1.4.0", "1.4.0+build.1", true)]
    fn test_cargo_build_metadata_is_ignored_when_matching(
        #[case] req: &str,
        #[case] version: &str,
        #[case] expected: bool,
    ) {
        let range = DynamicVersionRange::parse_native("cargo", req).unwrap();
        assert_eq!(range.contains(version.to_string()).unwrap(), expected);
    }

    #[test]
    fn test_cargo_build_metadata_does_not_affect_equality() {
        let plain = CargoVersion::from_str("1.4.0").unwrap();
        let built = CargoVersion::from_str("1.4.0+build.1").unwrap();

        assert_eq!(plain, built);
        assert_eq!(plain.cmp(&built), Ordering::Equal);
    }

    #[test]
    fn test_cargo_prerelease_ordering() {
        let v_alpha = CargoVersion::from_str("1.0.0-alpha").unwrap();
        let v_stable = CargoVersion::from_str("1.0.0").unwrap();
        let v_higher = CargoVersion::from_str("1.1.0").unwrap();

        assert!(v_alpha < v_stable, "1.0.0-alpha should be less than 1.0.0");
        assert!(v_alpha < v_higher, "1.0.0-alpha should be less than 1.1.0");
    }

    #[rstest]
    #[case("1.0", "1.0.0-alpha", false)]
    #[case("1.0.0-alpha", "1.0.0-beta", true)]
    #[case("1.0.0-alpha", "1.0.0", true)]
    #[case("1.0.0-alpha", "1.2.0", true)]
    #[case("1.0.0-alpha", "1.0.1-alpha", false)]
    #[case("1.0.0-alpha", "1.0.1-beta", false)]
    #[case("*", "1.0.0-alpha", false)]
    #[case(">1.2.3, >=1.2.4-alpha", "1.2.4-beta", true)]
    #[case(">1.2.3, <=1.2.4-beta", "1.2.4-alpha", true)]
    fn cargo_prerelease_rules_hold_for_native_and_vers(
        #[case] req: &str,
        #[case] version: &str,
        #[case] expected: bool,
    ) {
        let native = DynamicVersionRange::parse_native("cargo", req).unwrap();
        assert_eq!(
            native.contains(version.to_string()).unwrap(),
            expected,
            "native '{req}' vs {version}"
        );
        let vers: DynamicVersionRange = native.to_string().parse().unwrap();
        assert_eq!(
            vers.contains(version.to_string()).unwrap(),
            expected,
            "vers '{native}' vs {version}"
        );
    }

    #[rstest]
    #[case("vers:cargo/>=1.0.0|!=1.4.0-alpha|<2.0.0", "1.4.0-beta", false)]
    #[case("vers:cargo/*", "1.0.0-alpha", false)]
    fn cargo_vers_prerelease_rules(
        #[case] input: &str,
        #[case] version: &str,
        #[case] expected: bool,
    ) {
        let range: DynamicVersionRange = input.parse().unwrap();
        assert_eq!(range.contains(version.to_string()).unwrap(), expected);
    }

    #[test]
    fn derived_upper_bound_excludes_prereleases_of_the_bound() {
        let native = DynamicVersionRange::parse_native("cargo", "^1.2.0, <=2.0.0-rc.1").unwrap();
        assert!(!native.contains("2.0.0-rc.1".to_string()).unwrap());
        let vers: DynamicVersionRange = native.to_string().parse().unwrap();
        assert!(!vers.contains("2.0.0-rc.1".to_string()).unwrap());
    }

    #[rstest]
    #[case("^0.3.0-rc, 0.2.0")]
    #[case("^0.2.0, 0.3.0-rc")]
    fn prerelease_of_derived_upper_bound_leaves_empty_interval(#[case] req: &str) {
        assert!(matches!(
            DynamicVersionRange::parse_native("cargo", req),
            Err(VersError::InvalidRange(_))
        ));
    }

    #[rstest]
    #[case("^1.2, >=1.2.0-rc")]
    #[case(">=0.2, 0.2.2-rc")]
    #[case("~1.*, >=1.0.2-rc")]
    fn partial_comparator_with_named_prerelease_is_rejected(#[case] req: &str) {
        let err = DynamicVersionRange::parse_native("cargo", req).unwrap_err();
        assert!(matches!(err, VersError::InvalidRange(msg) if msg.contains("partial version")));
    }

    #[test]
    fn derived_upper_bound_prints_without_zero_prerelease() {
        let range = DynamicVersionRange::parse_native("cargo", "^1.2.0, <=2.0.0-rc.1").unwrap();
        assert_eq!(range.to_string(), "vers:cargo/>=1.2.0|<2.0.0");
    }

    #[test]
    fn exclusive_lower_bound_round_trips() {
        let native = DynamicVersionRange::parse_native("cargo", ">1.2.3").unwrap();
        assert_eq!(native.to_string(), "vers:cargo/>1.2.3");
        let vers: DynamicVersionRange = native.to_string().parse().unwrap();
        assert_eq!(native, vers);
    }

    #[test]
    fn cargo_caret_matches_its_explicit_bounds() {
        assert_eq!(
            DynamicVersionRange::parse_native("cargo", "^1.2.0").unwrap(),
            DynamicVersionRange::parse_native("cargo", ">=1.2.0, <2.0.0").unwrap()
        );
    }

    #[test]
    fn cargo_matches_semver_crate_on_generated_requirements() {
        let mut versions: Vec<String> = Vec::new();
        for major in 0..=2 {
            for minor in 0..=3 {
                for patch in 0..=2 {
                    versions.push(format!("{major}.{minor}.{patch}"));
                    versions.push(format!("{major}.{minor}.{patch}-rc"));
                }
            }
        }
        let mut parts = versions.clone();
        for major in 0..=2 {
            parts.push(format!("{major}"));
            parts.push(format!("{major}.*"));
            for minor in 0..=3 {
                parts.push(format!("{major}.{minor}"));
            }
        }

        let ops = ["=", ">", ">=", "<", "<=", "^", "~", ""];
        let mut state: u64 = 0x5eed_c0de;
        let mut next = move |bound: usize| -> usize {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((state >> 33) as usize) % bound
        };

        let requirements: Vec<String> = (0..20_000)
            .map(|_| {
                let count = 1 + next(3);
                (0..count)
                    .map(|_| {
                        let op = ops[next(ops.len())];
                        format!("{op}{}", parts[next(parts.len())])
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .collect();

        let mut checked = 0;
        let mut mismatches = Vec::new();
        for req in &requirements {
            let Ok(expected_req) = VersionReq::parse(req) else {
                continue;
            };
            let native = match DynamicVersionRange::parse_native("cargo", req) {
                Ok(native) => native,
                Err(VersError::InvalidRange(msg))
                    if msg.contains("combines a pre-release with a partial version") =>
                {
                    let names_prerelease =
                        expected_req.comparators.iter().any(|c| !c.pre.is_empty());
                    let has_partial = expected_req.comparators.iter().any(|c| c.patch.is_none());
                    if !(names_prerelease && has_partial) {
                        mismatches.push(format!("'{req}' rejected by the pre-release rule"));
                    }
                    continue;
                }
                Err(VersError::InvalidRange(msg)) if msg.contains("matches no versions") => {
                    if versions
                        .iter()
                        .any(|v| expected_req.matches(&Version::parse(v).unwrap()))
                    {
                        mismatches.push(format!("'{req}' is empty but matches a candidate"));
                    }
                    continue;
                }
                Err(err) => {
                    mismatches.push(format!("'{req}' rejected: {err}"));
                    continue;
                }
            };
            checked += 1;
            let Ok(plain) = native.to_string().parse::<DynamicVersionRange>() else {
                mismatches.push(format!("'{native}' does not parse as vers"));
                continue;
            };
            for version in &versions {
                let expected = expected_req.matches(&Version::parse(version).unwrap());
                for (path, range) in [("native", &native), ("vers", &plain)] {
                    if range.contains(version.clone()).unwrap() != expected {
                        mismatches
                            .push(format!("{path} '{req}' vs {version}: expected {expected}"));
                    }
                }
            }
        }

        assert!(checked > 5000, "only {checked} requirements were checked");
        assert!(
            mismatches.is_empty(),
            "{} mismatches in {checked} requirements:\n{}",
            mismatches.len(),
            mismatches
                .iter()
                .take(20)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    #[test]
    fn invalid_tab_escape() {
        let result = CargoVersion::from_str("%091.2.3").unwrap_err();
        assert!(matches!(result, VersError::InvalidVersionFormat(_, _, _,)));
    }
}
