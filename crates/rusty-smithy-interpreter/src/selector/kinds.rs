//! Conservative selector reachability for optional trait applications.
//! Compute each subtree once for all starting kinds, without reading traits.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use super::{Selector, Step, graph, is_kind};

// Keep the container when traversing to a member and back.
pub(super) type Kind = (&'static str, Option<&'static str>);

pub(super) static DATA_KINDS: LazyLock<BTreeSet<&str>> = LazyLock::new(|| {
    crate::prelude::SHAPES
        .iter()
        .map(|shape| shape.kind)
        .chain(["list", "map", "structure", "union", "enum", "intEnum"])
        .filter(|kind| is_kind(kind, "dataType"))
        .collect()
});

static KINDS: LazyLock<Vec<Kind>> = LazyLock::new(|| {
    let mut kinds = Vec::new();
    for kind in DATA_KINDS
        .iter()
        .copied()
        .chain(["operation", "resource", "service"])
    {
        kinds.push((kind, None));
        if is_kind(kind, "aggregateType") || matches!(kind, "enum" | "intEnum") {
            kinds.push(("member", Some(kind)));
        }
    }
    assert!(kinds.len() <= u64::BITS as usize);
    kinds
});

static EDGES: LazyLock<Vec<(usize, &str, usize)>> = LazyLock::new(|| graph::kind_edges(&KINDS));

// One row per starting kind. Even a path back to the same kind need not
// reach the original vertex. Only guaranteed identity can disprove :not.
#[derive(Clone, Copy, Default)]
struct Row {
    ends: u64,
    identity: bool,
}

impl Row {
    fn filter(i: usize, result: Option<bool>) -> Self {
        Self {
            ends: if result == Some(false) { 0 } else { 1 << i },
            identity: result == Some(true),
        }
    }
}

pub(super) fn outputs(rule: &Selector<'_>) -> BTreeSet<Kind> {
    let ends = destinations(&paths(rule));
    KINDS
        .iter()
        .enumerate()
        .filter_map(|(i, &kind)| (ends & (1 << i) != 0).then_some(kind))
        .collect()
}

fn destinations(rows: &[Row]) -> u64 {
    rows.iter().fold(0, |ends, row| ends | row.ends)
}

fn paths(rule: &Selector<'_>) -> Vec<Row> {
    let mut rows: Vec<_> = (0..KINDS.len())
        .map(|i| Row::filter(i, Some(true)))
        .collect();
    for step in &rule.steps {
        let next = transitions(step);
        for (i, row) in rows.iter_mut().enumerate() {
            let mut via = row.ends;
            row.ends = 0;
            while via != 0 {
                row.ends |= next[via.trailing_zeros() as usize].ends;
                via &= via - 1;
            }
            row.identity &= next[i].identity;
        }
    }
    rows
}

fn transitions(step: &Step<'_>) -> Vec<Row> {
    match step {
        Step::Type(name) => KINDS
            .iter()
            .enumerate()
            .map(|(i, (kind, _))| Row::filter(i, Some(is_kind(kind, name))))
            .collect(),
        Step::Attribute(_) => (0..KINDS.len()).map(|i| Row::filter(i, None)).collect(),
        Step::Store(..) => (0..KINDS.len())
            .map(|i| Row::filter(i, Some(true)))
            .collect(),
        // The kind alone does not identify the captured vertices.
        Step::Get(_) => vec![
            Row {
                ends: u64::MAX >> (u64::BITS as usize - KINDS.len()),
                identity: false,
            };
            KINDS.len()
        ],
        Step::Test(args) => predicate(union(args.iter().map(|arg| &arg.selector)), false, false),
        Step::In(arg) => predicate(paths(&arg.selector), true, false),
        Step::Not(arg) => predicate(paths(&arg.selector), false, true),
        Step::Union(arms) => union(arms.iter()),
        Step::Root(_, arg, _) => {
            let ends = destinations(&paths(arg));
            vec![
                Row {
                    ends,
                    identity: false
                };
                KINDS.len()
            ]
        }
        Step::Neighbor(reverse, labels) => neighbors(*reverse, labels),
        Step::Closure => closure(neighbors(false, &[])),
        Step::Recursive(arg, _) => closure(paths(arg)),
        Step::TopDown(_) => {
            let mut rows = neighbors(false, &["resource", "operation"]);
            for (i, row) in rows.iter_mut().enumerate() {
                if is_kind(KINDS[i].0, "serviceType") {
                    row.ends |= 1 << i;
                }
            }
            rows
        }
    }
}

fn predicate(mut rows: Vec<Row>, membership: bool, negated: bool) -> Vec<Row> {
    for (i, row) in rows.iter_mut().enumerate() {
        let possible = if membership {
            row.ends & (1 << i) != 0
        } else {
            row.ends != 0
        };
        let matched = if row.identity {
            Some(true)
        } else if possible {
            None
        } else {
            Some(false)
        };
        *row = Row::filter(i, matched.map(|yes| yes != negated));
    }
    rows
}

fn union<'a, 's>(arms: impl Iterator<Item = &'s Selector<'a>>) -> Vec<Row>
where
    'a: 's,
{
    let mut rows = vec![Row::default(); KINDS.len()];
    for arm in arms {
        for (row, other) in rows.iter_mut().zip(paths(arm)) {
            row.ends |= other.ends;
            row.identity |= other.identity;
        }
    }
    rows
}

fn neighbors(reverse: bool, labels: &[&str]) -> Vec<Row> {
    let mut rows = vec![Row::default(); KINDS.len()];
    for &(source, label, target) in EDGES.iter() {
        let (from, to) = if reverse {
            (target, source)
        } else {
            (source, target)
        };
        if graph::is_selected_label(KINDS[from].0, label, labels) {
            rows[from].ends |= 1 << to;
        }
        if label == "resource" && labels.contains(&"bound") {
            rows[target].ends |= 1 << source;
        }
    }
    rows
}

// Positive transitive closure over kinds, including cycles but no empty path.
fn closure(mut rows: Vec<Row>) -> Vec<Row> {
    for i in 0..rows.len() {
        let ends = rows[i].ends;
        for row in &mut rows {
            if row.ends & (1 << i) != 0 {
                row.ends |= ends;
            }
        }
    }
    rows
}
