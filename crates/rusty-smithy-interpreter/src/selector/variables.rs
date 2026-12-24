//! Captures belong to one starting shape. Finish each path before visiting
//! its siblings: merging intermediate vertices would lose their bindings.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use super::{
    AttributeReads, ErrorValue, Evidence, Goal, Graph, Matches, Predicate, RootCache, Selector,
    Shapes, Step, Walk,
    attribute::{Attribute, Scope, alternatives, choices},
    graph::Vertex,
    is_kind,
};

impl Step<'_> {
    pub(super) fn attribute_reads(&self) -> AttributeReads {
        match self {
            Self::Attribute(attr) if attr.may_read_optional_error() => AttributeReads::Error,
            Self::Attribute(_) => AttributeReads::Other,
            Self::Local(_) => AttributeReads::Error,
            Self::Store(_, arg) | Self::Root(_, arg, _) | Self::Recursive(arg, _) => {
                arg.attribute_reads
            }
            Self::Test(args) | Self::TopDown(args) => args
                .iter()
                .map(|arg| arg.selector.attribute_reads)
                .max()
                .unwrap_or_default(),
            Self::In(arg) | Self::Not(arg) => arg.selector.attribute_reads,
            Self::Union(arms) => arms
                .iter()
                .map(|arm| arm.attribute_reads)
                .max()
                .unwrap_or_default(),
            _ => AttributeReads::None,
        }
    }

    fn is_independent_filter(&self) -> bool {
        self.is_simple_filter()
            && !self.uses_variables()
            && !self.reads_attribute(Attribute::reads_traits)
    }

    // Unlike a filter or store, a producer can emit different vertices
    // under different bindings and resume after downstream writes.
    pub(super) fn is_conditional_producer(&self) -> bool {
        matches!(
            self,
            Self::Get(_) | Self::Union(_) | Self::Recursive(..) | Self::Root(..) | Self::TopDown(_)
        ) && (self.uses_variables() || self.reads_attribute(Attribute::reads_traits))
    }

    pub(super) fn uses_variables(&self) -> bool {
        match self {
            Self::Store(..) | Self::Get(_) => true,
            Self::Attribute(attr) => attr.uses_variables(),
            Self::Local(steps) => steps.iter().any(Self::uses_variables),
            Self::Union(args) => args.iter().any(|arg| arg.stream_len != 0),
            Self::Not(arg) | Self::In(arg) => arg.selector.stream_len != 0,
            Self::Test(args) | Self::TopDown(args) => {
                args.iter().any(|arg| arg.selector.stream_len != 0)
            }
            // A root isolates bindings, but its emissions can still carry guards.
            Self::Recursive(arg, _) | Self::Root(_, arg, _) => arg.stream_len != 0,
            _ => false,
        }
    }
}

impl<'a> Selector<'a> {
    // Collect reads before an overwrite. A variable projection can depend
    // on several names, so keep the remaining inputs in that case.
    fn collect_reads(&self, names: &mut BTreeSet<&'a str>) -> bool {
        self.steps[..self.stream_len].iter().all(|step| match step {
            Step::Get(name) => {
                let _ = names.insert(name);
                true
            }
            Step::Attribute(attr) => !attr.uses_variables(),
            Step::Local(_) => !step.uses_variables(),
            Step::Store(_, arg) | Step::Recursive(arg, _) => arg.collect_reads(names),
            Step::Union(args) => args.iter().all(|arg| arg.collect_reads(names)),
            Step::In(arg) | Step::Not(arg) => arg.selector.collect_reads(names),
            Step::Test(args) | Step::TopDown(args) => {
                args.iter().all(|arg| arg.selector.collect_reads(names))
            }
            // Roots have their own bindings.
            _ => true,
        })
    }
}

type Choices = Rc<Conditions>;
pub(super) type Candidates = BTreeMap<usize, Choices>;

// Each path contributes a conjunction. Bound both the number of paths
// retained per vertex and the number of pins retained from each path.
const LIMIT: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Mask {
    domain: u8,
    bits: u8,
}

impl Mask {
    pub(super) const CLIENT: u8 = 1;
    pub(super) const SERVER: u8 = 2;
    pub(super) const ABSENT: u8 = 4;
    pub(super) const REQUIRED: u8 = Self::CLIENT | Self::SERVER;
    pub(super) const OPTIONAL: u8 = Self::REQUIRED | Self::ABSENT;

    fn new(domain: u8, bits: u8) -> Self {
        Self { domain, bits }
    }

    pub(super) fn class(value: &'static str) -> u8 {
        if value == "client" {
            Self::CLIENT
        } else {
            Self::SERVER
        }
    }

    pub(super) fn value(bits: u8) -> Option<&'static str> {
        match bits {
            Self::CLIENT => Some("client"),
            Self::SERVER => Some("server"),
            _ => None,
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq, Hash)]
struct Term {
    required: BTreeMap<*const (), Mask>,
    incomplete: bool,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Conditions(Vec<Term>);

impl Default for Conditions {
    fn default() -> Self {
        Self(vec![Term::default()])
    }
}

impl Conditions {
    fn retained(choices: &Choices) -> Choices {
        if choices.0.iter().all(|t| t.required.len() <= LIMIT) {
            return Rc::clone(choices);
        }
        let terms = choices.0.iter().map(|term| Term {
            required: term
                .required
                .iter()
                .take(LIMIT)
                .map(|(&k, &v)| (k, v))
                .collect(),
            incomplete: term.incomplete || term.required.len() > LIMIT,
        });
        Rc::new(Self(terms.collect()))
    }

    fn unconditional(&self) -> bool {
        self.0
            .iter()
            .any(|t| !t.incomplete && t.required.is_empty())
    }

    fn include(&mut self, other: &Self) {
        for term in &other.0 {
            self.add(term.clone());
        }
    }

    fn intersect(&self, other: &Self) -> Self {
        let mut result = Self(Vec::new());
        for left in &self.0 {
            for right in &other.0 {
                let mut combined = left.clone();
                if right
                    .required
                    .iter()
                    .all(|(&id, &pin)| combined.restrict(id, pin))
                {
                    combined.incomplete |= right.incomplete;
                    result.add(combined);
                }
            }
        }
        result
    }

    // Defeat each witness in turn, bounding the alternatives after every clause.
    fn without(&self, witnesses: &Self) -> Self {
        let mut remaining = self.clone();
        for term in &witnesses.0 {
            let mut misses = Self(Vec::new());
            for (&id, &pin) in &term.required {
                misses.add(Term::pin(id, Mask::new(pin.domain, pin.domain & !pin.bits)));
            }
            let overlap = term
                .incomplete
                .then(|| remaining.intersect(&Self(vec![term.clone()])));
            remaining = remaining.intersect(&misses);
            if let Some(overlap) = overlap {
                remaining.include(&overlap);
            }
            if remaining.0.is_empty() {
                break;
            }
        }
        remaining
    }

    fn add(&mut self, mut term: Term) {
        let mut index = 0;
        while let Some(old) = self.0.get(index) {
            if old == &term || old.covers(&term) {
                return;
            }
            if term.covers(old) {
                drop(self.0.swap_remove(index));
            } else if let Some(id) = term.differing_pin(old) {
                let pin = term.required[&id];
                let union = pin.bits | old.required[&id].bits;
                if union == pin.domain {
                    let _ = term.required.remove(&id);
                } else {
                    let _ = term.required.insert(id, Mask::new(pin.domain, union));
                }
                drop(self.0.swap_remove(index));
                index = 0;
            } else {
                index += 1;
            }
        }
        if self.0.len() == LIMIT
            && let Some(last) = self.0.pop()
        {
            // Overflow retains shared requirements, never proof of a match.
            term.required.retain(|k, v| last.required.get(k) == Some(v));
            term.incomplete = true;
        }
        self.0.push(term);
    }

    fn satisfied(&self, mut choice: impl FnMut(*const (), u8) -> u8) -> Option<bool> {
        super::local_result(self.0.iter().map(|t| t.satisfied(&mut choice)), true)
    }
}

impl Term {
    fn pin(identity: *const (), mask: Mask) -> Self {
        Self {
            required: BTreeMap::from([(identity, mask)]),
            incomplete: false,
        }
    }

    fn restrict(&mut self, identity: *const (), mask: Mask) -> bool {
        let bits = self
            .required
            .get(&identity)
            .map_or(mask.bits, |old| old.bits & mask.bits);
        if bits != mask.domain {
            let _ = self.required.insert(identity, Mask::new(mask.domain, bits));
        }
        bits != 0
    }

    fn differing_pin(&self, other: &Self) -> Option<*const ()> {
        if self.incomplete || other.incomplete || !self.required.keys().eq(other.required.keys()) {
            return None;
        }
        let mut differences = self
            .required
            .iter()
            .filter(|(id, pin)| other.required[id] != **pin);
        let (&id, _) = differences.next()?;
        differences.next().is_none().then_some(id)
    }

    fn covers(&self, other: &Self) -> bool {
        !self.incomplete
            && self.required.iter().all(|(id, pin)| {
                other
                    .required
                    .get(id)
                    .is_some_and(|other| other.bits & !pin.bits == 0)
            })
    }

