use std::collections::{BTreeMap, BTreeSet};

use crate::ReleasePin;

/// Check the complete set of independently verified releases across all registries.
/// This neither fetches prerequisites nor orders or authorizes releases.
///
/// # Errors
/// Rejects invalid evidence, repeated repositories, release or asset IDs,
/// missing or mismatched prerequisites and dependency cycles.
pub fn validate_release_set<'a>(
    pins: impl IntoIterator<Item = &'a ReleasePin>,
) -> Result<(), String> {
    let mut repositories = BTreeMap::new();
    let mut repository_ids = BTreeSet::new();
    let mut release_ids = BTreeSet::new();
    let mut asset_ids = BTreeSet::new();
    for pin in pins {
        let name = pin.repository.to_ascii_lowercase();
        if repositories.insert(name, pin).is_some() || !repository_ids.insert(pin.repository_id) {
            return Err(format!(
                "duplicate GitHub repository {} (ID {})",
                pin.repository, pin.repository_id
            ));
        }
        if !release_ids.insert(pin.release_id) {
            return Err(format!("duplicate GitHub release ID {}", pin.release_id));
        }
        pin.validate(&mut asset_ids)
            .map_err(|error| format!("{}:{}: {error}", pin.repository, pin.tag))?;
    }
    validate_prerequisites(&repositories)
}

fn validate_prerequisites(repositories: &BTreeMap<String, &ReleasePin>) -> Result<(), String> {
    let mut visited = BTreeSet::new();
    for &root in repositories.values() {
        if !visited.insert(root.repository_id) {
            continue;
        }
        // Suspend each release at its next prerequisite until the child finishes.
        let mut active = BTreeSet::from([root.repository_id]);
        let mut stack = vec![(root, root.manifest.dependencies.iter().flatten())];
        while let Some((pin, dependencies)) = stack.last_mut() {
            let Some(dep) = dependencies.next() else {
                let _ = active.remove(&pin.repository_id);
                let _ = stack.pop();
                continue;
            };
            let Some(&target) = repositories.get(&dep.repository.to_ascii_lowercase()) else {
                return Err(format!(
                    "{}:{} requires missing prerequisite {}:{}",
                    pin.repository, pin.tag, dep.repository, dep.tag
                ));
            };
            if target.tag != dep.tag {
                return Err(format!(
                    "{}:{} requires {}:{}, found tag {}",
                    pin.repository, pin.tag, dep.repository, dep.tag, target.tag
                ));
            }
            if active.contains(&target.repository_id) {
                return Err(format!(
                    "release dependency cycle: {}:{} requires {}:{}",
                    pin.repository, pin.tag, target.repository, target.tag
                ));
            }
            if visited.insert(target.repository_id) {
                let _ = active.insert(target.repository_id);
                stack.push((target, target.manifest.dependencies.iter().flatten()));
            }
        }
    }
    Ok(())
}
