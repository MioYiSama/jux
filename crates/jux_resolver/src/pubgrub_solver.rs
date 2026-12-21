use std::{collections::BTreeMap, fmt, ops::Bound};

use jux_maven::{
    ArtifactCoord, EffectivePomResolver, ExclusionPattern, GroupArtifact, MavenError, MavenVersion,
    VersionConstraint,
};
use pubgrub::{
    DefaultStringReporter, Dependencies, DependencyProvider, Map, PackageResolutionStatistics,
    PubGrubError, Ranges, Reporter,
};

use crate::solver::{GradleEdge, GradleVersionMode};
use crate::{Dependency, ResolveError};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Package {
    Root,
    Artifact(ArtifactIdentity, Vec<ExclusionPattern>),
    Constraint(ArtifactIdentity),
    Capability(GroupArtifact),
}

impl fmt::Display for Package {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Root => f.write_str("workspace"),
            Self::Artifact(identity, _) => identity.fmt(f),
            Self::Constraint(identity) => write!(f, "version constraint for {identity}"),
            Self::Capability(ga) => write!(f, "capability {ga}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct ArtifactIdentity {
    group: String,
    artifact: String,
    kind: String,
    classifier: String,
}

impl ArtifactIdentity {
    fn from_dep(dep: &jux_maven::Dependency) -> Self {
        let (group, artifact, kind, classifier) = dep.management_key();
        Self {
            group: group.to_owned(),
            artifact: artifact.to_owned(),
            kind: kind.to_owned(),
            classifier: classifier.to_owned(),
        }
    }

    fn group_artifact(&self) -> GroupArtifact {
        GroupArtifact {
            group: self.group.clone(),
            artifact: self.artifact.clone(),
        }
    }

    fn key(&self) -> String {
        crate::solver::artifact_key(
            &self.group,
            &self.artifact,
            Some(&self.kind),
            Some(&self.classifier),
        )
    }
}

impl fmt::Display for ArtifactIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.group, self.artifact)?;
        if self.kind != "jar" || !self.classifier.is_empty() {
            write!(f, ":{}", self.kind)?;
            if !self.classifier.is_empty() {
                write!(f, ":{}", self.classifier)?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Choice {
    Absent,
    Version(MavenVersion),
    Provider(GroupArtifact),
}

impl fmt::Display for Choice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Absent => f.write_str("not installed"),
            Self::Version(version) => version.fmt(f),
            Self::Provider(ga) => ga.fmt(f),
        }
    }
}

type Requirements = Map<Package, Ranges<Choice>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VersionMode {
    Exact,
    Compatible,
}

fn constrain(requirements: &mut Requirements, package: Package, range: Ranges<Choice>) {
    requirements
        .entry(package)
        .and_modify(|previous| *previous = previous.intersection(&range))
        .or_insert(range);
}

struct Provider<'a> {
    poms: &'a EffectivePomResolver<'a>,
    roots: &'a [Dependency],
    management: &'a [jux_maven::Dependency],
    compile: bool,
    target_release: Option<u16>,
}