    fn satisfied(&self, mut choice: impl FnMut(*const (), u8) -> u8) -> Option<bool> {
        let mut known = !self.incomplete;
        for (&identity, &pin) in &self.required {
            let available = choice(identity, pin.domain);
            if available & pin.bits == 0 {
                return Some(false);
            }
            known &= available & !pin.bits == 0;
        }
        known.then_some(true)
    }
}

#[derive(Default)]
struct Coverage {
    covered: Option<Conditions>,
    endpoints: BTreeMap<*const (), Conditions>,
    complete: bool,
}

#[derive(PartialEq)]
enum Arm {
    Miss,
    Individual,
    Combined,
}

impl Coverage {
    // Each local arm chooses its own endpoint. Stream guaranteed arms
    // independently, but synthesize only the first combined emission.
    fn include(&mut self, context: &Context<'_>, node: &Vertex<'_>, arm: &Selector<'_>) -> Arm {
        let hits = match context.local_evidence(|scope| arm.local_match(node, scope)) {
            LocalEvidence::Fixed(Some(true)) => {
                self.complete = true;
                return Arm::Individual;
            }
            LocalEvidence::Fixed(_) => return Arm::Miss,
            LocalEvidence::Guarded { hits, .. } => hits,
        };
        let input = &context.bindings.choices;
        if input.without(&hits).0.is_empty() {
            self.complete = true;
            return Arm::Individual;
        }
        if self.complete {
            return Arm::Miss;
        }
        let covered = self.covered.get_or_insert_with(|| Conditions(Vec::new()));
        covered.include(&hits);
        // Independent arms must not use up the term budget for a later
        // endpoint's complementary alternatives.
        self.complete = input.without(covered).0.is_empty()
            || hits.0.into_iter().any(|term| {
                let Some((&id, _)) = term.required.first_key_value() else {
                    return false;
                };
                if term.required.len() != 1 {
                    return false;
                }
                let paths = self
                    .endpoints
                    .entry(id)
                    .or_insert_with(|| Conditions(Vec::new()));
                paths.add(term);
                input.without(paths).0.is_empty()
            });
        if self.complete {
            Arm::Combined
        } else {
            Arm::Miss
        }
    }
}

enum LocalEvidence {
    Fixed(Option<bool>),
    Guarded {
        hits: Conditions,
        uncertain: Conditions,
    },
}

#[derive(Clone, PartialEq, Eq)]
struct Capture {
    definite: Rc<Matches>,
    possible: Option<Rc<Candidates>>,
    // Paths reaching a store on each input, including empty assignments.
    // None means the store is definite.
    introduced_under: Option<Rc<Candidates>>,
    // The current predicate has not established this name.
    speculative: bool,
}

impl Capture {
    fn introduction(
        i: usize,
        previous: Option<&Self>,
        choices: &Choices,
    ) -> Option<Rc<Candidates>> {
        if choices.unconditional() {
            return None;
        }
        let mut coverage = match previous {
            Some(capture) => Rc::clone(capture.introduced_under.as_ref()?),
            None => Rc::default(),
        };
        let _ = record_candidate(
            Rc::make_mut(&mut coverage),
            i,
            &Conditions::retained(choices),
        );
        (!coverage[&i].unconditional()).then_some(coverage)
    }

    fn is_established(&self, choices: &Conditions) -> bool {
        self.introduced_under.as_ref().is_none_or(|inputs| {
            inputs
                .values()
                .chain(self.possible.iter().flat_map(|values| values.values()))
                .any(|guard| choices.without(guard).0.is_empty())
        })
    }

    fn from_candidates(values: Candidates) -> Self {
        let definite: Matches = values
            .iter()
            .filter_map(|(&j, choice)| choice.unconditional().then_some(j))
            .collect();
        Self {
            possible: (values.len() != definite.len()).then(|| Rc::new(values)),
            definite: Rc::new(definite),
            introduced_under: None,
            speculative: false,
        }
    }

    fn retain_where(&self, guard: &Conditions, values: &mut Candidates) {
        if let Some(previous) = &self.possible {
            for (&i, choices) in previous.iter() {
                let retained = guard.intersect(choices);
                if !retained.0.is_empty() {
                    let _ = record_candidate(values, i, &Rc::new(retained));
                }
            }
        } else {
            let retained = Rc::new(guard.clone());
            for &i in self.definite.iter() {
                let _ = record_candidate(values, i, &retained);
            }
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Bindings<'a> {
    captures: BTreeMap<&'a str, Capture>,
    choices: Choices,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Check {
    Exists,
    Membership,
    Negated,
}

#[derive(Clone, PartialEq, Eq)]
struct Snapshot<'a> {
    bindings: Rc<Bindings<'a>>,
    unions: UnionScopes<'a>,
    witness: Option<Check>,
    evidence: Option<Evidence>,
    negation_depth: usize,
    covered: Option<Conditions>,
    anchor: Option<*const ()>,
}

impl Hash for Snapshot<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // Avoid scanning the shared fanout on every lookup. Equality still
        // checks all members when these summaries collide.
        self.unions.hash(state);
        self.witness.hash(state);
        self.evidence.hash(state);
        self.negation_depth.hash(state);
        self.covered.hash(state);
        self.anchor.hash(state);
        self.bindings.choices.hash(state);
        for (name, capture) in &self.bindings.captures {
            let values = &capture.definite;
            (name, values.len(), values.first(), values.last()).hash(state);
            capture.possible.as_ref().map(|set| set.len()).hash(state);
            capture
                .introduced_under
                .as_ref()
                .map(|set| set.len())
                .hash(state);
        }
    }
}

#[derive(Default)]
struct Effects<'a> {
    entries: HashMap<(usize, Snapshot<'a>), (Changes<'a>, bool)>,
    sets: BTreeSet<*const ()>,
    size: usize,
}

struct Changes<'a> {
    captures: BTreeMap<&'a str, Option<Capture>>,
    choices: Option<Choices>,
    unions: Option<UnionScopes<'a>>,
}

impl<'a> Changes<'a> {
    fn between(before: &Snapshot<'a>, after: &Snapshot<'a>) -> Self {
        let mut captures = BTreeMap::new();
        for &name in before.bindings.captures.keys() {
            if !after.bindings.captures.contains_key(name) {
                drop(captures.insert(name, None));
            }
        }
        for (&name, capture) in &after.bindings.captures {
            if before.bindings.captures.get(name) != Some(capture) {
                drop(captures.insert(name, Some(capture.clone())));
            }
        }
        Self {
            captures,
            choices: (before.bindings.choices != after.bindings.choices)
                .then(|| Rc::clone(&after.bindings.choices)),
            unions: (before.unions != after.unions).then(|| Rc::clone(&after.unions)),
        }
    }

    fn apply(
        &self,
        bindings: &mut Rc<Bindings<'a>>,
        unions: &mut UnionScopes<'a>,
        writes: &mut usize,
    ) {
        for (&name, value) in &self.captures {
            if bindings.captures.get(name) != value.as_ref() {
                let captures = &mut Rc::make_mut(bindings).captures;
                if let Some(value) = value {
                    drop(captures.insert(name, value.clone()));
                } else {
                    drop(captures.remove(name));
                }
                *writes += 1;
            }
        }
        if let Some(choices) = &self.choices
            && bindings.choices != *choices
        {
            Rc::make_mut(bindings).choices = Rc::clone(choices);
            *writes += 1;
        }
        if let Some(scopes) = &self.unions
            && *unions != *scopes
        {
            *unions = Rc::clone(scopes);
            *writes += 1;
        }
    }
}

impl<'a> Effects<'a> {
    // Keep a full fanout of small changes. Charge shared captures once, but
    // bound the total retained indices when every path captures a large set.
    fn remember(
        &mut self,
        input: usize,
        before: Snapshot<'a>,
        after: &Snapshot<'a>,
        matched: bool,
        vertices: usize,
    ) {
        if self.size >= 8 * vertices {
            self.entries.clear();
            self.sets.clear();
            self.size = 0;
        }
        let changes = Changes::between(&before, after);
        self.retain_sets(
            Some(&before.unions),
            Some(&before.bindings.choices),
            before.bindings.captures.values(),
        );
        // Register the first input's shared sets, but charge only growth
        // beyond that baseline, including the first entry and its changes.
        if self.entries.is_empty() {
            self.size = 0;
        }
        self.size += 1;
        self.retain_sets(
            changes.unions.as_ref(),
            changes.choices.as_ref(),
            changes.captures.values().flatten(),
        );
        drop(self.entries.insert((input, before), (changes, matched)));
    }

