//! Guards on shared client/server choices for unresolved error endpoints.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::{ErrorEvidence as Evidence, ErrorState, ErrorValue, Shared};

type Pin = (usize, usize);
type Pins = Rc<Vec<Pin>>;

// Wide alternatives of individual pins and their complements stay factored.
// Only the number of mixed conjunctions is bounded.
const MIXED_LIMIT: usize = 8;

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Witness {
    Fail,
    Pass,
    Pin(Pin),
    Any(Pins),
    All(Pins),
    Mixed(Rc<Mixed>),
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Mixed {
    singles: Vec<Pin>,
    terms: Vec<Pins>,
}

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Guard {
    positive: Witness,
    exclusion: Option<Rc<Exclusion>>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Exclusion {
    possible: Witness,
    definite: Witness,
}

impl Guard {
    pub(super) fn positive(positive: Witness) -> Self {
        Self {
            positive,
            exclusion: None,
        }
    }

    pub(super) fn exclusion(possible: Witness, definite: Witness) -> Self {
        if possible == Witness::Fail || definite == Witness::Pass {
            return Self::positive(possible);
        }
        Self {
            positive: Witness::Pass,
            exclusion: Some(Rc::new(Exclusion { possible, definite })),
        }
    }

    pub(super) fn unrestricted(&self) -> Option<&Witness> {
        self.exclusion.is_none().then_some(&self.positive)
    }

    pub(super) fn and(&self, other: &Self, mode: Evidence) -> Self {
        let positive = self.positive.and(&other.positive, mode);
        if positive == Witness::Fail {
            return Self::positive(positive);
        }
        let exclusion = match (&self.exclusion, &other.exclusion) {
            (Some(left), Some(right)) if left != right => {
                let possible = left.possible.and(&right.possible, Evidence::Possible);
                if possible == Witness::Fail {
                    return Self::positive(Witness::Fail);
                }
                let definite = left.definite.and(&right.definite, Evidence::Definite);
                Some(Rc::new(Exclusion { possible, definite }))
            }
            (left, right) => left.clone().or_else(|| right.clone()),
        };
        Self {
            positive,
            exclusion,
        }
    }

    fn requirements(&self) -> Option<[&[Pin]; 3]> {
        let positive = self.positive.requirements()?;
        self.exclusion
            .as_ref()
            .map_or(Some([positive, &[], &[]]), |exclusion| {
                Some([
                    positive,
                    exclusion.possible.requirements()?,
                    exclusion.definite.requirements()?,
                ])
            })
    }
}

// Condition trees share guarded continuations. Joining a prefix to a
// shared choice never distributes over all the suffix's alternatives.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Condition {
    Leaf(Guard),
    Any(Disjunction),
    All(Disjunction),
}

type Disjunction = Shared<Vec<Condition>>;
type Projections = BTreeMap<(*const Vec<Condition>, Evidence), (Disjunction, Witness)>;

#[derive(Default)]
pub(super) struct Coverage {
    // Keep the disjunction alive as long as its address is a cache key.
    projections: Projections,
}

impl Condition {
    pub(super) fn positive(witness: Witness) -> Self {
        Self::Leaf(Guard::positive(witness))
    }

    pub(super) fn unrestricted(&self) -> Option<&Witness> {
        match self {
            Self::Leaf(guard) => guard.unrestricted(),
            _ => None,
        }
    }

    pub(super) fn and(&self, suffix: &Self, mode: Evidence) -> Self {
        match (self.unrestricted(), suffix.unrestricted()) {
            (Some(Witness::Fail), _) | (_, Some(Witness::Fail)) => Self::positive(Witness::Fail),
            (Some(Witness::Pass), _) => suffix.clone(),
            (_, Some(Witness::Pass)) => self.clone(),
            _ => match (self, suffix) {
                (Self::Leaf(left), Self::Leaf(right)) => Self::Leaf(left.and(right, mode)),
                _ => Self::all(self.factors().iter().chain(suffix.factors()).cloned()),
            },
        }
    }

    fn factors(&self) -> &[Self] {
        match self {
            Self::All(factors) => factors,
            _ => std::slice::from_ref(self),
        }
    }

    fn all(factors: impl IntoIterator<Item = Self>) -> Self {
        // An iteration may reapply an earlier guard in a different order.
        // Compare the conjunction by its distinct factors, not by its path.
        let mut factors: Vec<_> = factors.into_iter().collect();
        factors.sort_unstable();
        factors.dedup();
        match factors.as_slice() {
            [] => Self::positive(Witness::Pass),
            [only] => only.clone(),
            _ => Self::All(Shared(Rc::new(factors))),
        }
    }

    pub(super) fn any(conditions: impl IntoIterator<Item = Self>) -> Self {
        let mut conditions = conditions.into_iter().peekable();
        let Some(first) = conditions.next() else {
            return Self::positive(Witness::Fail);
        };
        if conditions.peek().is_none() {
            return first;
        }
        let mut candidates = vec![first];
        candidates.extend(conditions);
        let mut seen = BTreeSet::new();
        let mut arms = Vec::new();
        while let Some(condition) = candidates.pop() {
            match condition.unrestricted() {
                Some(Witness::Pass) => return condition,
                Some(Witness::Fail) => continue,
                _ => {}
            }
            if let Self::Any(disjunction) = &condition {
                // Flatten OR only, visiting a shared disjunction once.
                if seen.insert(disjunction.clone()) {
                    candidates.extend(disjunction.iter().cloned());
                }
            } else {
                arms.push(condition);
            }
        }
        let mut shared = BTreeMap::<Disjunction, Vec<Self>>::new();
        let mut factored = Vec::new();
        for condition in Self::absorb(arms) {
            if let Self::All(factors) = &condition
                && let Some((index, Self::Any(suffix))) = factors.iter().enumerate().next_back()
            {
                // (a AND suffix) OR (b AND suffix) needs one suffix.
                shared
                    .entry(suffix.clone())
                    .or_default()
                    .push(Self::all(factors[..index].iter().cloned()));
            } else {
                factored.push(condition);
            }
        }
        for (suffix, prefixes) in shared {
            factored.push(Self::any(prefixes).and(&Self::Any(suffix), Evidence::Ordinary));
        }
        let mut arms = Self::absorb(factored);
        match arms.len() {
            0 => Self::positive(Witness::Fail),
            1 => arms.pop().unwrap_or_else(|| Self::positive(Witness::Fail)),
            _ => Self::Any(Shared(Rc::new(arms))),
        }
    }

    fn absorb(mut arms: Vec<Self>) -> Vec<Self> {
        arms.sort_unstable();
        arms.dedup();
        if arms.len() < 2 {
            return arms;
        }
        let mut redundant = BTreeSet::new();
        let mut requirements = BTreeMap::<usize, Vec<(usize, [&[Pin]; 3])>>::new();
        let mut conjunctions = BTreeMap::<usize, Vec<&[Self]>>::new();
        let mut covered = BTreeMap::new();
        for (index, arm) in arms.iter().enumerate() {
            match arm {
                Self::Leaf(guard) => {
                    if let Some(required) = guard.requirements() {
                        let count = required.iter().map(|pins| pins.len()).sum();
                        requirements
                            .entry(count)
                            .or_default()
                            .push((index, required));
                    }
                }
                Self::All(factors) => {
                    let absorbed = factors.iter().any(|factor| match factor {
                        Self::Any(choices) => {
                            *covered.entry(Rc::as_ptr(&choices.0)).or_insert_with(|| {
                                choices
                                    .iter()
                                    .all(|choice| arms.binary_search(choice).is_ok())
                            })
                        }
                        _ => arms.binary_search(factor).is_ok(),
                    });
                    if absorbed
                        || conjunctions.range(..factors.len()).any(|(_, shorter)| {
                            shorter.iter().any(|term| {
                                term.iter()
                                    .all(|factor| factors.binary_search(factor).is_ok())
                            })
                        })
                    {
                        let _ = redundant.insert(index);
                    } else {
                        conjunctions.entry(factors.len()).or_default().push(factors);
                    }
                }
                Self::Any(_) => {}
            }
        }
        for (&count, candidates) in &requirements {
            for &(index, required) in candidates {
                if requirements.range(..count).any(|(_, shorter)| {
                    shorter.iter().any(|(_, shared)| {
                        shared.iter().zip(required).all(|(pins, other)| {
                            pins.iter().all(|pin| other.binary_search(pin).is_ok())
                        })
                    })
                }) {
                    let _ = redundant.insert(index);
                }
            }
        }
        arms.into_iter()
            .enumerate()
            .filter_map(|(index, arm)| (!redundant.contains(&index)).then_some(arm))
            .collect()
    }

    pub(super) fn coverage(&self, cache: &mut Coverage) -> Witness {
        // An ordinary exclusion is enough only on a path whose positive
        // guards all pass. Otherwise contribute definite coverage.
        if self.project(Evidence::Possible, cache) == Witness::Fail {
            self.project(Evidence::Definite, cache)
        } else {
            Witness::Pass
        }
    }

    fn project(&self, mode: Evidence, cache: &mut Coverage) -> Witness {
        match self {
            Self::Leaf(guard) if mode == Evidence::Possible => {
                if guard.positive == Witness::Pass {
                    guard
                        .exclusion
                        .as_ref()
                        .map_or(Witness::Pass, |e| e.possible.clone())
                } else {
                    Witness::Fail
                }
            }
            Self::Leaf(guard) => guard.exclusion.as_ref().map_or_else(
                || guard.positive.clone(),
                |e| guard.positive.and(&e.definite, mode),
            ),
            Self::Any(arms) => {
                let key = (Rc::as_ptr(&arms.0), mode);
                if let Some((_, witness)) = cache.projections.get(&key) {
                    return witness.clone();
                }
                let witness = Witness::union(arms.iter().map(|arm| arm.project(mode, cache)), mode);
                drop(
                    cache
                        .projections
                        .insert(key, (arms.clone(), witness.clone())),
                );
                witness
            }
            Self::All(factors) => {
                let mut remaining = Witness::Pass;
                for factor in factors.iter() {
                    remaining = remaining.and(&factor.project(mode, cache), mode);
                    if remaining == Witness::Fail {
                        break;
                    }
                }
                remaining
            }
        }
    }
}

impl Witness {
    pub(super) fn check(resolve: impl Fn(Evidence) -> Self) -> Option<bool> {
        if resolve(Evidence::Definite) == Self::Pass {
            Some(true)
        } else if resolve(Evidence::Possible) == Self::Fail {
            Some(false)
        } else {
            None
        }
    }

    fn requirements(&self) -> Option<&[Pin]> {
        match self {
            Self::Pass => Some(&[]),
            Self::Pin(pin) => Some(std::slice::from_ref(pin)),
            Self::All(pins) => Some(pins),
            _ => None,
        }
    }

    pub(super) fn union(guards: impl IntoIterator<Item = Self>, mode: Evidence) -> Self {
        let mut alternatives = Alternatives::default();
        for guard in guards {
            if guard == Self::Pass {
                return Self::Pass;
            }
            alternatives.singles.extend(guard.singles());
            alternatives.terms.extend_from_slice(guard.conjunctions());
        }
        alternatives.finish(mode)
    }

    pub(super) fn or(self, other: Self, mode: Evidence) -> Self {
        match (self, other) {
            (Self::Fail, guard) | (guard, Self::Fail) => guard,
            (left, right) if left == right => left,
            (left, right) => Self::union([left, right], mode),
        }
    }

    pub(super) fn under(self, (id, value): ErrorState, mode: Evidence) -> Self {
        let pin = match value {
            ErrorValue::Unassigned => return self,
            ErrorValue::Client => Some((id, 0)),
            ErrorValue::Server => Some((id, 1)),
            ErrorValue::Absent => None,
        };
        if matches!(self, Self::Fail | Self::Pass) {
            return self;
        }
        if pin.is_some_and(|pin| self.singles().binary_search(&pin).is_ok()) {
            return Self::Pass;
        }
        let mut remaining = Alternatives::default();
        remaining
            .singles
            .extend(self.singles().iter().filter(|p| p.0 != id));
        for term in self.conjunctions() {
            match term.binary_search_by_key(&id, |p| p.0) {
                Ok(index) if Some(term[index]) == pin => {
                    remaining.insert(term.iter().copied().filter(|p| p.0 != id).collect());
                }
                Ok(_) => {}
                Err(_) => remaining.terms.push(Rc::clone(term)),
            }
        }
        remaining.finish(mode)
    }

    pub(super) fn negate(self, mode: Evidence) -> Self {
        match self {
            Self::Fail => Self::Pass,
            Self::Pass => Self::Fail,
            Self::Pin(pin) => Self::Pin(opposite(pin)),
            Self::Any(pins) => Self::All(flipped(&pins)),
            Self::All(pins) => Self::Any(flipped(&pins)),
            Self::Mixed(arms) => {
                let required = flipped(&arms.singles);
                let mut remaining = match required.as_slice() {
                    [] => Self::Pass,
                    [pin] => Self::Pin(*pin),
                    _ => Self::All(required),
                };
                for arm in &arms.terms {
                    remaining = remaining.and(&Self::Any(flipped(arm)), mode);
                }
                remaining
            }
        }
    }

    pub(super) fn and(&self, other: &Self, mode: Evidence) -> Self {
        match (self, other) {
            (Self::Fail, _) | (_, Self::Fail) => return Self::Fail,
            (Self::Pass, value) | (value, Self::Pass) => return value.clone(),
            _ if self == other => return self.clone(),
            _ => {}
        }
        let required = |guard: &Self| matches!(guard, Self::Pin(_) | Self::All(_));
        if required(other) && !required(self) {
            return other.and(self, mode);
        }
        if required(self) {
            let pins = self.terms().next().unwrap_or_default();
            let singles = other.singles();
            let (needles, haystack) = if pins.len() <= singles.len() {
                (pins, singles)
            } else {
                (singles, pins)
            };
            if needles
                .iter()
                .any(|pin| haystack.binary_search(pin).is_ok())
                || other
                    .conjunctions()
                    .iter()
                    .any(|term| term.iter().all(|pin| pins.binary_search(pin).is_ok()))
            {
                return self.clone();
            }
        }
        let mut combined = Alternatives::default();
        let common = |pin| {
            self.singles().binary_search(pin).is_ok() && other.singles().binary_search(pin).is_ok()
        };
        combined
            .singles
            .extend(self.singles().iter().filter(|pin| common(pin)));
        // Shared single pins already cover every product that contains them.
        for left in self.terms().filter(|term| !term.iter().any(common)) {
            for right in other.terms().filter(|term| !term.iter().any(common)) {
                if let Some(pins) = combine_pins(left, right) {
                    combined.insert(pins);
                }
                if combined.terms.len() > MIXED_LIMIT && combined.prune_terms() {
                    if mode == Evidence::Possible {
                        return if required(self) {
                            self.clone()
                        } else {
                            Self::Pass
                        };
                    }
                    return combined.finish(mode);
                }
            }
        }
        combined.finish(mode)
    }

    fn singles(&self) -> &[Pin] {
        match self {
            Self::Pin(pin) => std::slice::from_ref(pin),
            Self::Any(pins) => pins,
            Self::Mixed(arms) => &arms.singles,
            _ => &[],
        }
    }

    fn conjunctions(&self) -> &[Pins] {
        match self {
            Self::All(pins) => std::slice::from_ref(pins),
            Self::Mixed(arms) => &arms.terms,
            _ => &[],
        }
    }

    fn terms(&self) -> impl Iterator<Item = &[Pin]> {
        self.singles()
            .iter()
            .map(std::slice::from_ref)
            .chain(self.conjunctions().iter().map(|pins| pins.as_slice()))
    }
}

fn opposite((id, value): Pin) -> Pin {
    (id, 1 - value)
}

fn flipped(pins: &[Pin]) -> Pins {
    Rc::new(pins.iter().copied().map(opposite).collect())
}

fn combine_pins(left: &[Pin], right: &[Pin]) -> Option<Vec<Pin>> {
    // Check contradictions before allocating or copying a wide conjunction.
    let (short, long) = if left.len() < right.len() {
        (left, right)
    } else {
        (right, left)
    };
    if short
        .iter()
        .any(|&pin| long.binary_search(&opposite(pin)).is_ok())
    {
        return None;
    }
    let mut pins = Vec::from(long);
    pins.extend_from_slice(short);
    pins.sort_unstable();
    pins.dedup();
    Some(pins)
}

#[derive(Default)]
struct Alternatives {
    singles: BTreeSet<Pin>,
    terms: Vec<Pins>,
    pass: bool,
}

impl Alternatives {
    fn insert(&mut self, pins: Vec<Pin>) {
        match pins.as_slice() {
            [] => self.pass = true,
            [pin] => {
                let _ = self.singles.insert(*pin);
            }
            _ => self.terms.push(Rc::new(pins)),
        }
    }

    fn finish(mut self, mode: Evidence) -> Witness {
        // A single literal absorbs any term containing it, and discharges
        // its opposite in the remaining terms: p OR (!p AND q) = p OR q.
        loop {
            if self.pass
                || self
                    .singles
                    .iter()
                    .any(|pin| self.singles.contains(&opposite(*pin)))
            {
                return Witness::Pass;
            }
            let count = self.singles.len();
            for term in std::mem::take(&mut self.terms) {
                if term.iter().any(|pin| self.singles.contains(pin)) {
                    continue;
                }
                if term
                    .iter()
                    .any(|&pin| self.singles.contains(&opposite(pin)))
                {
                    self.insert(
                        term.iter()
                            .copied()
                            .filter(|&pin| !self.singles.contains(&opposite(pin)))
                            .collect(),
                    );
                } else {
                    self.terms.push(term);
                }
            }
            if self.prune_terms() && mode == Evidence::Possible {
                // The upper bound cannot rule out an assignment based on
                // dropped alternatives.
                return Witness::Pass;
            }
            self.reduce_terms();
            if count == self.singles.len() && !self.pass {
                break;
            }
        }
        if Self::covers_all(&self.terms) {
            return Witness::Pass;
        }
        self.terms.sort_unstable();
        self.terms.dedup();
        let singles: Vec<_> = self.singles.into_iter().collect();
        match (singles.as_slice(), self.terms.as_slice()) {
            ([], []) => Witness::Fail,
            ([pin], []) => Witness::Pin(*pin),
            (_, []) => Witness::Any(Rc::new(singles)),
            ([], [term]) => Witness::All(Rc::clone(term)),
            _ => Witness::Mixed(Rc::new(Mixed {
                singles,
                terms: self.terms,
            })),
        }
    }

    fn prune_terms(&mut self) -> bool {
        let mut candidates = std::mem::take(&mut self.terms);
        // A shorter term can cover a narrower one even if it arrived late.
        // Compare with at most MIXED_LIMIT retained terms per candidate.
        candidates.sort_unstable_by(|a, b| a.len().cmp(&b.len()).then_with(|| a.cmp(b)));
        for term in candidates {
            if self
                .terms
                .iter()
                .any(|shorter| shorter.iter().all(|pin| term.binary_search(pin).is_ok()))
            {
                continue;
            }
            if self.terms.len() == MIXED_LIMIT {
                return true;
            }
            self.terms.push(term);
        }
        false
    }

    fn covers_all(terms: &[Pins]) -> bool {
        if terms.iter().any(|term| term.is_empty()) {
            return true;
        }
        if terms.len() < 2 {
            return false;
        }
        // Split only on a conflicting endpoint. Each branch removes at
        // least one term, so coverage is bounded by the mixed term count.
        let mut seen = BTreeSet::new();
        let Some((id, _)) = terms
            .iter()
            .flat_map(|term| term.iter().copied())
            .find(|&pin| {
                let has_opposite = seen.contains(&opposite(pin));
                let _ = seen.insert(pin);
                has_opposite
            })
        else {
            return false;
        };
        [0, 1].into_iter().all(|value| {
            let remaining: Vec<_> = terms
                .iter()
                .filter_map(|term| match term.binary_search_by_key(&id, |pin| pin.0) {
                    Ok(index) if term[index].1 == value => Some(Rc::new(
                        term.iter().copied().filter(|pin| pin.0 != id).collect(),
                    )),
                    Ok(_) => None,
                    Err(_) => Some(Rc::clone(term)),
                })
                .collect();
            Self::covers_all(&remaining)
        })
    }

    fn reduce_terms(&mut self) {
        let mut index = 0;
        while let Some(term) = self.terms.get(index) {
            // Complementary conjunctions with the same other pins emit
            // their common requirements, regardless of this endpoint.
            let combined =
                self.terms[..index]
                    .iter()
                    .enumerate()
                    .find_map(|(other_index, other)| {
                        if term.len() != other.len() {
                            return None;
                        }
                        let mut differences = term.iter().zip(other.iter()).filter(|(a, b)| a != b);
                        let (&a, &b) = differences.next()?;
                        (a == opposite(b) && differences.next().is_none()).then(|| {
                            (
                                other_index,
                                term.iter().copied().filter(|pin| *pin != a).collect(),
                            )
                        })
                    });
            if let Some((other, pins)) = combined {
                drop(self.terms.swap_remove(index));
                drop(self.terms.swap_remove(other));
                self.insert(pins);
                index = 0;
            } else {
                index += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Condition, Coverage, ErrorValue, Evidence, Guard, MIXED_LIMIT, Shared, Witness};
    use std::rc::Rc;

    #[test]
    fn mixed_overflow_keeps_required_pins_without_proving_a_match() {
        let required = Witness::Pin((0, 1));
        let alternatives = Witness::union(
            (1..=2 * MIXED_LIMIT).map(|id| Witness::Pin((id, 0))),
            Evidence::Definite,
        );
        assert!(matches!(
            required.and(&alternatives, Evidence::Definite),
            Witness::Mixed(_)
        ));
        let possible = required.and(&alternatives, Evidence::Possible);
        assert!(possible == required);
        assert!(possible.under((0, ErrorValue::Client), Evidence::Possible) == Witness::Fail);
    }

    #[test]
    fn regrouped_disjunction_absorbs_repeated_guards() {
        let exclude = |id| {
            let allowed = Witness::Pin((id, 0));
            Condition::Leaf(Guard::exclusion(allowed.clone(), allowed))
        };
        let (a, b, c) = (exclude(0), exclude(1), exclude(2));
        let ab = Condition::any([a.clone(), b.clone()]);
        let bc = Condition::any([b.clone(), c.clone()]);
        let all = Condition::any([a.clone(), bc.clone()]);
        let repeated_leaf = a.and(&b, Evidence::Ordinary);
        let repeated_factor = ab.and(&bc, Evidence::Ordinary);
        assert!(all == Condition::any([ab, c, repeated_leaf, repeated_factor]));
    }

    #[test]
    fn flattening_visits_a_shared_disjunction_once() {
        let a = Condition::positive(Witness::Pin((0, 0)));
        let b = Condition::positive(Witness::Pin((1, 0)));
        let expected = Condition::any([a.clone(), b.clone()]);
        let mut shared = expected.clone();
        for _ in 0..32 {
            shared = Condition::Any(Shared(Rc::new(vec![shared.clone(), shared])));
        }
        assert!(Condition::any([shared, a]) == expected);
    }

    #[test]
    fn shared_suffix_retains_one_leaf_per_input_and_exit() {
        let exclude = |id, value| {
            let allowed = Witness::Pin((id, value));
            Condition::Leaf(Guard::exclusion(allowed.clone(), allowed))
        };
        for count in [256, 512, 1024] {
            let suffix = Condition::any((0..count).map(|id| exclude(id, 0)));
            let joined = Condition::any(
                (0..count).map(|id| exclude(id, 1).and(&suffix, Evidence::Ordinary)),
            );
            let Condition::All(join) = &joined else {
                panic!("expected one conjunction for the shared continuation");
            };
            let [Condition::Any(first), Condition::Any(second)] = join.as_slice() else {
                panic!("expected separate alternatives for inputs and exits");
            };
            let Condition::Any(original) = suffix else {
                panic!("expected guarded suffix alternatives");
            };
            assert!(Rc::ptr_eq(&first.0, &original.0) || Rc::ptr_eq(&second.0, &original.0));
            assert_eq!(first.len(), count);
            assert_eq!(second.len(), count);
            assert!(joined.coverage(&mut Coverage::default()) == Witness::Pass);
        }
    }
}
