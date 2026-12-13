use std::{collections::BTreeMap, fmt};

use jux_maven::{
    ArtifactCoord, EffectivePomResolver, ExclusionPattern, GroupArtifact, MavenError, MavenVersion,
    VersionConstraint,
};
use pubgrub::{
    DefaultStringReporter, Dependencies, DependencyProvider, Map, PackageResolutionStatistics,
    PubGrubError, Ranges, Reporter,
};

use crate::{Dependency, ResolveError};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Package {
    Root,
    Artifact(GroupArtifact, Vec<ExclusionPattern>),
    Constraint(GroupArtifact),
    Capability(GroupArtifact),
}

impl fmt::Display for Package {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Root => f.write_str("workspace"),
            Self::Artifact(ga, _) => ga.fmt(f),
            Self::Constraint(ga) => write!(f, "version constraint for {ga}"),
            Self::Capability(ga) => write!(f, "capability {ga}"),
        }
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

fn constrain(requirements: &mut Requirements, package: Package, range: Ranges<Choice>) {
    requirements
        .entry(package)
        .and_modify(|previous| *previous = previous.intersection(&range))
        .or_insert(range);
}

fn identity(dep: &jux_maven::Dependency) -> GroupArtifact {
    GroupArtifact {
        group: dep.group.clone(),
        artifact: dep.artifact.clone(),
    }
}

struct Provider<'a> {
    poms: &'a EffectivePomResolver<'a>,
    roots: &'a [Dependency],
    management: &'a [jux_maven::Dependency],
    compile: bool,
}

impl Provider<'_> {
    fn constraint(&self, dep: &jux_maven::Dependency) -> Result<Ranges<Choice>, MavenError> {
        let text = dep.version.as_deref().ok_or_else(|| {
            MavenError::Invalid(format!(
                "missing version for {}:{}",
                dep.group, dep.artifact
            ))
        })?;
        if !text.starts_with(['[', '(', '^', '~']) {
            return Ok(Ranges::singleton(Choice::Version(text.parse()?)));
        }
        let constraint: VersionConstraint = text.parse()?;
        let mut range = Ranges::empty();
        for version in self.poms.repository().versions(&identity(dep))? {
            let version: MavenVersion = version.parse()?;
            if constraint.contains(&version) {
                range = range.union(&Ranges::singleton(Choice::Version(version)));
            }
        }
        Ok(range)
    }

    fn constraints(
        &self,
        deps: impl IntoIterator<Item = jux_maven::Dependency>,
        managed: bool,
        inherited: &[ExclusionPattern],
    ) -> Result<Requirements, MavenError> {
        let mut requirements = Map::default();
        for mut dep in deps {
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
                && let Some(override_dep) = self.management.iter().find(|m| {
                    m.group == dep.group
                        && m.artifact == dep.artifact
                        && m.classifier == dep.classifier
                        && m.kind.as_deref().unwrap_or("jar")
                            == dep.kind.as_deref().unwrap_or("jar")
                })
            {
                if override_dep.version.is_some() {
                    dep.version.clone_from(&override_dep.version);
                }
                if !override_dep.exclusions.is_empty() {
                    dep.exclusions.clone_from(&override_dep.exclusions);
                }
            }
            let range = self.constraint(&dep)?;
            let ga = identity(&dep);
            let exclusions = crate::solver::extend_exclusions(inherited.to_vec(), dep.exclusions);
            constrain(&mut requirements, Package::Artifact(ga, exclusions), range);
        }
        Ok(requirements)
    }

    fn component(
        &self,
        ga: &GroupArtifact,
        version: &MavenVersion,
        inherited: &[ExclusionPattern],
    ) -> Result<Requirements, MavenError> {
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
        let (dependencies, constraints, capabilities) =
            crate::solver::gradle_variant(self.poms.repository(), &coord, self.compile)?
                .map_or_else(
                    || (pom.dependencies, Vec::new(), Vec::new()),
                    |variant| {
                        (
                            variant.dependencies,
                            variant.constraints,
                            variant.capabilities,
                        )
                    },
                );
        let mut requirements = self.constraints(dependencies, true, inherited)?;
        // A constraint must not install an artifact. An installed artifact pins the
        // corresponding virtual package to its own version; otherwise absence is valid.
        constrain(
            &mut requirements,
            Package::Constraint(ga.clone()),
            Ranges::singleton(Choice::Version(version.clone())),
        );
        for dep in constraints.into_iter().filter(|dep| dep.version.is_some()) {
            let range = self
                .constraint(&dep)?
                .union(&Ranges::singleton(Choice::Absent));
            constrain(
                &mut requirements,
                Package::Constraint(identity(&dep)),
                range,
            );
        }
        for cap in capabilities {
            let capability = GroupArtifact {
                group: cap.group,
                artifact: cap.name,
            };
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
        let (Package::Artifact(ga, _) | Package::Constraint(ga)) = package else {
            return Ok(None);
        };
        let mut versions = self
            .poms
            .repository()
            .versions(ga)?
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
                self.constraints(roots, false, &[])?
            }
            (Package::Artifact(ga, inherited), Choice::Version(version)) => {
                self.component(ga, version, inherited)?
            }
            _ => Requirements::default(),
        };
        Ok(Dependencies::Available(requirements))
    }
}

pub(crate) fn solve(
    poms: &EffectivePomResolver<'_>,
    roots: &[Dependency],
    management: &[jux_maven::Dependency],
    compile: bool,
) -> Result<BTreeMap<String, String>, ResolveError> {
    let provider = Provider {
        poms,
        roots,
        management,
        compile,
    };
    match pubgrub::resolve(&provider, Package::Root, Choice::Absent) {
        Ok(solution) => Ok(solution
            .into_iter()
            .filter_map(|(package, choice)| {
                if let (Package::Artifact(ga, _), Choice::Version(version)) = (package, choice) {
                    Some((ga.to_string(), version.to_string()))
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