impl Provider<'_> {
    fn constraint(
        &self,
        dep: &jux_maven::Dependency,
        mode: VersionMode,
    ) -> Result<Ranges<Choice>, MavenError> {
        let text = dep.version.as_deref().ok_or_else(|| {
            MavenError::Invalid(format!(
                "missing version for {}:{}",
                dep.group, dep.artifact
            ))
        })?;
        if !text.starts_with(['[', '(', '^', '~']) {
            let version: MavenVersion = text.parse()?;
            let range = match mode {
                VersionMode::Exact => Ranges::singleton(Choice::Version(version)),
                VersionMode::Compatible => match compatible_upper(&version) {
                    Some(upper) => {
                        Ranges::between(Choice::Version(version), Choice::Version(upper))
                    }
                    None => Ranges::singleton(Choice::Version(version)),
                },
            };
            return Ok(range);
        }
        let constraint: VersionConstraint = text.parse()?;
        let mut range = Ranges::empty();
        for version in self
            .poms
            .repository()
            .versions(&ArtifactIdentity::from_dep(dep).group_artifact())?
        {
            let version: MavenVersion = version.parse()?;
            if constraint.contains(&version) {
                range = range.union(&Ranges::singleton(Choice::Version(version)));
            }
        }
        Ok(range)
    }

    fn constraints(
        &self,
        deps: impl IntoIterator<Item = (jux_maven::Dependency, VersionMode)>,
        managed: bool,
        inherited: &[ExclusionPattern],
    ) -> Result<Requirements, MavenError> {
        let mut requirements = Map::default();
        for (mut dep, mut mode) in deps {
            if inherited
                .iter()
                .any(|pattern| pattern.matches(&dep.group, &dep.artifact))
            {
                continue;
            }
            let scope = dep.scope.as_deref().unwrap_or("compile");
            if dep.optional
                || !matches!(scope, "compile" | "runtime")
                || self.compile && scope == "runtime"
            {
                continue;
            }
            if managed
                && let Some(override_dep) = self
                    .management
                    .iter()
                    .find(|m| m.management_key() == dep.management_key())
            {
                if override_dep.version.is_some() {
                    dep.version.clone_from(&override_dep.version);
                    mode = VersionMode::Exact;
                }
                if !override_dep.exclusions.is_empty() {
                    dep.exclusions.clone_from(&override_dep.exclusions);
                }
            }
            let range = self.constraint(&dep, mode)?;
            let identity = ArtifactIdentity::from_dep(&dep);
            let exclusions = crate::solver::extend_exclusions(inherited.to_vec(), dep.exclusions);
            constrain(
                &mut requirements,
                Package::Artifact(identity, exclusions),
                range,
            );
        }
        Ok(requirements)
    }

    fn component(
        &self,
        identity: &ArtifactIdentity,
        version: &MavenVersion,
        inherited: &[ExclusionPattern],
    ) -> Result<Requirements, MavenError> {
        let ga = identity.group_artifact();
        let mut coord = ArtifactCoord {
            group: ga.group.clone(),
            artifact: ga.artifact.clone(),
            version: version.to_string(),
        };
        let mut pom = self.poms.resolve(&coord)?;
        let mut relocations = std::collections::HashSet::new();
        while let Some(relocation) = pom.relocation {
            if !relocations.insert(coord) {
                return Err(MavenError::Invalid(format!("relocation cycle for {ga}")));
            }
            coord = relocation;
            pom = self.poms.resolve(&coord)?;
        }
        let (dependencies, constraints, capabilities) = crate::solver::gradle_variant(
            self.poms.repository(),
            &coord,
            self.compile,
            self.target_release,
        )?
        .map_or_else(
            || {
                (
                    pom.dependencies
                        .into_iter()
                        .map(|dependency| (dependency, VersionMode::Compatible))
                        .collect::<Vec<_>>(),
                    Vec::new(),
                    Vec::new(),
                )
            },
            |variant| {
                (
                    variant
                        .dependencies
                        .into_iter()
                        .map(gradle_requirement)
                        .collect::<Vec<_>>(),
                    variant
                        .constraints
                        .into_iter()
                        .map(gradle_requirement)
                        .collect::<Vec<_>>(),
                    variant.capabilities,
                )
            },
        );
        let mut requirements = self.constraints(dependencies, true, inherited)?;
        // A constraint must not install an artifact. An installed artifact pins the
        // corresponding virtual package to its own version; otherwise absence is valid.
        constrain(
            &mut requirements,
            Package::Constraint(identity.clone()),
            Ranges::singleton(Choice::Version(version.clone())),
        );
        for (dep, mode) in constraints
            .into_iter()
            .filter(|(dep, _)| dep.version.is_some())
        {
            let range = self
                .constraint(&dep, mode)?
                .union(&Ranges::singleton(Choice::Absent));
            constrain(
                &mut requirements,
                Package::Constraint(ArtifactIdentity::from_dep(&dep)),
                range,
            );
        }
        for cap in capabilities {
            let capability = GroupArtifact {
                group: cap.group,
                artifact: cap.name,
            };
            // Capability names remain group/name. They never install artifacts, and only
            // default jar artifacts query Gradle capabilities, so the provider GA suffices.
            constrain(
                &mut requirements,
                Package::Capability(capability),
                Ranges::singleton(Choice::Provider(ga.clone())),
            );
        }
        Ok(requirements)
    }
}

impl DependencyProvider for Provider<'_> {
    type P = Package;
    type V = Choice;
    type VS = Ranges<Choice>;
    type Priority = u32;
    type M = String;
    type Err = MavenError;

    fn prioritize(
        &self,
        _package: &Package,
        _range: &Self::VS,
        _stats: &PackageResolutionStatistics,
    ) -> u32 {
        0
    }

    fn choose_version(
        &self,
        package: &Package,
        range: &Self::VS,
    ) -> Result<Option<Choice>, MavenError> {
        if let Some(choice) = range.as_singleton() {
            return Ok(Some(choice.clone()));
        }
        if matches!(package, Package::Constraint(_)) && range.contains(&Choice::Absent) {
            return Ok(Some(Choice::Absent));
        }
        let (Package::Artifact(identity, _) | Package::Constraint(identity)) = package else {
            return Ok(None);
        };
        if let Some(choice) = range_candidate(range) {
            return Ok(Some(choice));
        }
        let mut versions = self
            .poms
            .repository()
            .versions(&identity.group_artifact())?
            .into_iter()
            .map(|version| version.parse::<MavenVersion>().map(Choice::Version))
            .collect::<Result<Vec<_>, _>>()?;
        versions.sort();
        Ok(versions
            .into_iter()
            .rev()
            .find(|choice| range.contains(choice)))
    }

    fn get_dependencies(
        &self,
        package: &Package,
        choice: &Choice,
    ) -> Result<Dependencies<Package, Self::VS, String>, MavenError> {
        let requirements = match (package, choice) {
            (Package::Root, _) => {
                let roots = self.roots.iter().filter_map(|d| match d {
                    Dependency::External(d) if d.scope.as_deref() != Some("system") => {
                        let mut d = d.clone();
                        d.scope = None;
                        d.optional = false;
                        Some(d)
                    }
                    Dependency::External(_) | Dependency::Module { .. } => None,
                });
                self.constraints(
                    roots.map(|dependency| (dependency, VersionMode::Exact)),
                    false,
                    &[],
                )?
            }
            (Package::Artifact(identity, inherited), Choice::Version(version)) => {
                self.component(identity, version, inherited)?
            }
            _ => Requirements::default(),
        };
        Ok(Dependencies::Available(requirements))
    }
}

