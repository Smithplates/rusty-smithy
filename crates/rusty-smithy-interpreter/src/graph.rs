use std::collections::{HashMap, HashSet};

pub(super) fn visit_components<'a>(
    edges: &HashMap<&'a str, Vec<&'a str>>,
    visit: impl FnMut(&[&'a str], bool),
) {
    let mut reverse: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut visited = HashSet::new();
    let mut finished = Vec::new();
    let mut stack = Vec::new();
    let mut roots: Vec<_> = edges.keys().copied().collect();
    roots.sort_unstable();
    for root in roots {
        stack.push((root, false));
        while let Some((id, leaving)) = stack.pop() {
            if leaving {
                finished.push(id);
            } else if visited.insert(id) {
                stack.push((id, true));
                if let Some(children) = edges.get(id) {
                    for &child in children {
                        reverse.entry(child).or_default().push(id);
                        stack.push((child, false));
                    }
                }
            }
        }
    }
    visit_reverse(&finished, &reverse, visited, visit);
}

// The reverse pass of Kosaraju's algorithm visits one component at a time.
pub(super) fn visit_reverse<'a>(
    finished: &[&'a str],
    reverse: &HashMap<&'a str, Vec<&'a str>>,
    mut unvisited: HashSet<&'a str>,
    mut visit: impl FnMut(&[&'a str], bool),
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
        let cyclic =
            component.len() > 1 || reverse.get(root).is_some_and(|next| next.contains(&root));
        visit(&component, cyclic);
    }
}