    fn retain_sets<'b>(
        &mut self,
        scopes: Option<&UnionScopes<'_>>,
        choices: Option<&Choices>,
        captures: impl Iterator<Item = &'b Capture>,
    ) {
        if let Some(scopes) = scopes
            && self.sets.insert(Rc::as_ptr(scopes).cast())
        {
            self.size += scopes
                .iter()
                .map(|scope| 1 + scope.introduced.len())
                .sum::<usize>();
        }
        if let Some(choices) = choices
            && self.sets.insert(Rc::as_ptr(choices).cast())
        {
            self.size += choices.0.iter().map(|t| t.required.len()).sum::<usize>();
        }
        for capture in captures {
            let set = &capture.definite;
            if self.sets.insert(Rc::as_ptr(set).cast()) {
                self.size += set.len();
            }
            for extra in capture.possible.iter().chain(&capture.introduced_under) {
                if self.sets.insert(Rc::as_ptr(extra).cast()) {
                    self.size += extra.len();
                }
            }
        }
    }

    fn lookup(&self, input: usize, before: Snapshot<'a>) -> Option<&(Changes<'a>, bool)> {
        self.entries.get(&(input, before))
    }
}

pub(super) struct Context<'a> {
    graph: &'a Graph<'a>,
    probe: Option<Evidence>,
    witness: Option<Check>,
    negation_depth: usize,
    anchor: Option<(OnceCell<*const ()>, &'static str)>,
    bindings: Rc<Bindings<'a>>,
    writes: usize,
    // Predicate addresses are stable for the lifetime of the borrowed selector.
    predicates: BTreeMap<*const Predicate<'a>, Effects<'a>>,
    unions: UnionScopes<'a>,
}

type UnionScopes<'a> = Rc<Vec<UnionEffects<'a>>>;

#[derive(Clone, PartialEq, Eq, Hash)]
struct UnionEffects<'a> {
    choices: Choices,
    introduced: BTreeMap<&'a str, Introduction>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Introduction {
    // Only the creating probe and its descendants can read a private name.
    // Clear the origin before another probe can reuse its stack depth.
    origin: Option<usize>,
    private: bool,
    // A positive overwrite exposes its own value within this arm.
    positive_writes: Option<Choices>,
}

// A union branch or recursive argument returns to its suspended producer.
// Indices stay valid until all downstream work has finished.
#[derive(Clone, Copy)]
struct Path<'a> {
    steps: &'a [Step<'a>],
    receiver: Option<usize>,
}

struct Frame<'a> {
    source: Source<'a>,
    choices: Choices,
    tail: Path<'a>,
    completion: Option<Completion<'a>>,
    reads: BTreeMap<usize, Effects<'a>>,
    completed_unions: BTreeMap<*const Step<'a>, Effects<'a>>,
    received: usize,
    writes: usize,
    seen: BTreeSet<(usize, usize)>,
    owns_union_effects: bool,
}

enum Completion<'a> {
    Read {
        before: Snapshot<'a>,
        received: usize,
    },
    Union {
        before: Snapshot<'a>,
        step: *const Step<'a>,
        input: usize,
        event: usize,
        generation: usize,
    },
}

enum Source<'a> {
    Shapes(Shapes<'a>),
    Candidates(Rc<Candidates>, usize),
    Union(usize, std::slice::Iter<'a, Selector<'a>>, Coverage),
    ErrorUnion(Box<ErrorUnion<'a>>),
    Recursive(&'a [Step<'a>], VecDeque<(usize, Choices)>, Candidates),
    TopDown(&'a [Predicate<'a>], Walk<'a, Choices>),
}

struct ErrorUnion<'a> {
    input: usize,
    args: std::slice::Iter<'a, Selector<'a>>,
    covered: Candidates,
    pending: Matches,
    suffix: Vec<&'a [Step<'a>]>,
    after: Path<'a>,
}

impl<'a> ErrorUnion<'a> {
    // Union receivers forward each emission. A recursive receiver instead
    // observes discovery order and must run before the next continuation.
    fn new(
        input: usize,
        args: &'a [Selector<'a>],
        mut after: Path<'a>,
        frames: &[Frame<'a>],
    ) -> Self {
        let mut suffix = Vec::new();
        loop {
            let count = after
                .steps
                .iter()
                .take_while(|s| !s.uses_variables())
                .count();
            let (pure, rest) = after.steps.split_at(count);
            suffix.push(pure);
            after.steps = rest;
            let Some(index) = after.receiver else { break };
            let owner = &frames[index];
            if !rest.is_empty()
                || !matches!(owner.source, Source::Union(..) | Source::ErrorUnion(_))
            {
                break;
            }
            after = owner.tail;
        }
        Self {
            input,
            args: args.iter(),
            covered: Candidates::new(),
            pending: Matches::new(),
            suffix,
            after,
        }
    }

    // Check agreement up to the next binding access. Stream individually
    // guaranteed arms normally, including duplicates. Only synthesize an
    // emission when complementary paths first agree on an output.
    fn resume(
        &mut self,
        context: &Context<'a>,
        receiver: Option<usize>,
    ) -> Option<(usize, Path<'a>)> {
        loop {
            if let Some(i) = self.pending.pop_first() {
                return Some((i, self.after));
            }
            let arg = self.args.next()?;
            let i = self.input;
            let mut probe = context.probe(&context.bindings, None);
            let mut outputs = Candidates::new();
            probe.collect_candidates(i, &arg.steps, &mut outputs);
            for &steps in &self.suffix {
                if !steps.is_empty() {
                    for (j, choices) in std::mem::take(&mut outputs) {
                        Rc::make_mut(&mut probe.bindings).choices = choices;
                        probe.writes += 1;
                        probe.collect_candidates(j, steps, &mut outputs);
                    }
                }
            }
            let mut individual = false;
            for (j, choices) in outputs {
                let grew = record_candidate(&mut self.covered, j, &choices);
                if choices.unconditional() {
                    individual = true;
                } else if grew && self.covered[&j].unconditional() {
                    let _ = self.pending.insert(j);
                }
            }
            if individual {
                return Some((
                    i,
                    Path {
                        steps: &arg.steps,
                        receiver,
                    },
                ));
            }
        }
    }
}

impl<'a> Frame<'a> {
    fn new(source: Source<'a>, tail: Path<'a>, bindings: &Bindings<'a>) -> Self {
        Self {
            source,
            tail,
            choices: Rc::clone(&bindings.choices),
            completion: None,
            reads: BTreeMap::new(),
            completed_unions: BTreeMap::new(),
            received: 0,
            writes: 0,
            seen: BTreeSet::new(),
            owns_union_effects: false,
        }
    }

    // Each receiver owns one sequence at a time. Its remaining length
    // identifies a continuation. Reads and roots ignore their input shape.
    fn should_expand(
        &mut self,
        writes: usize,
        step: &Step<'_>,
        remaining: usize,
        i: usize,
    ) -> bool {
        if self.writes != writes {
            self.seen.clear();
            self.writes = writes;
        }
        let input = if matches!(step, Step::Get(_) | Step::Root(..)) {
            0
        } else {
            i
        };
        self.seen.insert((remaining, input))
    }

    fn resume(
        &mut self,
        context: &mut Context<'a>,
        index: usize,
        covered: &Conditions,
    ) -> Option<(usize, Path<'a>)> {
        // Backtrack assumptions, not stores, when resuming a sibling path.
        context.set_choices(Rc::clone(&self.choices));
        // A predicate stops per resolution, including between emissions
        // of one arm. Queued and inherited choices also predate the hit.
        if !covered.0.is_empty() && !context.exclude(covered) {
            return None;
        }
        let receiver = Some(index);
        match &mut self.source {
            Source::Shapes(values) => Some((values.next()?, self.tail)),
            Source::Candidates(values, next) => loop {
                let (&i, conditions) = values.range(*next..).next()?;
                *next = i + 1;
                if context.accepts(conditions) {
                    return Some((i, self.tail));
                }
            },
            Source::ErrorUnion(union) => {
                self.seen.clear();
                self.reads.clear();
                union.resume(context, receiver)
            }
            Source::Union(i, args, coverage) => {
                if self.owns_union_effects
                    && context
                        .unions
                        .last()
                        .is_some_and(|scope| scope.introduced.values().any(|entry| entry.private))
                    && let Some(union) = Rc::make_mut(&mut context.unions).last_mut()
                {
                    for entry in union.introduced.values_mut() {
                        if std::mem::take(&mut entry.private) {
                            context.writes += 1;
                        }
                    }
                }
                self.seen.clear();
                self.reads.clear();
                let node = context.graph.vertex(*i);
                let arg = loop {
                    let arg = args.next()?;
                    if context.probe.is_some()
                        || !context.graph.has_partial_vertices()
                        || !arg.is_local
                    {
                        break arg;
                    }
                    match coverage.include(context, node, arg) {
                        Arm::Miss => {}
                        // Nested unions can emit multiple times before a write.
                        Arm::Individual
                            if arg.steps.iter().any(|step| matches!(step, Step::Union(_))) =>
                        {
                            break arg;
                        }
                        _ => return Some((*i, self.tail)),
                    }
                };
                Some((
                    *i,
                    Path {
                        steps: &arg.steps,
                        receiver,
                    },
                ))
            }
            Source::Recursive(steps, queue, _) => loop {
                let (i, choices) = queue.pop_front()?;
                context.set_choices(choices);
                if covered.0.is_empty() || context.exclude(covered) {
                    return Some((i, Path { steps, receiver }));
                }
            },
            Source::TopDown(args, walk) => {
                let active = Rc::clone(&context.bindings.choices);
                let (i, choices) = walk.top_down(
                    context.graph,
                    context.probe.unwrap_or(Evidence::ORDINARY),
                    |j, inherited| {
                        context.set_choices(Rc::clone(&active));
                        let inherited = inherited.map(|paths| {
                            if covered.0.is_empty() {
                                paths
                            } else {
                                Rc::new(paths.without(covered))
                            }
                        });
                        context.qualify(j, args, inherited)
                    },
                    |_, _| true,
                )?;
                context.set_choices(choices);
                Some((i, self.tail))
            }
        }
    }

