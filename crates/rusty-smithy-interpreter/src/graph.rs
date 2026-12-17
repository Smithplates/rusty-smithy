use std::collections::{HashMap, HashSet};

// The reverse pass of Kosaraju's algorithm visits one component at a time.
pub(super) fn add_cyclic_nodes<'a>(
    finished: &[&'a str],
    reverse: &HashMap<&'a str, Vec<&'a str>>,
    mut unvisited: HashSet<&'a str>,
    cyclic: &mut impl Extend<&'a str>,
    should_report: impl Fn(&str) -> bool,
) {
    let mut component = Vec::new();
    let mut pending = Vec::new();
    for &root in finished.iter().rev() {
        if !unvisited.contains(root) {
            continue;
        }
        component.clear();
        pending.push(root);
        while let Some(id) = pending.pop() {
            if unvisited.remove(id) {
                component.push(id);
                if let Some(parents) = reverse.get(id) {
                    pending.extend(parents);
                }
            }
        }
        if component.len() > 1 || reverse.get(root).is_some_and(|next| next.contains(&root)) {
            cyclic.extend(component.iter().copied().filter(|id| should_report(id)));
        }
    }
}
