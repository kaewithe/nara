//! Recursive dependency resolution for AUR packages.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use anyhow::{bail, Context, Result};

use crate::aur::{AurClient, AurPackage};
use crate::deps::{compare, DepSpec};
use crate::pacman::PacmanDb;

#[derive(Debug, Clone)]
pub struct AurPlan {
    /// One representative package per package base, in build order.
    pub build_order: Vec<AurPackage>,
    /// Every resolved AUR package, keyed by package name.
    pub packages: BTreeMap<String, AurPackage>,
    /// Repository packages that must be installed as build dependencies.
    pub repo_deps: BTreeSet<String>,
    /// AUR packages the user explicitly requested.
    pub explicit: BTreeSet<String>,
    /// Explicit targets that were already installed and current.
    pub up_to_date: Vec<String>,
    pub warnings: Vec<String>,
}

/// Resolve an AUR dependency graph starting from the requested packages.
pub fn resolve(
    db: &PacmanDb,
    aur: &AurClient,
    targets: &[DepSpec],
    rebuild: bool,
) -> Result<AurPlan> {
    if targets.is_empty() {
        return Ok(AurPlan {
            build_order: Vec::new(),
            packages: BTreeMap::new(),
            repo_deps: BTreeSet::new(),
            explicit: BTreeSet::new(),
            up_to_date: Vec::new(),
            warnings: Vec::new(),
        });
    }

    let target_names: Vec<String> = targets.iter().map(|target| target.name.clone()).collect();
    let mut nodes: BTreeMap<String, AurPackage> = BTreeMap::new();
    let mut explicit = BTreeSet::new();
    let mut up_to_date = Vec::new();
    let mut to_process = Vec::new();
    let mut queried = BTreeSet::new();

    let initial = aur.info(&target_names)?;
    for target in targets {
        let pkg = initial.get(&target.name).with_context(|| {
            format!(
                "{} was not found in the AUR; check the name or use `nara search`",
                target.name
            )
        })?;
        if !target.matches_version(&pkg.version) {
            bail!(
                "{} requires version {}, but the AUR has {}",
                target.name,
                target,
                pkg.version
            );
        }
        if !rebuild {
            if let Some(installed) = db.installed(&pkg.name) {
                if compare(&installed.version, &pkg.version).is_ge() {
                    up_to_date.push(pkg.name.clone());
                    continue;
                }
            }
        }
        explicit.insert(pkg.name.clone());
        nodes.insert(pkg.name.clone(), pkg.clone());
        to_process.push(pkg.name.clone());
        queried.insert(pkg.name.clone());
    }

    let mut edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut repo_deps = BTreeSet::new();
    let mut unresolved: Vec<(String, DepSpec)> = Vec::new();
    let mut pending: BTreeSet<String> = BTreeSet::new();

    loop {
        // Dependencies that could not be resolved earlier may now be satisfied
        // by packages fetched in a previous round.
        let mut still_unresolved = Vec::new();
        for (from, dep) in std::mem::take(&mut unresolved) {
            if let Some(provider) = find_provider(&nodes, &dep) {
                add_edge(&mut edges, &nodes, &from, &provider);
            } else if db.installed_satisfier(&dep.to_string()).is_some() {
                // Already installed and satisfies the constraint.
            } else if let Some(repo) = db.repo_satisfier(&dep.to_string()) {
                repo_deps.insert(repo.name);
            } else if queried.insert(dep.name.clone()) {
                pending.insert(dep.name.clone());
            } else {
                still_unresolved.push((from, dep));
            }
        }
        unresolved = still_unresolved;

        for name in std::mem::take(&mut to_process) {
            let Some(pkg) = nodes.get(&name).cloned() else {
                continue;
            };
            for raw in pkg.build_depends() {
                let dep = raw
                    .parse::<DepSpec>()
                    .with_context(|| format!("invalid dependency {raw:?} in {}", pkg.name))?;
                if dep.name.is_empty() {
                    continue;
                }
                if let Some(provider) = find_provider(&nodes, &dep) {
                    add_edge(&mut edges, &nodes, &name, &provider);
                } else if db.installed_satisfier(&dep.to_string()).is_some() {
                    // Satisfied by the base system.
                } else if let Some(repo) = db.repo_satisfier(&dep.to_string()) {
                    repo_deps.insert(repo.name);
                } else if queried.insert(dep.name.clone()) {
                    pending.insert(dep.name.clone());
                } else {
                    unresolved.push((name.clone(), dep));
                }
            }
        }

        if pending.is_empty() {
            if to_process.is_empty() {
                break;
            }
            continue;
        }

        let names: Vec<String> = pending.iter().cloned().collect();
        let fetched = aur.info(&names)?;
        let mut discovered = Vec::new();
        for name in &names {
            if let Some(pkg) = fetched.get(name) {
                if !nodes.contains_key(name) {
                    nodes.insert(name.clone(), pkg.clone());
                    discovered.push(name.clone());
                }
            } else {
                bail!("dependency {name:?} was not found in the AUR");
            }
        }
        to_process.extend(discovered);
    }

    if !unresolved.is_empty() {
        use std::fmt::Write as _;
        let mut message = String::from("unresolved dependencies:\n");
        for (from, dep) in &unresolved {
            let _ = writeln!(message, "  {from} requires {dep}");
        }
        bail!("{message}");
    }

    let order = topo_sort(&nodes, &edges)?;

    let mut build_order = Vec::new();
    let mut seen_bases = BTreeSet::new();
    for name in order {
        let pkg = &nodes[&name];
        if seen_bases.insert(pkg.base().to_owned()) {
            build_order.push(pkg.clone());
        }
    }

    let warnings = collect_warnings(db, &nodes);

    Ok(AurPlan {
        build_order,
        packages: nodes,
        repo_deps,
        explicit,
        up_to_date,
        warnings,
    })
}