    fn receive(&mut self, i: usize, context: &mut Context<'a>) -> Option<Path<'a>> {
        if let Source::Recursive(_, queue, visited) = &mut self.source {
            // Only newly reached resolutions run the tail and visit children.
            if let Some(previous) = visited.get(&i)
                && !context.exclude(previous)
            {
                return None;
            }
            let choices = Conditions::retained(&context.bindings.choices);
            if !record_candidate(visited, i, &choices) {
                return None;
            }
            queue.push_back((i, choices));
        }
        Some(self.tail)
    }

    fn finish(self, pending: &mut [Self], context: &mut Context<'a>, covered: &Conditions) {
        if self.owns_union_effects {
            context.close_union_scope();
        }
        let owner = self.tail.receiver.unwrap_or(0);
        let (effects, input, before, result) = match self.completion {
            // A read can be reused if it never reached its receiver. Final
            // emissions were already collected or failed to stop the predicate.
            Some(Completion::Read { before, received }) if pending[owner].received == received => (
                pending[owner]
                    .reads
                    .entry(self.tail.steps.len())
                    .or_default(),
                0,
                before,
                false,
            ),
            // A stopping callback exits the stream before completion. Other
            // outputs are already collected or rejected. Preserve changes to
            // witness coverage and discovery order in pending recursive queues.
            Some(Completion::Union {
                before,
                step,
                input,
                event,
                generation,
            }) if before.covered.as_ref() == (!covered.0.is_empty()).then_some(covered)
                && pending.iter().all(|frame| {
                    frame.received <= event || !matches!(frame.source, Source::Recursive(..))
                }) =>
            {
                (
                    pending[owner].completed_unions.entry(step).or_default(),
                    input,
                    before,
                    context.writes != generation,
                )
            }
            _ => return,
        };
        effects.remember(
            input,
            before,
            &context.snapshot(Rc::clone(&context.bindings)),
            result,
            context.graph.nodes.len(),
        );
    }
}

fn record_candidate(values: &mut Candidates, i: usize, choices: &Choices) -> bool {
    use std::collections::btree_map::Entry;
    let prior = match values.entry(i) {
        Entry::Vacant(slot) => {
            let _ = slot.insert(Rc::clone(choices));
            return true;
        }
        Entry::Occupied(slot) => slot.into_mut(),
    };
    if prior.unconditional() || prior == choices {
        return false;
    }
    let previous = Rc::clone(prior);
    Rc::make_mut(prior).include(choices);
    *prior != previous
}

pub(super) fn guaranteed_outputs(
    graph: &Graph<'_>,
    steps: &[Step<'_>],
    starts: &Matches,
    goal: Goal,
) -> Rc<Matches> {
    let mut values =
        Context::isolated_candidates(graph, starts.iter().copied(), steps, Evidence::POSSIBLE);
    if matches!(goal, Goal::TargetSet) {
        let scoped = std::mem::take(&mut values);
        for (index, choices) in scoped {
            let _ = record_candidate(&mut values, graph.origin(index), &choices);
        }
    }
    Capture::from_candidates(values).definite
}

pub(super) fn evaluate(
    graph: &Graph<'_>,
    steps: &[Step<'_>],
    starts: &Matches,
    probe: Option<Evidence>,
) -> Matches {
    let mut context = Context::new(graph, probe);
    let mut result = Matches::new();
    for &start in starts {
        context.predicates.clear();
        Rc::make_mut(&mut context.bindings).captures.clear();
        context.writes += 1;
        context.collect(start, steps, &mut result);
        if matches!(steps.first(), Some(Step::Root(..))) {
            break;
        }
    }
    result
}

impl<'a> Context<'a> {
    fn new(graph: &'a Graph<'a>, probe: Option<Evidence>) -> Self {
        Self {
            graph,
            probe,
            witness: None,
            negation_depth: 0,
            anchor: None,
            bindings: Rc::default(),
            writes: 0,
            predicates: BTreeMap::new(),
            unions: Rc::default(),
        }
    }

    pub(super) fn available(&self, identity: *const (), domain: u8) -> u8 {
        if domain == Mask::REQUIRED
            && let Some((endpoint, value)) = &self.anchor
            && *endpoint.get_or_init(|| identity) == identity
        {
            return Mask::class(value);
        }
        self.bindings.choices.0.iter().fold(0, |bits, term| {
            bits | term.required.get(&identity).map_or(domain, |pin| pin.bits)
        })
    }

    fn probe(&self, before: &Rc<Bindings<'a>>, value: Option<&'static str>) -> Self {
        Self {
            graph: self.graph,
            probe: Some(Evidence::POSSIBLE),
            witness: None,
            negation_depth: self.negation_depth,
            anchor: value.map(|error| (OnceCell::new(), error)),
            bindings: Rc::clone(before),
            writes: 0,
            predicates: BTreeMap::new(),
            unions: Rc::clone(&self.unions),
        }
    }

    // Keep one concrete endpoint across captures and nested negations.
    // Other endpoints narrow independently on each path, so the number
    // of replays never grows with the number of missing errors.
    fn possible(&self, i: usize, steps: &'a [Step<'a>], before: &Rc<Bindings<'a>>) -> bool {
        for value in ["client", "server"] {
            let mut probe = self.probe(before, Some(value));
            probe.probe = Some(self.graph.negated_evidence(Evidence::POSSIBLE));
            if probe.run(i, steps, &mut |_, _| true) {
                return true;
            }
            if probe
                .anchor
                .is_none_or(|(endpoint, _)| endpoint.get().is_none())
            {
                break;
            }
        }
        false
    }

    fn accepts(&mut self, conditions: &Conditions) -> bool {
        if let Some(hit) = conditions.satisfied(|id, domain| self.available(id, domain)) {
            return hit;
        }
        if !self.probe.is_some_and(Evidence::allows_unknown_errors) {
            return false;
        }
        let mut narrowed = self.bindings.choices.intersect(conditions);
        narrowed
            .0
            .retain(|term| term.satisfied(|id, domain| self.available(id, domain)) != Some(false));
        if narrowed.0.is_empty() {
            return false;
        }
        self.set_choices(Rc::new(narrowed));
        true
    }

    fn set_choices(&mut self, choices: Choices) {
        if !Rc::ptr_eq(&self.bindings.choices, &choices) {
            self.writes += 1;
            Rc::make_mut(&mut self.bindings).choices = choices;
        }
    }

    fn mark_incomplete(&mut self) {
        if self.bindings.choices.0.iter().any(|t| !t.incomplete) {
            self.writes += 1;
            let bindings = Rc::make_mut(&mut self.bindings);
            for term in &mut Rc::make_mut(&mut bindings.choices).0 {
                term.incomplete = true;
            }
        }
    }

    pub(super) fn shapes<'b>(
        &'b self,
        name: &str,
        scope: Scope<'b>,
    ) -> impl Iterator<Item = (&'b Vertex<'a>, bool)> {
        self.visible_capture(name)
            .into_iter()
            .flat_map(move |(capture, guard)| {
                // Preserve shape order for (first), including uncertain gaps.
                let indices: Shapes<'_> = match &capture.possible {
                    Some(values) => Box::new(values.keys().copied()),
                    None => Box::new(capture.definite.iter().copied()),
                };
                indices.filter_map(move |i| {
                    let choices = capture.possible.as_ref().and_then(|values| {
                        (!capture.definite.contains(&i)).then(|| values[&i].as_ref())
                    });
                    let available = |id, domain| scope.available(id, domain);
                    let matched = match (choices, guard) {
                        (Some(choices), Some(guard)) => {
                            choices.intersect(guard).satisfied(available)
                        }
                        (Some(choices), None) | (None, Some(choices)) => {
                            choices.satisfied(available)
                        }
                        (None, None) => Some(true),
                    };
                    match matched {
                        Some(false) => None,
                        matched => Some((self.graph.vertex(i), matched == Some(true))),
                    }
                })
            })
    }

    fn visible_capture(&self, name: &str) -> Option<(&Capture, Option<&Conditions>)> {
        let capture = self.bindings.captures.get(name)?;
        if self.probe.is_none() {
            return (!capture.speculative).then_some((capture, None));
        }
        let Some(entry) = self.unions.iter().find_map(|scope| {
            scope.introduced.get(name).filter(|entry| {
                entry.private
                    && entry.origin.is_none()
                    && (capture.speculative || entry.positive_writes.is_some())
            })
        }) else {
            return Some((capture, None));
        };
        let guard = entry.positive_writes.as_ref()?;
        match guard.satisfied(|id, domain| self.available(id, domain)) {
            Some(true) => Some((capture, None)),
            Some(false) => None,
            None => Some((capture, Some(guard))),
        }
    }

