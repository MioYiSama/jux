//! Specification channel, Java release target, and JEP 247 platform API mode
//! primitives.

use std::borrow::Cow;
use std::fmt;
use std::str::FromStr;

use thiserror::Error;

use crate::digest::DigestHasher;

/// Java bytecode classfile major version offset: Java `N` uses major `44 + N`.
const CLASSFILE_MAJOR_OFFSET: u16 = 44;

/// Largest Java feature release whose classfile major version fits in `u16`
/// (`65491 + 44 = 65535`). Kept tied to [`CLASSFILE_MAJOR_OFFSET`] so
/// [`ReleaseTarget::classfile_major_version`] cannot overflow.
const MAX_FEATURE: u16 = u16::MAX - CLASSFILE_MAJOR_OFFSET;

/// Error returned when constructing an invalid [`ReleaseTarget`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidReleaseTargetError {
    /// The feature release number is below Java 7 (the minimum supported target).
    #[error("unsupported Java release target {feature}: minimum supported is Java {}", ReleaseTarget::MIN_SUPPORTED.feature())]
    TooOld {
        /// The requested Java feature release number.
        feature: u16,
    },
    /// The feature release number maps to a classfile major version above `u16::MAX`.
    #[error("unsupported Java release target {feature}: maximum supported is Java {max}")]
    TooNew {
        /// The requested Java feature release number.
        feature: u16,
        /// The largest feature release representable as a classfile major version.
        max: u16,
    },
    /// The input string could not be parsed as a Java release number.
    #[error("invalid Java release target string: {input:?}")]
    Parse {
        /// The rejected input string.
        input: String,
    },
}

/// Error returned when constructing an invalid [`SpecChannel::Experimental`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InvalidSpecChannelError {
    /// The experimental profile name was empty or contained a separator.
    #[error("invalid experimental spec channel profile: {profile:?}")]
    InvalidProfile {
        /// The rejected profile identifier.
        profile: String,
    },
    /// The experimental build identifier was empty or contained a separator.
    #[error("invalid experimental spec channel build_id: {build_id:?}")]
    InvalidBuildId {
        /// The rejected build identifier.
        build_id: String,
    },
}

/// Error returned when constructing an invalid [`PlatformApiMode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum PlatformApiError {
    /// `--release` target exceeds the host JDK feature version.
    #[error("requested --release {target} exceeds host JDK {host_jdk}")]
    ReleaseExceedsHostJdk {
        /// The host JDK executing compilation.
        host_jdk: ReleaseTarget,
        /// The requested `--release` target.
        target: ReleaseTarget,
    },
    /// `-source` version exceeds `-target` version.
    #[error("-source {source_release} cannot be greater than -target {target_release}")]
    SourceExceedsTarget {
        /// Requested `-source` language release.
        source_release: ReleaseTarget,
        /// Requested `-target` bytecode release.
        target_release: ReleaseTarget,
    },
}

/// A Java feature release target (for example Java 8, 17, 21, or 25).
///
/// Java 7 is accepted for legacy source compatibility. The stable channel
/// covers Java 8 through Java 25 LTS, with newer experimental targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[repr(transparent)]
pub struct ReleaseTarget(u16);

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for ReleaseTarget {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let feature = <u16 as serde::Deserialize>::deserialize(deserializer)?;
        Self::try_new(feature).map_err(serde::de::Error::custom)
    }
}

impl ReleaseTarget {
    /// Minimum supported Java release target (Java 7).
    pub const MIN_SUPPORTED: Self = Self::JAVA_7;
    /// Highest Java release covered by the current stable specification channel (Java 25 LTS).
    pub const MAX_STABLE: Self = Self(25);

    /// Java 7 (classfile version 51).
    pub const JAVA_7: Self = Self(7);
    /// Java 8 LTS.
    pub const JAVA_8: Self = Self(8);
    /// Java 11 LTS.
    pub const JAVA_11: Self = Self(11);
    /// Java 17 LTS.
    pub const JAVA_17: Self = Self(17);
    /// Java 21 LTS.
    pub const JAVA_21: Self = Self(21);
    /// Java 25 LTS.
    pub const JAVA_25: Self = Self(25);

    /// Creates a `ReleaseTarget` for a Java feature release number (`>= 7`).
    ///
    /// # Errors
    ///
    /// Returns [`InvalidReleaseTargetError::TooOld`] if `feature < 7`, or
    /// [`InvalidReleaseTargetError::TooNew`] if the corresponding classfile
    /// major version would exceed `u16::MAX`.
    #[inline]
    pub const fn try_new(feature: u16) -> Result<Self, InvalidReleaseTargetError> {
        if feature < Self::MIN_SUPPORTED.0 {
            return Err(InvalidReleaseTargetError::TooOld { feature });
        }
        if feature > MAX_FEATURE {
            return Err(InvalidReleaseTargetError::TooNew {
                feature,
                max: MAX_FEATURE,
            });
        }
        Ok(Self(feature))
    }

    /// Returns the Java feature release number (e.g. `8`, `17`, `21`, `25`).
    #[inline]
    pub const fn feature(self) -> u16 {
        self.0
    }

