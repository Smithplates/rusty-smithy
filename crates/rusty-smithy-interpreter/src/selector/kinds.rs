//! Conservative selector reachability for optional trait applications.
//! Compute each subtree once for all starting kinds, without reading traits.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use super::{Predicate, Selector, Step, graph, is_kind};

// A member proves its owner is nonempty. An arbitrary structure does not.
pub(super) struct Kind {
    pub name: &'static str,
    pub owner: Option<&'static str>,
    pub has_members: bool,
}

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
        let shape = Kind {
            name: kind,
            owner: None,
            has_members: false,
        };
        if is_kind(kind, "aggregateType") || matches!(kind, "enum" | "intEnum") {
            kinds.push(Kind {
                has_members: true,
                ..shape
            });
            kinds.push(Kind {
                name: "member",
                owner: Some(kind),
                has_members: false,
            });
        }
        kinds.push(shape);
    }
    assert!(kinds.len() <= u64::BITS as usize);
    kinds
});

static EDGES: LazyLock<Vec<(usize, &str, usize)>> = LazyLock::new(|| graph::kind_edges(&KINDS));

// A possible return to the same kind need not reach the original vertex.
// Guaranteed bits refer only to the input itself and its member/owner pair.
#[derive(Clone, Copy, Default)]
struct Row {
    ends: u64,
    guaranteed: u64,
}

impl Row {
    fn filter(i: usize, result: Option<bool>) -> Self {
        Self {
            ends: if result == Some(false) { 0 } else { 1 << i },
            guaranteed: if result == Some(true) { 1 << i } else { 0 },
        }
    }

    fn predicate(self, i: usize, membership: bool) -> Option<bool> {
        let mask = if membership { 1 << i } else { u64::MAX };
        if self.guaranteed & mask != 0 {
            Some(true)
        } else {
            (self.ends & mask == 0).then_some(false)
        }
    }

    fn extend(&mut self, other: Self) {
        self.ends |= other.ends;
        self.guaranteed |= other.guaranteed;
    }

    fn then(self, next: &[Self]) -> Self {
        let mut result = Self::default();
        let mut via = self.ends;
        while via != 0 {
            let i = via.trailing_zeros() as usize;
            result.ends |= next[i].ends;
            if self.guaranteed & (1 << i) != 0 {
                result.guaranteed |= next[i].guaranteed;
            }
            via &= via - 1;
        }
        result
    }
}

pub(super) fn outputs(rule: &Selector<'_>) -> BTreeSet<(&'static str, Option<&'static str>)> {
    let ends = destinations(&paths(rule));
    KINDS
        .iter()
        .enumerate()
        .filter_map(|(i, kind)| (ends & (1 << i) != 0).then_some((kind.name, kind.owner)))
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
        for row in &mut rows {
            *row = row.then(&next);
        }
    }
    rows
}

fn transitions(step: &Step<'_>) -> Vec<Row> {
    match step {
        Step::Type(name) => KINDS
            .iter()
            .enumerate()
            .map(|(i, kind)| Row::filter(i, Some(is_kind(kind.name, name))))
            .collect(),
        Step::Attribute(_) => (0..KINDS.len()).map(|i| Row::filter(i, None)).collect(),
        Step::Test(arg) | Step::In(arg) | Step::Not(arg) => {
            let mut rows = paths(&arg.steps);
            for (i, row) in rows.iter_mut().enumerate() {
                let matched = row.predicate(i, matches!(step, Step::In(_)));
                *row = Row::filter(i, matched.map(|yes| yes != matches!(step, Step::Not(_))));
            }
            rows
        }
        Step::Union(arms) => {
            let mut rows = vec![Row::default(); KINDS.len()];
            for arm in arms {
                for (row, other) in rows.iter_mut().zip(paths(arm)) {
                    row.extend(other);
                }
            }
            rows
        }
        Step::Root(_, arg, _) => {
            let mut rows = paths(arg);
            let ends = destinations(&rows);
            // A global selection starts at the input and its known relatives.
            for &(owner, label, member) in EDGES.iter() {
                if label == "member" {
                    let guaranteed = rows[owner].guaranteed | rows[member].guaranteed;
                    rows[member].guaranteed = guaranteed;
                    rows[owner].guaranteed = guaranteed;
                }
            }
            for row in &mut rows {
                row.ends = ends;
            }
            rows
        }
        Step::Neighbor(reverse, labels) => neighbors(*reverse, labels),
        Step::Closure => closure(neighbors(false, &[])),
        Step::Recursive(arg, _) => closure(paths(arg)),
        Step::TopDown(args) => top_down(args),
    }
}

fn top_down(args: &[Predicate<'_>]) -> Vec<Row> {
    let include = paths(&args[0].steps);
    let exclude = args.get(1).map(|arg| paths(&arg.steps));
    let mut children = neighbors(false, &["resource", "operation"]);
    let mut allowed = 0;
    let mut seeds = Vec::with_capacity(KINDS.len());
    for (i, row) in children.iter_mut().enumerate() {
        if is_kind(KINDS[i].name, "serviceType") {
            row.extend(Row::filter(i, Some(true)));
        }
        let excluded = exclude
            .as_ref()
            .map_or(Some(false), |rows| rows[i].predicate(i, false));
        if excluded != Some(true) {
            allowed |= 1 << i;
        }
        let matched = match (include[i].predicate(i, false), excluded) {
            (Some(false), _) | (_, Some(true)) => Some(false),
            (Some(true), Some(false)) => Some(true),
            _ => None,
        };
        seeds.push(Row::filter(i, matched));
    }
    // Descendants can qualify independently, even below an excluded parent.
    // Only inherited matches must pass every intervening exclusion.
    let mut starts = closure(children.clone());
    for row in &mut children {
        row.ends &= allowed;
        row.guaranteed &= allowed;
    }
    let inherited = closure(children);
    for row in &mut starts {
        *row = row.then(&seeds).then(&inherited);
    }
    starts
}

fn neighbors(reverse: bool, labels: &[&str]) -> Vec<Row> {
    let mut rows = vec![Row::default(); KINDS.len()];
    for &(source, label, target) in EDGES.iter() {
        let (from, to) = if reverse {
            (target, source)
        } else {
            (source, target)
        };
        if graph::is_selected_label(KINDS[from].name, label, labels) {
            rows[from].ends |= 1 << to;
            if label == "member" {
                rows[from].guaranteed |= 1 << to;
            }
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
        let via = rows[i];
        for row in &mut rows {
            if row.ends & (1 << i) != 0 {
                row.ends |= via.ends;
            }
            if row.guaranteed & (1 << i) != 0 {
                row.guaranteed |= via.guaranteed;
            }
        }
    }
    rows
}