    fn snapshot(&self, bindings: Rc<Bindings<'a>>) -> Snapshot<'a> {
        Snapshot {
            bindings,
            unions: Rc::clone(&self.unions),
            witness: self.witness,
            evidence: self.probe,
            negation_depth: self.negation_depth,
            covered: None,
            anchor: self
                .anchor
                .as_ref()
                .and_then(|(endpoint, _)| endpoint.get().copied()),
        }
    }

    fn close_union_scope(&mut self) {
        let Some(scope) = Rc::make_mut(&mut self.unions).pop() else {
            return;
        };
        for (name, mut introduction) in scope.introduced {
            if let Some(capture) = self.bindings.captures.get(name)
                && (capture.speculative || introduction.positive_writes.is_some())
            {
                if let Some(parent) = Rc::make_mut(&mut self.unions).last_mut() {
                    // The name is still private to the enclosing arm. Its
                    // next sibling can consume the guard after backtracking.
                    if let std::collections::btree_map::Entry::Vacant(entry) =
                        parent.introduced.entry(name)
                    {
                        introduction.private = true;
                        let _ = entry.insert(introduction);
                        self.writes += 1;
                    }
                    continue;
                }
                if !capture.speculative {
                    continue;
                }
                let established = capture.is_established(&scope.choices);
                let captures = &mut Rc::make_mut(&mut self.bindings).captures;
                if established {
                    if let Some(capture) = captures.get_mut(name) {
                        capture.speculative = false;
                    }
                } else {
                    drop(captures.remove(name));
                }
                self.writes += 1;
            }
        }
    }

    fn leave_negation(&mut self) {
        let depth = self.negation_depth;
        let originated_here = |entry: &Introduction| entry.origin == Some(depth);
        if self
            .unions
            .iter()
            .any(|scope| scope.introduced.values().any(originated_here))
        {
            for scope in Rc::make_mut(&mut self.unions) {
                for entry in scope
                    .introduced
                    .values_mut()
                    .filter(|entry| originated_here(entry))
                {
                    entry.origin = None;
                }
            }
            self.writes += 1;
        }
        self.negation_depth -= 1;
    }

    // Each start has independent captures. Only its emissions escape.
    fn isolated_candidates(
        graph: &'a Graph<'a>,
        starts: impl Iterator<Item = usize>,
        steps: &'a [Step<'a>],
        evidence: Evidence,
    ) -> Candidates {
        let mut output = Candidates::new();
        for i in starts {
            let mut probe = Self::new(graph, Some(evidence));
            probe.collect_candidates(i, steps, &mut output);
            if matches!(steps.first(), Some(Step::Root(..))) {
                break;
            }
        }
        output
    }

