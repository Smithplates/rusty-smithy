//! Conservative selector reachability for optional trait applications.
//! Compute each subtree once for all starting kinds, without reading traits.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use super::{Predicate, Selector, Step, graph, is_kind};

// A member proves its owner is nonempty. An arbitrary structure does not.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Kind {
    pub name: &'static str,
    pub owner: Option<&'static str>,
    pub has_members: bool,
}

impl Kind {
    pub(super) fn can_match(self, outputs: &BTreeSet<Self>) -> bool {
        // A missing mixin can add members but cannot remove them.
        let nonempty = Self {
            has_members: true,
            ..self
        };
        outputs.contains(&self) || (!self.has_members && outputs.contains(&nonempty))
    }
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
        if is_kind(kind, "aggregateType") || graph::requires_members(kind) {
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
        if !graph::requires_members(kind) {
            kinds.push(shape);
        }
    }
    assert!(kinds.len() <= u64::BITS as usize);
    kinds
});

static EDGES: LazyLock<Vec<(usize, &str, usize)>> = LazyLock::new(|| graph::kind_edges(&KINDS));

// The input and its member/owner pair exist together. A prelude witness
// also exists independently of the input, but need not be the input.
static FAMILY: LazyLock<Vec<u64>> = LazyLock::new(|| {
    let mut family: Vec<_> = (0..KINDS.len()).map(|i| 1 << i).collect();
    for &(owner, label, member) in EDGES.iter() {
        if label == "member" {
            family[owner] |= 1 << member;
            family[member] |= 1 << owner;
        }
    }
    family
});

static PRELUDE: LazyLock<u64> = LazyLock::new(|| {
    let mut present = 0;
    for (i, kind) in KINDS.iter().enumerate() {
        if kind.owner.is_none()
            && crate::prelude::SHAPES.iter().any(|shape| {
                shape.kind == kind.name && shape.members.is_empty() != kind.has_members
            })
        {
            present |= FAMILY[i];
        }
    }
    present
});

// `same` and `other` distinguish the input vertex from peers of its kind.
// A guarantee covers the input family or all vertices of a root-selected
// kind, conditional on that kind existing.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Row {
    same: bool,
    other: u64,
    guaranteed: u64,
}

impl Row {
    fn filter(i: usize, result: Option<bool>) -> Self {
        Self {
            same: result != Some(false),
            other: 0,
            guaranteed: if result == Some(true) { 1 << i } else { 0 },
        }
    }

    fn predicate(self, i: usize, membership: bool) -> Option<bool> {
        let known = if membership {
            1 << i
        } else {
            FAMILY[i] | *PRELUDE
        };
        if self.guaranteed & known != 0 {
            Some(true)
        } else {
            (!self.same && (membership || self.other == 0)).then_some(false)
        }
    }

    fn extend(&mut self, other: Self) {
        self.same |= other.same;
        self.other |= other.other;
        self.guaranteed |= other.guaranteed;
    }

    fn ends(self, start: usize) -> u64 {
        self.other | (u64::from(self.same) << start)
    }

    fn then(self, start: usize, next: &[Self]) -> Self {
        let mut result = Self {
            same: self.same && next[start].same,
            ..Self::default()
        };
        let known = FAMILY[start] | *PRELUDE;
        let mut via = self.ends(start);
        while via != 0 {
            let i = via.trailing_zeros() as usize;
            let step = next[i];
            result.other |= step.other;
            if self.other & (1 << i) != 0 {
                // A second move can return to the origin; a filter cannot.
                result.same |= step.other & (1 << start) != 0;
                if step.same {
                    result.other |= 1 << i;
                }
            }
            if self.guaranteed & (1 << i) != 0 {
                // An optional intermediate kind can guarantee its own family
                // if present, but cannot unconditionally trigger another root.
                result.guaranteed |= if known & (1 << i) != 0 {
                    step.guaranteed
                } else {
                    step.guaranteed & FAMILY[i]
                };
            }
            via &= via - 1;
        }
        result
    }
}