fn find_provider(nodes: &BTreeMap<String, AurPackage>, dep: &DepSpec) -> Option<String> {
    if let Some(pkg) = nodes.get(&dep.name) {
        if dep.matches_version(&pkg.version) {
            return Some(dep.name.clone());
        }
    }
    for (name, pkg) in nodes {
        if dep.satisfied_by(name, &pkg.version, &pkg.provides) {
            return Some(name.clone());
        }
    }
    None
}

fn add_edge(
    edges: &mut BTreeMap<String, BTreeSet<String>>,
    nodes: &BTreeMap<String, AurPackage>,
    from: &str,
    to: &str,
) {
    if from == to {
        return;
    }
    if let (Some(a), Some(b)) = (nodes.get(from), nodes.get(to)) {
        if a.base() == b.base() {
            return;
        }
    }
    edges
        .entry(from.to_owned())
        .or_default()
        .insert(to.to_owned());
}

fn topo_sort(
    nodes: &BTreeMap<String, AurPackage>,
    edges: &BTreeMap<String, BTreeSet<String>>,
) -> Result<Vec<String>> {
    let mut indegree: BTreeMap<String, usize> =
        nodes.keys().map(|name| (name.clone(), 0)).collect();
    let mut dependents: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for (from, deps) in edges {
        if !nodes.contains_key(from) {
            continue;
        }
        for to in deps {
            if !nodes.contains_key(to) {
                continue;
            }
            let entry = dependents.entry(to.clone()).or_default();
            if entry.insert(from.clone()) {
                *indegree.get_mut(from).expect("known package") += 1;
            }
        }
    }

    let mut ready: VecDeque<String> = indegree
        .iter()
        .filter(|(_, degree)| **degree == 0)
        .map(|(name, _)| name.clone())
        .collect();
    let mut order = Vec::with_capacity(nodes.len());

    while let Some(name) = ready.pop_front() {
        if let Some(children) = dependents.get(&name) {
            for child in children {
                let degree = indegree.get_mut(child).expect("known package");
                *degree -= 1;
                if *degree == 0 {
                    ready.push_back(child.clone());
                }
            }
        }
        order.push(name);
    }

    if order.len() != nodes.len() {
        let cycle: Vec<&str> = nodes
            .keys()
            .filter(|name| !order.contains(name))
            .map(String::as_str)
            .collect();
        bail!(
            "dependency cycle detected between AUR packages: {}",
            cycle.join(", ")
        );
    }

    Ok(order)
}

