use std::collections::{HashMap, HashSet};

// Iterative Kosaraju traversal. Only cyclic components are errors; a
// required path leading into one does not make the prefix a cycle.
pub(super) fn add_cycles<'a>(
    edges: &HashMap<&'a str, Vec<&'a str>>,
    invalid: &mut impl Extend<&'a str>,
    should_report: impl Fn(&str) -> bool,
) {
    visit_components(edges, |component, cyclic| {
        if cyclic {
            invalid.extend(component.iter().copied().filter(|id| should_report(id)));
        }
    });
}

// Components are visited in topological order.
pub(super) fn visit_components<'a>(
    edges: &HashMap<&'a str, Vec<&'a str>>,
    visit: impl FnMut(&[&'a str], bool),
) {
    let mut reverse: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut visited = HashSet::new();
    let mut finished = Vec::new();
    let mut stack = Vec::new();
    let children = |id| {
        edges
            .get(id)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .rev()
            .copied()
    };
    for &root in edges.keys() {
        if !visited.insert(root) {
            continue;
        }
        stack.push((root, children(root)));
        // Suspend each vertex at its next edge until its descendants finish.
        while let Some((id, next)) = stack.last_mut() {
            if let Some(child) = next.next() {
                reverse.entry(child).or_default().push(*id);
                if visited.insert(child) {
                    stack.push((child, children(child)));
                }
            } else {
                finished.push(*id);
                let _ = stack.pop();
            }
        }
    }
    walk_components(&finished, &reverse, visited, visit);
}

// The reverse pass of Kosaraju's algorithm visits one component at a time.
pub(super) fn walk_components<'a>(
    finished: &[&'a str],
    reverse: &HashMap<&'a str, Vec<&'a str>>,
    mut unvisited: HashSet<&'a str>,
    mut visit: impl FnMut(&[&'a str], bool),
) {
    let mut component = Vec::new();
    let mut pending = Vec::new();
    for &root in finished.iter().rev() {
        if !unvisited.remove(root) {
            continue;
        }
        component.clear();
        pending.push(root);
        while let Some(id) = pending.pop() {
            component.push(id);
            if let Some(parents) = reverse.get(id) {
                pending.extend(
                    parents
                        .iter()
                        .copied()
                        .filter(|parent| unvisited.remove(parent)),
                );
            }
        }
        let cyclic =
            component.len() > 1 || reverse.get(root).is_some_and(|next| next.contains(&root));
        visit(&component, cyclic);
    }
}
