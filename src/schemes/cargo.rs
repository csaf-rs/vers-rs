//! Version constraint type for the Cargo versioning scheme.
//!
//! This module contains the `CargoVersion` struct and its implementation of the
//! `NativeVersionConverter` trait, supporting Cargo dependency specification rules
//! based on semver rules.
//!
//! # Pre-releases
//!
//! Pre-releases follow the Cargo book:
//! <https://doc.rust-lang.org/cargo/reference/specifying-dependencies.html#pre-releases>.
//! A version matches a Cargo range, both as a native requirement and as `vers:cargo/...`,
//! when:
//! 1. it lies within the bounds, and
//! 2. it is stable, or some constraint whose comparator is not `!=` and not `*` names a
//!    pre-release with the same `major.minor.patch`.
//!
//! So `vers:cargo/*` does not match pre-releases, and neither does a bounds-only range such
//! as `vers:cargo/>=1.0.0|<2.0.0`. Opt in by naming a pre-release, for example
//! `vers:cargo/>=1.3.0-rc.0|<2.0.0`.
//!
//! vers-rs follows the Cargo book rather than the `semver` crate in two cases:
//! - partial comparators combined with a pre-release opt-in, e.g. `>=1, 1.3.0-alpha`,
//! - an explicit pre-release of a derived upper bound's version, e.g. `^1.2.0, <=2.0.0-rc.1`
//!   (`^1.2.0` derives `<2.0.0`, and `2.0.0-rc.1` is a pre-release of `2.0.0`).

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

        // Comma-separated comparators are ANDed, so the range is their intersection.
        let mut interval = Interval::unbounded();
        for pred in &req.comparators {
            interval = interval.intersect(comparator_interval(pred)?);
        }
        interval = interval.tighten_stable_lower();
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
}

impl Interval {
    fn unbounded() -> Self {
        Self {
            lower: Unbounded,
            upper: Unbounded,
        }
    }

    fn bounded(lower: Version, upper: Version) -> Self {
        Self {
            lower: Included(lower),
            upper: Excluded(upper),
        }
    }

    fn intersect(self, other: Self) -> Self {
        Self {
            lower: tighter_lower(&self.lower, &other.lower),
            upper: tighter_upper(&self.upper, &other.upper),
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

    /// Turns a stable exclusive lower bound `>X.Y.Z` into `>=X.Y.(Z+1)`, unless an upper
    /// bound names a pre-release of `X.Y.(Z+1)` that must stay admissible.
    fn tighten_stable_lower(self) -> Self {
        let Excluded(lower) = &self.lower else {
            return self;
        };
        if !lower.pre.is_empty() {
            return self;
        }
        let Some(patch) = lower.patch.checked_add(1) else {
            return self;
        };
        let next = Version::new(lower.major, lower.minor, patch);
        let upper_names_next_prerelease = match &self.upper {
            Included(upper) | Excluded(upper) => {
                !upper.pre.is_empty()
                    && (upper.major, upper.minor, upper.patch)
                        == (next.major, next.minor, next.patch)
            }
            Unbounded => false,
        };
        if upper_names_next_prerelease {
            return self;
        }
        Self {
            lower: Included(next),
            ..self
        }
    }

    fn into_constraints(self) -> Vec<VersionConstraint<CargoVersion>> {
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

fn tighter_upper(a: &Bound<Version>, b: &Bound<Version>) -> Bound<Version> {
    match (a, b) {
        (Unbounded, other) | (other, Unbounded) => other.clone(),
        (Included(x), Included(y)) => Included(x.min(y).clone()),
        (Excluded(x), Excluded(y)) => Excluded(x.min(y).clone()),
        (Excluded(x), Included(y)) | (Included(y), Excluded(x)) => {
            if x <= y {
                Excluded(x.clone())
            } else {
                Included(y.clone())
            }
        }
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
                None => Excluded(next_partial(pred)?),
            },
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
    #[case("> 1.2.0", ">=1.2.1")]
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
    fn cargo_exclusive_interval_with_no_versions_is_an_error() {
        assert!(DynamicVersionRange::parse_native("cargo", ">1.2.3, <1.2.4").is_err());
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
            for minor in 0..=5 {
                for patch in 0..=3 {
                    versions.push(format!("{major}.{minor}.{patch}"));
                }
            }
        }
        versions.extend(
            [
                "1.2.0-alpha",
                "1.2.0-beta",
                "1.3.0-rc.1",
                "1.4.0-alpha",
                "1.4.1-beta",
                "2.0.0-rc.1",
            ]
            .map(String::from),
        );

        let single_ops = ["=", ">", ">=", "<", "<=", "^", "~", ""];
        let multi_ops = ["=", ">", ">=", "<", "<="];
        let mut state: u64 = 0x5eed_c0de;
        let mut next = move |bound: usize| -> usize {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((state >> 33) as usize) % bound
        };

        let requirements: Vec<String> = (0..1500)
            .map(|_| {
                if next(2) == 0 {
                    let op = single_ops[next(single_ops.len())];
                    format!("{op}{}", versions[next(versions.len())])
                } else {
                    let count = 2 + next(2);
                    (0..count)
                        .map(|_| {
                            let op = multi_ops[next(multi_ops.len())];
                            format!("{op}{}", versions[next(versions.len())])
                        })
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            })
            .collect();

        let mut checked = 0;
        let mut mismatches = Vec::new();
        for req in &requirements {
            let Ok(expected_req) = VersionReq::parse(req) else {
                continue;
            };
            let Ok(native) = DynamicVersionRange::parse_native("cargo", req) else {
                continue;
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

        assert!(checked > 1000, "only {checked} requirements were checked");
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