fn collect_warnings(db: &PacmanDb, nodes: &BTreeMap<String, AurPackage>) -> Vec<String> {
    let mut warnings = Vec::new();
    let mut seen_bases = BTreeSet::new();
    for pkg in nodes.values() {
        if !seen_bases.insert(pkg.base().to_owned()) {
            continue;
        }
        if pkg.is_out_of_date() {
            warnings.push(format!("{} is flagged out-of-date on the AUR", pkg.name));
        }
        if pkg.is_orphaned() {
            warnings.push(format!("{} is orphaned on the AUR", pkg.name));
        }
        for conflict in &pkg.conflicts {
            if db.installed_satisfier(conflict).is_some() {
                warnings.push(format!(
                    "{} conflicts with an installed package ({conflict})",
                    pkg.name
                ));
            }
        }
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(name: &str, base: &str, version: &str, depends: &[&str]) -> AurPackage {
        AurPackage {
            name: name.to_owned(),
            package_base: base.to_owned(),
            version: version.to_owned(),
            description: None,
            url: None,
            votes: 0,
            popularity: 0.0,
            out_of_date: None,
            maintainer: Some("test".to_owned()),
            last_modified: 0,
            url_path: String::new(),
            depends: depends.iter().map(|dep| (*dep).to_owned()).collect(),
            make_depends: Vec::new(),
            check_depends: Vec::new(),
            opt_depends: Vec::new(),
            provides: Vec::new(),
            conflicts: Vec::new(),
            replaces: Vec::new(),
            groups: Vec::new(),
            licenses: Vec::new(),
            keywords: Vec::new(),
        }
    }

    #[test]
    fn topological_order_puts_dependencies_first() {
        let mut nodes = BTreeMap::new();
        nodes.insert("app".to_owned(), package("app", "app", "1", &["lib>=2"]));
        nodes.insert("lib".to_owned(), package("lib", "lib", "2", &[]));
        let mut edges = BTreeMap::new();
        edges.insert("app".to_owned(), BTreeSet::from(["lib".to_owned()]));

        let order = topo_sort(&nodes, &edges).unwrap();
        assert_eq!(order, vec!["lib".to_owned(), "app".to_owned()]);
    }

    #[test]
    fn detects_cycles() {
        let mut nodes = BTreeMap::new();
        nodes.insert("a".to_owned(), package("a", "a", "1", &[]));
        nodes.insert("b".to_owned(), package("b", "b", "1", &[]));
        let mut edges = BTreeMap::new();
        edges.insert("a".to_owned(), BTreeSet::from(["b".to_owned()]));
        edges.insert("b".to_owned(), BTreeSet::from(["a".to_owned()]));
        assert!(topo_sort(&nodes, &edges).is_err());
    }

    #[test]
    fn split_packages_share_build_base() {
        let mut nodes = BTreeMap::new();
        nodes.insert("foo".to_owned(), package("foo", "foo-base", "1", &[]));
        nodes.insert(
            "foo-docs".to_owned(),
            package("foo-docs", "foo-base", "1", &[]),
        );
        let order = topo_sort(&nodes, &BTreeMap::new()).unwrap();
        let mut bases = BTreeSet::new();
        let mut built = 0;
        for name in order {
            if bases.insert(nodes[&name].base().to_owned()) {
                built += 1;
            }
        }
        assert_eq!(built, 1);
    }

    #[test]
    fn provider_resolution_matches_provides() {
        let mut nodes = BTreeMap::new();
        let mut pkg = package("bar", "bar", "3", &[]);
        pkg.provides = vec!["libfoo=3".to_owned()];
        nodes.insert("bar".to_owned(), pkg);
        let dep: DepSpec = "libfoo>=2".parse().unwrap();
        assert_eq!(find_provider(&nodes, &dep).as_deref(), Some("bar"));
    }
}