    /// Returns the JVMS classfile major version for this release (e.g. `52` for
    /// Java 8, `65` for Java 21, `69` for Java 25).
    ///
    /// Every constructible `ReleaseTarget` satisfies `self.0 <= MAX_FEATURE`,
    /// so the addition cannot overflow.
    #[inline]
    pub const fn classfile_major_version(self) -> u16 {
        debug_assert!(
            self.0 <= MAX_FEATURE,
            "release target feature exceeds representable classfile major range"
        );
        self.0 + CLASSFILE_MAJOR_OFFSET
    }

    /// Returns `true` if this release is within the finalized stable channel
    /// (`Java 8..=25`).
    #[inline]
    pub const fn is_stable(self) -> bool {
        self.0 >= Self::JAVA_8.0 && self.0 <= Self::MAX_STABLE.0
    }

    /// Returns `true` if this release is a Long-Term Support (LTS) release.
    #[inline]
    pub const fn is_lts(self) -> bool {
        matches!(self.0, 8 | 11 | 17 | 21 | 25)
    }
}

impl FromStr for ReleaseTarget {
    type Err = InvalidReleaseTargetError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        let normalized = trimmed.strip_prefix("1.").unwrap_or(trimmed);
        let feature = normalized
            .parse::<u16>()
            .map_err(|_| InvalidReleaseTargetError::Parse {
                input: s.to_owned(),
            })?;
        // Reject non-legacy "1.17" style strings; only "1.7" and "1.8" use the 1.x scheme.
        if trimmed.starts_with("1.") && feature > 8 {
            return Err(InvalidReleaseTargetError::Parse {
                input: s.to_owned(),
            });
        }
        Self::try_new(feature)
    }
}

impl fmt::Display for ReleaseTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Specification channel isolating finalized JLS/JVMS versions from experimental
/// early-access previews (such as Project Valhalla EA builds).
///
/// Every bytecode decoder, stub cache, and build action key must incorporate
/// `SpecChannel` into its namespace so draft preview encodings never pollute
/// the stable channel.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum SpecChannel {
    /// Finalized JLS/JVMS specification channel (Java 8–25 LTS).
    #[default]
    Stable,
    /// Isolated experimental preview channel tied to an explicit profile and EA build.
    Experimental(ExperimentalChannel),
}

/// Validated payload for [`SpecChannel::Experimental`].
///
/// Fields stay private so malformed segments cannot bypass
/// [`SpecChannel::experimental`] or serde validation.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ExperimentalChannel {
    profile: String,
    build_id: String,
}

impl ExperimentalChannel {
    /// Logical preview profile name (for example `"valhalla"`).
    #[inline]
    pub fn profile(&self) -> &str {
        &self.profile
    }

    /// Exact early-access build identifier (for example `"jdk-29-valhalla-ea+12"`).
    #[inline]
    pub fn build_id(&self) -> &str {
        &self.build_id
    }

    fn try_new(profile: String, build_id: String) -> Result<Self, InvalidSpecChannelError> {
        if !is_valid_channel_segment(&profile) {
            return Err(InvalidSpecChannelError::InvalidProfile { profile });
        }
        if !is_valid_channel_segment(&build_id) {
            return Err(InvalidSpecChannelError::InvalidBuildId { build_id });
        }
        Ok(Self { profile, build_id })
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for ExperimentalChannel {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(serde::Deserialize)]
        struct RawExperimentalChannel {
            profile: String,
            build_id: String,
        }

        let raw = <RawExperimentalChannel as serde::Deserialize>::deserialize(deserializer)?;
        Self::try_new(raw.profile, raw.build_id).map_err(serde::de::Error::custom)
    }
}

impl SpecChannel {
    /// Creates a validated [`SpecChannel::Experimental`].
    ///
    /// Both `profile` and `build_id` must be non-empty, contain no whitespace,
    /// and contain no `':'` or `'/'` path/namespace separators.
    ///
    /// # Errors
    ///
    /// Returns [`InvalidSpecChannelError`] if `profile` or `build_id` is empty
    /// or contains forbidden separator characters.
    pub fn experimental(
        profile: impl Into<String>,
        build_id: impl Into<String>,
    ) -> Result<Self, InvalidSpecChannelError> {
        ExperimentalChannel::try_new(profile.into(), build_id.into()).map(Self::Experimental)
    }

    /// Returns `true` if this is the [`SpecChannel::Stable`] channel.
    #[inline]
    pub const fn is_stable(&self) -> bool {
        matches!(self, Self::Stable)
    }

    /// Returns a deterministic cache namespace string separating stable and
    /// experimental artifacts.
    pub fn cache_namespace(&self) -> Cow<'_, str> {
        match self {
            Self::Stable => Cow::Borrowed("stable"),
            Self::Experimental(channel) => Cow::Owned(format!(
                "experimental:{}:{}",
                channel.profile, channel.build_id
            )),
        }
    }

    /// Feeds this specification channel canonically into a [`DigestHasher`].
    pub fn hash_into(&self, hasher: &mut DigestHasher) {
        match self {
            Self::Stable => {
                hasher.update_u8(0);
            }
            Self::Experimental(channel) => {
                hasher.update_u8(1);
                hasher.update_str(&channel.profile);
                hasher.update_str(&channel.build_id);
            }
        }
    }
}