pub(super) fn outputs(rule: &Selector<'_>) -> BTreeSet<Kind> {
    let ends = paths(rule)
        .iter()
        .enumerate()
        .fold(0, |ends, (i, row)| ends | row.ends(i));
    KINDS
        .iter()
        .enumerate()
        .filter_map(|(i, &kind)| (ends & (1 << i) != 0).then_some(kind))
        .collect()
}

fn paths(rule: &Selector<'_>) -> Vec<Row> {
    paths_steps(&rule.steps)
}

fn paths_steps(steps: &[Step<'_>]) -> Vec<Row> {
    let mut rows: Vec<_> = (0..KINDS.len())
        .map(|i| Row::filter(i, Some(true)))
        .collect();
    for step in steps {
        let next = transitions(step);
        for (i, row) in rows.iter_mut().enumerate() {
            *row = row.then(i, &next);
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
        Step::Local(steps) => paths_steps(steps),
        Step::Store(..) => (0..KINDS.len())
            .map(|i| Row::filter(i, Some(true)))
            .collect(),
        // The kind alone does not identify the captured vertices.
        Step::Get(_) => vec![
            Row {
                same: true,
                other: u64::MAX >> (u64::BITS as usize - KINDS.len()),
                guaranteed: 0,
            };
            KINDS.len()
        ],
        Step::Test(args) => predicate(union(args.iter().map(|arg| &arg.selector)), false, false),
        Step::In(arg) => predicate(paths(&arg.selector), true, false),
        Step::Not(arg) => predicate(paths(&arg.selector), false, true),
        Step::Union(arms) => union(arms.iter()),
        Step::Root(_, arg, _) => {
            let rows = paths(arg);
            let all = u64::MAX >> (u64::BITS as usize - KINDS.len());
            let root = Row {
                same: true,
                other: all,
                guaranteed: all,
            };
            (0..KINDS.len()).map(|i| root.then(i, &rows)).collect()
        }
        Step::Neighbor(reverse, labels, _) => neighbors(*reverse, labels),
        Step::Closure => {
            // Unlike :recursive, ~> removes the origin even after a cycle.
            let mut rows = closure(neighbors(false, &[]));
            for (i, row) in rows.iter_mut().enumerate() {
                row.same = false;
                row.guaranteed &= !(1 << i);
            }
            rows
        }
        Step::Recursive(arg, _) => closure(paths(arg)),
        Step::TopDown(args) => top_down(args),
    }
}

fn predicate(mut rows: Vec<Row>, membership: bool, negated: bool) -> Vec<Row> {
    for (i, row) in rows.iter_mut().enumerate() {
        let matched = row.predicate(i, membership);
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
            row.extend(other);
        }
    }
    rows
}

fn top_down(args: &[Predicate<'_>]) -> Vec<Row> {
    let include = paths(&args[0].selector);
    let exclude = args.get(1).map(|arg| paths(&arg.selector));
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
    for (i, row) in children.iter_mut().enumerate() {
        row.same &= allowed & (1 << i) != 0;
        row.other &= allowed;
        row.guaranteed &= allowed;
    }
    let inherited = closure(children);
    for (i, row) in starts.iter_mut().enumerate() {
        *row = row.then(i, &seeds).then(i, &inherited);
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
            rows[from].same |= from == to;
            rows[from].other |= 1 << to;
            if label == "member" {
                rows[from].guaranteed |= 1 << to;
            }
        }
        if label == "resource" && labels.contains(&"bound") {
            rows[target].same |= source == target;
            rows[target].other |= 1 << source;
        }
    }
    rows
}

// Double the path length until no possible or guaranteed endpoint is added.
fn closure(mut rows: Vec<Row>) -> Vec<Row> {
    let mut previous = rows.clone();
    loop {
        for (i, row) in rows.iter_mut().enumerate() {
            row.extend(previous[i].then(i, &previous));
        }
        if rows == previous {
            return rows;
        }
        previous.copy_from_slice(&rows);
    }
}