fn gradle_requirement(edge: GradleEdge) -> (jux_maven::Dependency, VersionMode) {
    let mode = match edge.mode {
        GradleVersionMode::Strict => VersionMode::Exact,
        GradleVersionMode::Required => VersionMode::Compatible,
    };
    (edge.dependency, mode)
}

/// Returns the exclusive upper bound of the same-major compatibility range.
///
/// Leading numeric components follow caret semantics: `2.50.0` allows
/// `<3.0.0`, `0.2.3` allows `<0.3.0`, and `0.0.3` allows `<0.0.4`.
/// Non-numeric leading components or overflowing components return `None`.
fn compatible_upper(version: &MavenVersion) -> Option<MavenVersion> {
    let text = version.to_string();
    let mut components = Vec::new();
    for part in text.split(['.', '-']) {
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            break;
        }
        components.push(part.parse::<u64>().ok()?);
    }
    let first = *components.first()?;
    let index = if first > 0 {
        0
    } else {
        components
            .iter()
            .position(|component| *component != 0)
            .unwrap_or(components.len() - 1)
    };
    components[index] = components[index].checked_add(1)?;
    for component in &mut components[index + 1..] {
        *component = 0;
    }
    let upper = components
        .iter()
        .map(u64::to_string)
        .collect::<Vec<_>>()
        .join(".");
    upper.parse().ok()
}

fn range_candidate(range: &Ranges<Choice>) -> Option<Choice> {
    let mut segments = range.iter();
    let (start, end) = segments.next()?;
    if segments.next().is_none() {
        return match (start, end) {
            (Bound::Included(Choice::Version(version)), Bound::Excluded(Choice::Version(_))) => {
                Some(Choice::Version(version.clone()))
            }
            _ => None,
        };
    }
    let mut highest: Option<&MavenVersion> = None;
    for (start, end) in range.iter() {
        let (
            Bound::Included(Choice::Version(start_version)),
            Bound::Included(Choice::Version(end_version)),
        ) = (start, end)
        else {
            return None;
        };
        if start_version != end_version {
            return None;
        }
        if highest.is_none_or(|current| start_version > current) {
            highest = Some(start_version);
        }
    }
    highest.cloned().map(Choice::Version)
}

pub(crate) fn solve(
    poms: &EffectivePomResolver<'_>,
    roots: &[Dependency],
    management: &[jux_maven::Dependency],
    compile: bool,
    target_release: Option<u16>,
) -> Result<BTreeMap<String, String>, ResolveError> {
    let provider = Provider {
        poms,
        roots,
        management,
        compile,
        target_release,
    };
    match pubgrub::resolve(&provider, Package::Root, Choice::Absent) {
        Ok(solution) => Ok(solution
            .into_iter()
            .filter_map(|(package, choice)| {
                if let (Package::Artifact(identity, _), Choice::Version(version)) =
                    (package, choice)
                {
                    Some((identity.key(), version.to_string()))
                } else {
                    None
                }
            })
            .collect()),
        Err(PubGrubError::NoSolution(mut tree)) => {
            tree.collapse_no_versions();
            Err(ResolveError::Invalid(format!(
                "{}; adjust dependency or BOM version constraints",
                DefaultStringReporter::report(&tree)
            )))
        }
        Err(error) => Err(ResolveError::Invalid(format!(
            "dependency resolution failed: {error}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::compatible_upper;

    #[test]
    fn compatible_upper_follows_caret_boundaries() {
        let upper = |version: &str| {
            compatible_upper(&version.parse().expect("valid version"))
                .map(|upper| upper.to_string())
        };
        assert_eq!(upper("2.50.0").as_deref(), Some("3.0.0"));
        assert_eq!(upper("33.8.0-jre").as_deref(), Some("34.0.0"));
        assert_eq!(upper("4.1.115.Final").as_deref(), Some("5.0.0"));
        assert_eq!(upper("1").as_deref(), Some("2"));
        assert_eq!(upper("0.2.3").as_deref(), Some("0.3.0"));
        assert_eq!(upper("0.0.3").as_deref(), Some("0.0.4"));
        assert_eq!(upper("0.0").as_deref(), Some("0.1"));
        assert_eq!(upper("v1.2.3"), None);
    }
}