impl fmt::Display for SpecChannel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.cache_namespace())
    }
}

fn is_valid_channel_segment(segment: &str) -> bool {
    !segment.is_empty()
        && !segment
            .chars()
            .any(|ch| ch.is_whitespace() || matches!(ch, ':' | '/' | '\\' | '\0'))
}

/// Platform API visibility mode aligned with JEP 247 (`javac --release`).
///
/// The same physical JDK installation exposes different standard library APIs
/// depending on how compilation is invoked; caching or indexing solely by
/// bytecode target version is unsound.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum PlatformApiMode {
    /// `javac --release N` where `N < host_jdk.major`.
    ///
    /// Reads historical platform stubs from `$JDK_HOME/lib/ct.sym`.
    HistoricalRelease(ReleaseTarget),
    /// `javac --release N` where `N == host_jdk.major`.
    ///
    /// Reads the host JDK's `$JDK_HOME/lib/modules` (`jimage`) while restricting
    /// observable system modules per JEP 247 (must not rely on `ct.sym` having
    /// entries for the host release itself).
    CurrentRelease(ReleaseTarget),
    /// `javac -source S -target T` without an explicit bootclasspath.
    ///
    /// Reads the full host JDK `$JDK_HOME/lib/modules` (`jimage`), so newer
    /// standard library APIs remain visible even when targeting older bytecode.
    SourceTargetOnly {
        /// Language level passed to `-source`.
        source: ReleaseTarget,
        /// Bytecode target passed to `-target`.
        target: ReleaseTarget,
    },
    /// An explicit bootclasspath overrides the host JDK platform APIs.
    ExplicitBootClasspath,
}

impl PlatformApiMode {
    /// Resolves the JEP 247 [`PlatformApiMode`] for `javac --release <target>`
    /// running on `host_jdk`.
    ///
    /// # Errors
    ///
    /// Returns [`PlatformApiError::ReleaseExceedsHostJdk`] if `target > host_jdk`.
    pub fn for_release(
        host_jdk: ReleaseTarget,
        target: ReleaseTarget,
    ) -> Result<Self, PlatformApiError> {
        if target > host_jdk {
            return Err(PlatformApiError::ReleaseExceedsHostJdk { host_jdk, target });
        }
        if target < host_jdk {
            Ok(Self::HistoricalRelease(target))
        } else {
            Ok(Self::CurrentRelease(target))
        }
    }

    /// Constructs [`PlatformApiMode::SourceTargetOnly`] for `-source` / `-target`
    /// compilation without an explicit bootclasspath.
    ///
    /// # Errors
    ///
    /// Returns [`PlatformApiError::SourceExceedsTarget`] if `source > target`.
    pub fn for_source_target(
        source: ReleaseTarget,
        target: ReleaseTarget,
    ) -> Result<Self, PlatformApiError> {
        if source > target {
            return Err(PlatformApiError::SourceExceedsTarget {
                source_release: source,
                target_release: target,
            });
        }
        Ok(Self::SourceTargetOnly { source, target })
    }

    /// Returns `true` if this mode resolves platform classes from `$JDK_HOME/lib/ct.sym`.
    #[inline]
    pub const fn uses_ct_sym(self) -> bool {
        matches!(self, Self::HistoricalRelease(_))
    }

    /// Returns `true` if this mode resolves platform classes from the host JDK's
    /// `$JDK_HOME/lib/modules` (`jimage`).
    #[inline]
    pub const fn uses_host_jimage(self) -> bool {
        matches!(
            self,
            Self::CurrentRelease(_) | Self::SourceTargetOnly { .. }
        )
    }

    /// Feeds this platform API mode canonically into a [`DigestHasher`].
    pub fn hash_into(self, hasher: &mut DigestHasher) {
        match self {
            Self::HistoricalRelease(release) => {
                hasher.update_u8(0);
                hasher.update_u16(release.feature());
            }
            Self::CurrentRelease(release) => {
                hasher.update_u8(1);
                hasher.update_u16(release.feature());
            }
            Self::SourceTargetOnly { source, target } => {
                hasher.update_u8(2);
                hasher.update_u16(source.feature());
                hasher.update_u16(target.feature());
            }
            Self::ExplicitBootClasspath => {
                hasher.update_u8(3);
            }
        }
    }
}

impl fmt::Display for PlatformApiMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HistoricalRelease(release) => write!(f, "--release {release} (ct.sym)"),
            Self::CurrentRelease(release) => write!(f, "--release {release} (host jimage)"),
            Self::SourceTargetOnly { source, target } => {
                write!(f, "-source {source} -target {target} (host jimage)")
            }
            Self::ExplicitBootClasspath => f.write_str("explicit bootclasspath"),
        }
    }
}