    fn collect_candidates(&mut self, i: usize, steps: &'a [Step<'a>], output: &mut Candidates) {
        let _ = self.run(i, steps, &mut |j, ctx| {
            let _ = record_candidate(output, j, &Conditions::retained(&ctx.bindings.choices));
            false
        });
    }

    fn root_candidates(
        &self,
        arg: &'a Selector<'a>,
        cache: &RootCache,
        evidence: Evidence,
    ) -> Rc<Candidates> {
        let graph = self.graph;
        let evidence = if !graph.has_excluded_edges() && !evidence.probes_mixins() {
            Evidence::POSSIBLE
        } else {
            evidence
        };
        Rc::clone(cache.emissions[evidence.index()].get_or_init(|| {
            Rc::new(Self::isolated_candidates(
                graph,
                graph.roots(),
                &arg.steps,
                evidence,
            ))
        }))
    }

    fn store(&mut self, i: usize, name: &'a str, mut values: Capture) {
        let previous = self.bindings.captures.get(name);
        // A common output proves introduction across different inputs. Keep
        // that proof even if a later guarded assignment removes the output.
        values.introduced_under = if values.definite.is_empty() {
            Capture::introduction(i, previous, &self.bindings.choices)
        } else {
            None
        };
        values.speculative = values.introduced_under.is_some()
            && previous.is_none_or(|old| old.speculative)
            && (matches!(self.witness, Some(Check::Negated))
                || self
                    .unions
                    .iter()
                    .any(|scope| scope.introduced.contains_key(name)));
        let previously_speculative = previous.map(|capture| capture.speculative);
        let speculative = values.speculative;
        if previous != Some(&values) {
            drop(
                Rc::make_mut(&mut self.bindings)
                    .captures
                    .insert(name, values),
            );
            self.writes += 1;
        }
        self.record_private_write(name, previously_speculative, speculative);
    }

    fn record_private_write(
        &mut self,
        name: &'a str,
        previously_speculative: Option<bool>,
        speculative: bool,
    ) {
        let origin = (self.negation_depth != 0).then_some(self.negation_depth);
        if let Some(previously_speculative) = previously_speculative {
            let private = if origin.is_some() {
                speculative
            } else {
                previously_speculative
            };
            if let Some(index) = self.unions.iter().rposition(|scope| {
                scope.introduced.get(name).is_some_and(|entry| {
                    entry.private
                        && entry.origin.is_none()
                        && (private || entry.positive_writes.is_some())
                })
            }) && let Some(entry) = Rc::make_mut(&mut self.unions)[index]
                .introduced
                .get_mut(name)
            {
                if origin.is_some() {
                    // An active ancestor's grant still covers its nested probes.
                    entry.origin = origin;
                } else {
                    let guard = Conditions::retained(&self.bindings.choices);
                    let writes = if let Some(previous) = &entry.positive_writes {
                        let mut writes = (**previous).clone();
                        writes.include(&guard);
                        Rc::new(writes)
                    } else {
                        guard
                    };
                    if entry.positive_writes.as_ref() == Some(&writes) {
                        return;
                    }
                    entry.positive_writes = Some(writes);
                }
                // An unchanged capture can still gain visibility.
                self.writes += 1;
            }
        } else if speculative && let Some(scope) = Rc::make_mut(&mut self.unions).last_mut() {
            drop(scope.introduced.insert(
                name,
                Introduction {
                    origin,
                    private: true,
                    positive_writes: None,
                },
            ));
        }
    }

    fn needs_probe(&self, selector: &Selector<'_>) -> bool {
        if !self.graph.has_partial_vertices() && !self.graph.has_excluded_edges() {
            return false;
        }
        if selector.attribute_reads != AttributeReads::None
            || !self.bindings.choices.unconditional()
        {
            return true;
        }
        let is_conditional =
            |capture: &Capture| capture.possible.is_some() || capture.introduced_under.is_some();
        if selector.stream_len == 0 || !self.bindings.captures.values().any(is_conditional) {
            return false;
        }
        let mut reads = BTreeSet::new();
        !selector.collect_reads(&mut reads)
            || reads
                .into_iter()
                .filter_map(|name| self.bindings.captures.get(name))
                .any(is_conditional)
    }

    fn binding(&mut self, i: usize, name: &str, arg: &'a Selector<'a>) -> Capture {
        // Record path choices before the producer backtracks. Nested stores
        // must run in this probe so later reads can restore those choices.
        if self.probe.is_some_and(Evidence::allows_unknown_errors) {
            let mut values = Candidates::new();
            self.collect_candidates(i, &arg.steps, &mut values);
            if !self.bindings.choices.unconditional()
                && let Some(previous) = self.bindings.captures.get(name)
            {
                let outside = Conditions::default().without(&self.bindings.choices);
                previous.retain_where(&outside, &mut values);
            }
            return Capture::from_candidates(values);
        }
        let possible = if self.needs_probe(arg)
            && (arg.stream_len != 0 || arg.reads_attribute(Attribute::reads_traits))
        {
            let mut probe = self.probe(&self.bindings, None);
            let mut values = Candidates::new();
            probe.collect_candidates(i, &arg.steps, &mut values);
            // Guarded writes can restore the initial bindings. Ordinary
            // replay would then read stale intermediate values.
            if self.probe.is_none() {
                self.apply_effects(probe);
                return Capture::from_candidates(values);
            }
            Some(Rc::new(values))
        } else {
            None
        };
        let definite = self.capture(i, arg);
        let mut possible = possible.filter(|values| values.keys().any(|j| !definite.contains(j)));
        if let Some(values) = &mut possible {
            let always = Choices::default();
            Rc::make_mut(values).extend(definite.iter().map(|&j| (j, Rc::clone(&always))));
        }
        Capture {
            definite,
            possible,
            introduced_under: None,
            speculative: false,
        }
    }

    fn apply_effects(&mut self, probe: Self) {
        if self.bindings != probe.bindings {
            self.bindings = probe.bindings;
            self.writes += 1;
        }
    }

    fn capture(&mut self, i: usize, selector: &'a Selector<'a>) -> Rc<Matches> {
        if self.probe.is_some() {
            let mut output = Matches::new();
            self.collect(i, &selector.steps, &mut output);
            return Rc::new(output);
        }
        let starts = if selector.stream_len == 0 {
            Matches::from([i])
        } else {
            let mut output = Matches::new();
            self.collect(i, &selector.steps[..selector.stream_len], &mut output);
            output
        };
        self.graph
            .evaluate(selector, Rc::new(starts), Goal::Set, Evidence::ORDINARY)
            .collect()
    }

    fn collect(&mut self, i: usize, steps: &'a [Step<'a>], output: &mut Matches) {
        let _ = self.run(i, steps, &mut |j, _| {
            let _ = output.insert(j);
            false
        });
    }

    // A probe's snapshot includes its endpoint conditions. Replay both the
    // narrowed conditions and the stores, even when the predicate failed.
    fn cached_predicate(
        &mut self,
        i: usize,
        arg: &'a Predicate<'a>,
        run: impl FnOnce(&mut Self, &Rc<Bindings<'a>>) -> bool,
    ) -> bool {
        let generation = self.writes;
        let speculative = self.probe.is_some();
        let evaluate = || {
            let key = std::ptr::from_ref(arg);
            let before = self.snapshot(Rc::clone(&self.bindings));
            if let Some((changes, matched)) = self
                .predicates
                .get(&key)
                .and_then(|effects| effects.lookup(i, before.clone()))
            {
                changes.apply(&mut self.bindings, &mut self.unions, &mut self.writes);
                return (*matched, self.writes == generation);
            }
            let matched = run(self, &before.bindings);
            if speculative || self.writes != generation {
                let after = self.snapshot(Rc::clone(&self.bindings));
                self.predicates.entry(key).or_default().remember(
                    i,
                    before,
                    &after,
                    matched,
                    self.graph.nodes.len(),
                );
            }
            (matched, self.writes == generation)
        };
        // Generation numbers are local to the ordinary evaluation.
        if speculative {
            evaluate().0
        } else {
            arg.cached_binding(i, generation, evaluate)
        }
    }

    fn test(&mut self, i: usize, arg: &'a Predicate<'a>, check: Check) -> bool {
        let membership = matches!(check, Check::Membership);
        if self.probe.is_none() && arg.selector.stream_len == 0 {
            if self.graph.has_required_traits && matches!(check, Check::Negated) {
                let evidence = arg.negated_mode(self.graph, Evidence::ORDINARY);
                return arg.check(
                    self.graph,
                    (i, ErrorValue::Unassigned),
                    Goal::Exists,
                    evidence,
                ) != Some(false);
            }
            let evidence = if matches!(check, Check::Negated) {
                arg.negated_mode(self.graph, Evidence::ORDINARY)
            } else {
                Evidence::ORDINARY
            };
            return arg.test(self.graph, i, membership, evidence);
        }
        let goal = self.graph.predicate_goal(i, membership);
        if let [Step::Get(name)] = arg.selector.steps.as_slice()
            && let Some((capture, None)) = self.visible_capture(name)
            && capture.possible.is_none()
        {
            return goal.accepts(&capture.definite);
        }
        self.cached_predicate(i, arg, |ctx, before| {
            let graph = ctx.graph;
            let selector = &arg.selector;
            if let Some(evidence) = ctx.probe {
                // A possible negation needs only the absence of a definite
                // witness. A definite negation must exclude even possible ones.
                let negated = matches!(check, Check::Negated);
                if negated {
                    ctx.negation_depth += 1;
                    ctx.probe = Some(arg.negated_mode(graph, evidence.negate_errors()));
                }
                let matched = ctx.run(i, &selector.steps, &mut |j, _| goal.accepts_index(j));
                ctx.probe = Some(evidence);
                if negated {
                    ctx.leave_negation();
                }
                return matched;
            }
            // Keep the entire pure suffix together: a captured error must
            // satisfy every local filter under the same assumption.
            let negated = matches!(check, Check::Negated) && ctx.needs_probe(selector);
            let mut end = selector.stream_len;
            if negated {
                while end > 0 && !selector.steps[end - 1].uses_variables() {
                    end -= 1;
                }
            }
            let (stream, tail) = selector.steps.split_at(end);
            let mut possible = false;
            let matched = ctx.run(i, stream, &mut |j, _| {
                if tail.is_empty() {
                    return goal.accepts_index(j);
                }
                let starts = Rc::new(Matches::from([j]));
                if goal.satisfied(&graph.evaluate_steps(
                    tail,
                    starts,
                    goal,
                    Some(selector),
                    Evidence::ORDINARY,
                )) {
                    return true;
                }
                // A possible witness defeats negation but must not stop
                // later paths from performing their writes.
                if negated && !graph.has_missing_errors && !possible {
                    let evidence = graph.negated_evidence(Evidence::POSSIBLE);
                    possible = goal.satisfied(&graph.resolve_errors(
                        [(j, ErrorValue::Unassigned)].into(),
                        tail,
                        goal,
                        evidence,
                        Some(&arg.possible_continuations[evidence.edge_index()]),
                    ));
                }
                false
            });
            if !negated {
                return matched;
            }
            // Ordinary paths can read a stale capture or miss a name
            // established by complementary writes.
            if ctx.possible(i, &selector.steps, before)
                || (!graph.has_missing_errors && (matched || possible))
            {
                return true;
            }
            let mut probe = ctx.probe(before, None);
            drop(probe.witnesses(i, std::slice::from_ref(arg), check));
            for (&name, value) in &probe.bindings.captures {
                if ctx.bindings.captures.contains_key(name) || value.is_established(&before.choices)
                {
                    ctx.store(i, name, value.clone());
                }
            }
            false
        })
    }

    fn local_evidence(&self, check: impl Fn(Scope<'_>) -> Option<bool>) -> LocalEvidence {
        let required = OnceCell::new();
        let optional = OnceCell::new();
        let mut hits = Conditions(Vec::new());
        let mut uncertain = Conditions(Vec::new());
        for optional_class in [Mask::ABSENT, Mask::CLIENT, Mask::SERVER] {
            let results = choices(self.graph, Some(self), &required, |scope| {
                check(scope.with_class(&optional, optional_class))
            });
            if required.get().is_none() && optional.get().is_none() {
                return LocalEvidence::Fixed(results[0]);
            }
            for (required_class, result) in [Mask::CLIENT, Mask::SERVER].into_iter().zip(results) {
                let mut term = Term::default();
                if let Some(&id) = required.get() {
                    let _ = term.restrict(id, Mask::new(Mask::REQUIRED, required_class));
                }
                if let Some(&id) = optional.get() {
                    let _ = term.restrict(id, Mask::new(Mask::OPTIONAL, optional_class));
                }
                match result {
                    Some(true) => hits.add(term),
                    None => uncertain.add(term),
                    Some(false) => {}
                }
            }
            if optional.get().is_none() {
                break;
            }
        }
        LocalEvidence::Guarded { hits, uncertain }
    }

    fn local_filter(
        &mut self,
        node: &'a Vertex<'a>,
        step: &'a Step<'a>,
        evidence: Evidence,
    ) -> bool {
        loop {
            let (hits, uncertain) = match self.local_evidence(|scope| step.local_match(node, scope))
            {
                LocalEvidence::Fixed(Some(hit)) => return hit,
                LocalEvidence::Fixed(None) => {
                    if evidence.allows_unknown_errors() {
                        self.mark_incomplete();
                    }
                    return evidence.allows_unknown_errors()
                        || evidence.probes_mixins() && node.eligible_traits.is_some();
                }
                LocalEvidence::Guarded { hits, uncertain } => (hits, uncertain),
            };
            if !evidence.allows_unknown_errors() {
                return self.bindings.choices.without(&hits).0.is_empty();
            }
            let unresolved = self.bindings.choices.intersect(&uncertain);
            let mut possible = hits.clone();
            possible.include(&uncertain);
            let narrowed = self.bindings.choices.intersect(&possible);
            if narrowed.0.is_empty() {
                return false;
            }
            if narrowed != *self.bindings.choices && !unresolved.0.is_empty() {
                // A forced class can expose another scoped assertion.
                self.set_choices(Rc::new(narrowed));
                continue;
            }
            let mut paths = self.bindings.choices.intersect(&hits);
            for mut term in unresolved.0 {
                term.incomplete = true;
                paths.add(term);
            }
            self.set_choices(Rc::new(paths));
            return true;
        }
    }

    fn witnesses(&mut self, i: usize, args: &'a [Predicate<'a>], check: Check) -> Conditions {
        let negated = matches!(check, Check::Negated);
        let goal = self
            .graph
            .predicate_goal(i, matches!(check, Check::Membership));
        if negated {
            self.negation_depth += 1;
        }
        let parent = self.witness;
        if !matches!(parent, Some(Check::Negated)) {
            self.witness = Some(check);
        }
        let initial = Rc::clone(&self.bindings.choices);
        let evidence = self.probe;
        if matches!(check, Check::Negated) {
            self.probe = evidence.map(|mode| self.graph.negated_evidence(mode));
        }
        let mut result = Conditions(Vec::new());
        for arg in args {
            self.set_choices(Rc::clone(&initial));
            let complete = self.stream(
                i,
                &arg.selector.steps,
                &mut result,
                &mut |j, ctx, result| {
                    if goal.accepts_index(j) {
                        result.include(&ctx.bindings.choices);
                        return result.unconditional() || initial.without(result).0.is_empty();
                    }
                    false
                },
            );
            if complete {
                result = (*initial).clone();
                break;
            }
        }
        self.set_choices(initial);
        self.probe = evidence;
        self.witness = parent;
        if negated {
            self.leave_negation();
        } else if parent.is_none() {
            self.discard_speculative_names();
        }
        result
    }

    fn exclude(&mut self, witnesses: &Conditions) -> bool {
        let remaining = self.bindings.choices.without(witnesses);
        if remaining.0.is_empty() {
            return false;
        }
        self.set_choices(Rc::new(remaining));
        true
    }

    // Sibling alternatives resume with the original choices. Keep guarded
    // writes until the enclosing predicate has finished all its arms.
    fn discard_speculative_names(&mut self) {
        if !self.bindings.captures.values().any(|c| c.speculative) {
            return;
        }
        let bindings = Rc::make_mut(&mut self.bindings);
        bindings.captures.retain(|name, capture| {
            if self
                .unions
                .iter()
                .any(|scope| scope.introduced.contains_key(name))
            {
                return true;
            }
            let keep = !capture.speculative || capture.is_established(&bindings.choices);
            capture.speculative = false;
            keep
        });
        self.writes += 1;
    }

    fn qualify(
        &mut self,
        i: usize,
        args: &'a [Predicate<'a>],
        inherited: Option<Choices>,
    ) -> Option<Choices> {
        if !self.probe.is_some_and(Evidence::allows_unknown_errors) {
            let qualified = inherited.is_some()
                || if self.probe.is_none()
                    && self.needs_probe(&args[0].selector)
                    && args[0].selector.stream_len != 0
                {
                    self.guaranteed_witness(i, &args[..1], Check::Exists)
                } else {
                    self.test(i, &args[0], Check::Exists)
                };
            return (qualified
                && !args
                    .get(1)
                    .is_some_and(|arg| self.test(i, arg, Check::Negated)))
            .then(|| Rc::clone(&self.bindings.choices));
        }
        // A child only needs to qualify where its parent did not. Run the
        // disqualifier on the combined paths and pass the survivors on.
        let mut qualified = inherited.unwrap_or_else(|| Rc::new(Conditions(Vec::new())));
        if self.exclude(&qualified) {
            let local = self.witnesses(i, &args[..1], Check::Exists);
            Rc::make_mut(&mut qualified).include(&local);
        }
        if qualified.0.is_empty() {
            return None;
        }
        self.set_choices(qualified);
        if let Some(exclude) = args.get(1) {
            let excluded = self.witnesses(i, std::slice::from_ref(exclude), Check::Negated);
            if !self.exclude(&excluded) {
                return None;
            }
        }
        Some(Rc::clone(&self.bindings.choices))
    }

    fn guaranteed_witness(&mut self, i: usize, args: &'a [Predicate<'a>], check: Check) -> bool {
        let mut probe = self.probe(&self.bindings, None);
        let result = probe.witnesses(i, args, check);
        self.apply_effects(probe);
        result.unconditional()
    }

    fn grouped_graph_filter(&mut self, i: usize, step: &Step<'_>) -> bool {
        let node = self.graph.vertex(i);
        let id = std::ptr::from_ref(node).cast();
        let domain = if node.requires_error() {
            Mask::REQUIRED
        } else {
            Mask::OPTIONAL
        };
        let value = match self.available(id, domain) {
            Mask::CLIENT => ErrorValue::Client,
            Mask::SERVER => ErrorValue::Server,
            Mask::ABSENT => ErrorValue::Absent,
            _ => ErrorValue::Unassigned,
        };
        let evidence = self.probe.unwrap_or(Evidence::ORDINARY);
        let result = self.graph.error_filter((i, value), step, evidence);
        if result.is_none() && evidence.allows_unknown_errors() {
            self.mark_incomplete();
            true
        } else {
            result == Some(true)
        }
    }

    fn filter(&mut self, i: usize, step: &'a Step<'a>) -> bool {
        let graph = self.graph;
        let node = graph.vertex(i);
        if let Some(evidence) = self.probe
            && step.is_local()
        {
            return self.local_filter(node, step, evidence);
        }
        match step {
            Step::Type(name) => is_kind(node.kind, name),
            Step::Local(_) if !step.is_local() => self.grouped_graph_filter(i, step),
            Step::Attribute(_) | Step::Local(_) => {
                alternatives(graph, Some(self), |scope| step.local_match(node, scope)) == Some(true)
            }
            _ if self.probe.is_none() && node.traits.is_none() && !step.uses_variables() => {
                graph.matches_filter(step, i, Evidence::ORDINARY)
            }
            _ if self.probe.is_some_and(Evidence::allows_unknown_errors)
                || (self.probe.is_none()
                    && matches!(step, Step::Test(_) | Step::In(_))
                    && step.uses_variables()
                    && match step {
                        Step::Test(args) => args.iter().any(|arg| self.needs_probe(&arg.selector)),
                        Step::In(arg) => self.needs_probe(&arg.selector),
                        _ => false,
                    }
                    && !step.is_local()) =>
            {
                let (args, check) = match step {
                    Step::Test(args) => (args.as_slice(), Check::Exists),
                    Step::In(arg) => (std::slice::from_ref(arg.as_ref()), Check::Membership),
                    Step::Not(arg) => (std::slice::from_ref(arg.as_ref()), Check::Negated),
                    _ => unreachable!("local probes handled above"),
                };
                // The first arm identifies the entire ordered predicate.
                self.cached_predicate(i, &args[0], |ctx, _| {
                    if ctx.probe.is_none() {
                        return ctx.guaranteed_witness(i, args, check);
                    }
                    let conditions = ctx.witnesses(i, args, check);
                    if matches!(check, Check::Negated) {
                        let accepted = ctx.exclude(&conditions);
                        if ctx.witness.is_none() {
                            ctx.discard_speculative_names();
                        }
                        accepted
                    } else {
                        ctx.accepts(&conditions)
                    }
                })
            }
            Step::Test(args) => {
                let mut coverage = Coverage::default();
                args.iter().any(|arg| {
                    if self.probe.is_none() && graph.has_partial_vertices() && arg.selector.is_local
                    {
                        coverage.include(self, node, &arg.selector) != Arm::Miss
                    } else {
                        self.test(i, arg, Check::Exists)
                    }
                }) || (self.probe.is_none()
                    && graph.has_missing_errors
                    && !step.uses_variables()
                    && !step.is_local()
                    && step.reads_attribute(Attribute::reads_traits)
                    && self
                        .probe(&self.bindings, None)
                        .witnesses(i, args, Check::Exists)
                        .unconditional())
            }
            Step::Not(arg) | Step::In(arg)
                if arg.selector.is_local
                    && (graph.has_required_traits || step.uses_variables()) =>
            {
                alternatives(self.graph, Some(self), |scope| {
                    step.local_match(node, scope)
                })
                .unwrap_or_else(|| {
                    graph.has_missing_errors
                        && matches!(step, Step::Not(_))
                        && !self.possible(i, &arg.selector.steps, &self.bindings)
                })
            }
            Step::Not(arg) => !self.test(i, arg, Check::Negated),
            Step::In(arg) => self.test(i, arg, Check::Membership),
            _ => unreachable!("producer evaluated by the stream"),
        }
    }

    // Skip definite misses only. An uncertain earlier emission could read
    // an old value before a later member reaches the overwrite.
    fn first_store_input(&self, source: &Matches, filters: &[Step<'_>]) -> Option<usize> {
        'candidate: for &i in source {
            for step in filters {
                if !alternatives(self.graph, None, |scope| {
                    step.local_match(self.graph.vertex(i), scope)
                })? {
                    continue 'candidate;
                }
            }
            return Some(i);
        }
        None
    }

    // The first surviving emission must execute each overwrite unconditionally.
    // Only the key drops old values; replay restores the complete result.
    fn read_key(&self, name: &'a str, tail: &'a [Step<'a>]) -> Rc<Bindings<'a>> {
        let mut key = Rc::clone(&self.bindings);
        let Some(source) = key.captures.get(name) else {
            return key;
        };
        if !key.choices.unconditional()
            || (self.probe.is_some() && source.possible.is_some())
            || matches!(self.visible_capture(name), Some((_, Some(_))))
        {
            return key;
        }
        let prefix = tail
            .iter()
            .take_while(|s| s.is_independent_filter())
            .count();
        if !matches!(tail.get(prefix), Some(Step::Store(..))) {
            return key;
        }
        let Some(first) = self.first_store_input(&source.definite, &tail[..prefix]) else {
            return key;
        };
        let mut reads = BTreeSet::from([name]);
        for step in &tail[prefix..] {
            if step.is_independent_filter()
                && alternatives(self.graph, None, |scope| {
                    step.local_match(self.graph.vertex(first), scope)
                }) == Some(true)
            {
                continue;
            }
            let Step::Store(target, arg) = step else {
                break;
            };
            if !arg.collect_reads(&mut reads) {
                break;
            }
            if !reads.contains(target) && key.captures.contains_key(target) {
                drop(Rc::make_mut(&mut key).captures.remove(target));
            }
        }
        key
    }

    // Only syntactically nested evaluations recurse. A long sequence or
    // repeated fan-out uses an explicit stack of pending continuations.
    fn run(
        &mut self,
        start: usize,
        steps: &'a [Step<'a>],
        should_stop: &mut dyn FnMut(usize, &Self) -> bool,
    ) -> bool {
        self.stream(
            start,
            steps,
            &mut Conditions(Vec::new()),
            &mut |j, ctx, _| should_stop(j, ctx),
        )
    }

    fn stream(
        &mut self,
        start: usize,
        steps: &'a [Step<'a>],
        covered: &mut Conditions,
        should_stop: &mut dyn FnMut(usize, &Self, &mut Conditions) -> bool,
    ) -> bool {
        let union_depth = self.unions.len();
        let mut event = 0;
        let mut pending = vec![Frame::new(
            Source::Shapes(Box::new(std::iter::once(start))),
            Path {
                steps,
                receiver: None,
            },
            &self.bindings,
        )];
        while !pending.is_empty() {
            let index = pending.len() - 1;
            let Some((i, mut path)) = pending[index].resume(self, index, covered) else {
                if let Some(frame) = pending.pop() {
                    frame.finish(&mut pending, self, covered);
                }
                continue;
            };
            loop {
                let Some((step, tail)) = path.steps.split_first() else {
                    if let Some(receiver) = path.receiver {
                        if let Some(next) = pending[receiver].receive(i, self) {
                            event += 1;
                            pending[receiver].received = event;
                            path = next;
                            continue;
                        }
                    } else if should_stop(i, self, covered) {
                        while self.unions.len() > union_depth {
                            self.close_union_scope();
                        }
                        return true;
                    }
                    break;
                };
                path.steps = tail;
                let keep = match step {
                    Step::Store(name, arg) => {
                        let values = self.binding(i, name, arg);
                        // Nested captures may have changed the binding during evaluation.
                        self.store(i, name, values);
                        true
                    }
                    Step::Type(_)
                    | Step::Attribute(_)
                    | Step::Local(_)
                    | Step::Test(_)
                    | Step::Not(_)
                    | Step::In(_) => self.filter(i, step),
                    _ => {
                        self.start_producer(i, step, path, &mut pending, covered, event);
                        break;
                    }
                };
                if !keep {
                    break;
                }
            }
        }
        false
    }

    fn start_producer(
        &mut self,
        i: usize,
        step: &'a Step<'a>,
        mut path: Path<'a>,
        pending: &mut Vec<Frame<'a>>,
        covered: &Conditions,
        event: usize,
    ) {
        let receiver = path.receiver.unwrap_or(0);
        let owner = &mut pending[receiver];
        let mut completion = None;
        if let Step::Get(name) = step {
            let before = self.snapshot(self.read_key(name, path.steps));
            if let Some((changes, _)) = owner
                .reads
                .get(&path.steps.len())
                .and_then(|cache| cache.lookup(0, before.clone()))
            {
                changes.apply(&mut self.bindings, &mut self.unions, &mut self.writes);
                return;
            }
            completion = Some(Completion::Read {
                before,
                received: owner.received,
            });
        }
        if !owner.should_expand(self.writes, step, path.steps.len(), i) {
            return;
        }
        let Some(source) = self.source(i, step, &mut path, pending) else {
            return;
        };
        let mut owns_union_effects = false;
        if matches!(source, Source::Union(..) | Source::ErrorUnion(_)) {
            let step = std::ptr::from_ref(step);
            let mut before = self.snapshot(Rc::clone(&self.bindings));
            before.covered = (!covered.0.is_empty()).then(|| covered.clone());
            if let Some((changes, wrote)) = pending[receiver]
                .completed_unions
                .get(&step)
                .and_then(|cache| cache.lookup(i, before.clone()))
            {
                changes.apply(&mut self.bindings, &mut self.unions, &mut self.writes);
                // Transient writes can leave the bindings equal but still
                // invalidate the receiver's generation-based duplicate check.
                self.writes += usize::from(*wrote);
                return;
            }
            completion = Some(Completion::Union {
                before,
                step,
                input: i,
                event,
                generation: self.writes,
            });
            // ErrorUnion only runs outside probes, so it never opens a scope.
            owns_union_effects = self.probe.is_some() && self.witness.is_none();
            if owns_union_effects {
                Rc::make_mut(&mut self.unions).push(UnionEffects {
                    choices: Rc::clone(&self.bindings.choices),
                    introduced: BTreeMap::new(),
                });
            }
        }
        let mut frame = Frame::new(source, path, &self.bindings);
        frame.completion = completion;
        frame.owns_union_effects = owns_union_effects;
        pending.push(frame);
    }

    fn source(
        &self,
        i: usize,
        step: &'a Step<'a>,
        path: &mut Path<'a>,
        frames: &[Frame<'a>],
    ) -> Option<Source<'a>> {
        let graph = self.graph;
        let evidence = self.probe.unwrap_or(Evidence::ORDINARY);
        Some(match step {
            Step::Get(name) => {
                // A later store may replace this binding during iteration.
                let (capture, guard) = self.visible_capture(name)?;
                if let Some(guard) = guard {
                    let mut values = Candidates::new();
                    capture.retain_where(guard, &mut values);
                    return Some(Source::Candidates(Rc::new(values), 0));
                }
                if self.probe.is_some()
                    && let Some(values) = &capture.possible
                {
                    return Some(Source::Candidates(Rc::clone(values), 0));
                }
                let values = Rc::clone(&capture.definite);
                Source::Shapes(Box::new(shared_shapes(values)))
            }
            Step::Union(args)
                if self.probe.is_none()
                    && graph.has_missing_errors
                    && (graph.vertex(i).requires_error()
                        || step.reads_attribute(Attribute::reads_traits))
                    && !step.uses_variables()
                    && !step.is_local() =>
            {
                Source::ErrorUnion(Box::new(ErrorUnion::new(i, args, *path, frames)))
            }
            Step::Union(args) => Source::Union(i, args.iter(), Coverage::default()),
            // A receiver or a downstream write can observe discovery order.
            // Only split the seed from the frontier for a read-only tail.
            Step::Recursive(arg, cache)
                if self.probe.is_none()
                    && path.receiver.is_none()
                    && arg.stream_len == 0
                    && path.steps.iter().all(Step::is_simple_filter) =>
            {
                let start = Rc::new(Matches::from([i]));
                let output = cache.ordinary[Evidence::ORDINARY.index()].search(
                    start,
                    Goal::Set,
                    graph.nodes.len(),
                    |starts, goal| graph.evaluate(arg, starts, goal, Evidence::ORDINARY),
                );
                // Independent filters commute with binding reads. Keep full
                // closures for cycle detection and recheck bindings on emission.
                let mut filtered = cache.filtered.borrow_mut();
                let mut sets = vec![output.local];
                for (root, closure) in output.fixed {
                    let values = filtered.entry(root).or_insert_with(|| {
                        path.steps
                            .iter()
                            .filter(|step| !step.uses_variables())
                            .fold(closure, |current, step| {
                                graph.apply_steps(
                                    std::slice::from_ref(step),
                                    current,
                                    Evidence::ORDINARY,
                                )
                            })
                    });
                    sets.push(Rc::clone(values));
                }
                Source::Shapes(Box::new(sets.into_iter().flat_map(shared_shapes)))
            }
            Step::Recursive(arg, _) => Source::Recursive(
                &arg.steps,
                VecDeque::from([(i, Rc::clone(&self.bindings.choices))]),
                Candidates::new(),
            ),
            Step::TopDown(args) => Source::TopDown(args, Walk::new(i)),
            Step::Neighbor(reverse, labels, kind) => Source::Shapes(Box::new(
                graph.neighbors_of_kind(i, *reverse, labels, *kind, evidence),
            )),
            Step::Closure => Source::Shapes(Box::new(graph.walk_closure(i, evidence))),
            Step::Root(_, arg, results) => {
                if self.probe.is_some() {
                    return Some(Source::Candidates(
                        self.root_candidates(arg, results, evidence),
                        0,
                    ));
                }
                // Preserve order and repeated emissions before a write.
                let count = path
                    .steps
                    .iter()
                    .take_while(|step| step.is_single_filter())
                    .count();
                let (filters, tail) = path.steps.split_at(count);
                path.steps = tail;
                let seeds = graph.root_seeds(arg, results, Evidence::ORDINARY);
                let values = if filters.is_empty() {
                    seeds
                } else {
                    results.filtered.get_or_init(|| {
                        graph.apply_steps(filters, Rc::clone(seeds), Evidence::ORDINARY)
                    })
                };
                Source::Shapes(Box::new(values.iter().copied()))
            }
            _ => unreachable!("filter evaluated inline"),
        })
    }
}

fn shared_shapes(values: Rc<Matches>) -> impl Iterator<Item = usize> {
    let mut start = 0;
    std::iter::from_fn(move || {
        let &next = values.range(start..).next()?;
        start = next + 1;
        Some(next)
    })
}
