use std::collections::HashSet;

use rusty_smithy_ast::SimpleType;
use rusty_smithy_ast::lexical::{identifier_prefix, is_valid_identifier, number_prefix};

use super::{
    Predicate, Selector, Step,
    attribute::{Attribute, Comparison, Operand, Segment, Segment::Key},
};

fn is_filtered_closure(steps: &[Step<'_>]) -> bool {
    let mut traversals = steps.iter().filter(|step| !step.is_single_filter());
    matches!(traversals.next(), Some(Step::Recursive(..))) && traversals.next().is_none()
}

fn dedup_operands(values: &mut Vec<Operand<'_>>) {
    if values.len() <= 2 {
        values.dedup();
        return;
    }
    // Keep the first occurrence without copying any parsed operand paths.
    let mut keep = {
        let mut seen = HashSet::new();
        values
            .iter()
            .map(|operand| seen.insert(operand))
            .collect::<Vec<_>>()
            .into_iter()
    };
    values.retain(|_| keep.next().unwrap_or_default());
}

#[derive(PartialEq, Eq)]
enum Effect {
    Filter,
    Exclusion,
    Boundary,
}

impl Effect {
    fn of<'s, 'a: 's>(steps: impl IntoIterator<Item = &'s Step<'a>>) -> Self {
        let mut effect = Self::Filter;
        for step in steps {
            match step.effect() {
                Self::Boundary => return Self::Boundary,
                Self::Exclusion => effect = Self::Exclusion,
                Self::Filter => {}
            }
        }
        effect
    }
}

struct InputPrefix {
    reads: usize,
    may_keep_input: bool,
}

impl InputPrefix {
    fn sequence(steps: &[Step<'_>]) -> Self {
        let mut reads = 0;
        for step in steps {
            let prefix = step.input_prefix();
            reads += prefix.reads;
            if !prefix.may_keep_input {
                return Self {
                    reads,
                    may_keep_input: false,
                };
            }
        }
        Self {
            reads,
            may_keep_input: true,
        }
    }
}

impl Step<'_> {
    pub(super) fn input_reads(steps: &[Self], suffix_reads: usize) -> usize {
        let mut reads = 0;
        for step in steps {
            let prefix = step.input_prefix();
            reads += prefix.reads;
            if reads > 1 {
                return 2;
            }
            if !prefix.may_keep_input {
                return reads;
            }
        }
        (reads + suffix_reads).min(2)
    }

    fn input_prefix(&self) -> InputPrefix {
        let mut may_keep_input = true;
        let reads = match self {
            _ if self.uses_variables() => {
                return InputPrefix {
                    reads: 0,
                    may_keep_input: false,
                };
            }
            Self::Type(_) => 0,
            Self::Attribute(attr) => usize::from(attr.observes_error()),
            Self::Local(_) => 1,
            Self::Test(args) => args
                .iter()
                .map(|arg| InputPrefix::sequence(&arg.selector.steps).reads)
                .sum(),
            Self::Not(arg) | Self::In(arg) => InputPrefix::sequence(&arg.selector.steps).reads,
            Self::TopDown(args) => {
                may_keep_input = false;
                args.iter()
                    .map(|arg| InputPrefix::sequence(&arg.selector.steps).reads)
                    .sum()
            }
            Self::Recursive(arg, _) => return InputPrefix::sequence(&arg.steps),
            // Any identity arm can carry the input choice into the suffix.
            // Traversing arms still contribute reads before their first hop.
            Self::Union(arms) => {
                may_keep_input = false;
                arms.iter()
                    .map(|arm| {
                        let prefix = InputPrefix::sequence(&arm.steps);
                        may_keep_input |= prefix.may_keep_input;
                        prefix.reads
                    })
                    .sum()
            }
            _ => {
                may_keep_input = false;
                0
            }
        };
        InputPrefix {
            reads,
            may_keep_input,
        }
    }

    pub(super) fn preserves_input(&self) -> bool {
        self.effect() != Effect::Boundary
    }

    fn has_positive_error_gate(&self) -> bool {
        match self {
            Self::Attribute(attr) => attr.reads_error_value(),
            Self::Test(args) => args
                .iter()
                .any(|arg| arg.selector.needs_error_choices(false)),
            Self::In(arg) => arg.selector.needs_error_choices(false),
            Self::Union(arms) => arms
                .iter()
                .flat_map(|arm| &arm.steps)
                .any(Self::has_positive_error_gate),
            Self::Local(steps) => steps.iter().any(Self::has_positive_error_gate),
            _ => false,
        }
    }

    fn effect(&self) -> Effect {
        match self {
            _ if self.uses_variables() => Effect::Boundary,
            Self::Not(arg) if arg.selector.needs_error_choices(false) => Effect::Exclusion,
            Self::Local(steps) => Effect::of(steps),
            Self::Union(arms) => {
                let mut steps = arms.iter().flat_map(|arm| &arm.steps);
                let effect = Effect::of(steps.clone());
                if effect == Effect::Exclusion && steps.any(Self::has_positive_error_gate) {
                    // Lifting this union would reclassify its positive
                    // guards as ordinary, possibly satisfiable exclusions.
                    Effect::Filter
                } else {
                    effect
                }
            }
            _ if self.is_filter() => Effect::Filter,
            _ => Effect::Boundary,
        }
    }
}

pub(super) fn parse(text: &str) -> Result<Selector<'_>, usize> {
    let mut parser = Parser(text);
    match parser.sequence(0) {
        Some(mut selector) if parser.0.is_empty() => {
            Parser::normalize(&mut selector, false);
            Ok(selector)
        }
        _ => Err(text.len() - parser.0.len()),
    }
}

struct Parser<'a>(&'a str);

impl<'a> Parser<'a> {
    fn skip_space(&mut self) {
        self.0 = self.0.trim_start_matches([' ', '\n', '\r', '\t']);
    }

    fn take(&mut self, token: &str) -> bool {
        if let Some(rest) = self.0.strip_prefix(token) {
            self.0 = rest;
            true
        } else {
            false
        }
    }

    fn identifier(&mut self) -> Option<&'a str> {
        let name = identifier_prefix(self.0);
        if !is_valid_identifier(name) {
            return None;
        }
        self.0 = &self.0[name.len()..];
        Some(name)
    }

    fn sequence(&mut self, depth: usize) -> Option<Selector<'a>> {
        let position = self.0.len();
        if depth >= 100 {
            return None;
        }
        let mut steps = Vec::new();
        self.skip_space();
        while !self.0.is_empty() && !self.0.starts_with([',', ')']) {
            let step = if self.take("*") {
                Step::Type("*")
            } else if self.take(":") {
                self.function(depth + 1)?
            } else if self.take("[") {
                Step::Attribute(self.attribute()?)
            } else if self.take("$") {
                self.variable(depth + 1)?
            } else if self.take("~>") {
                Step::Closure
            } else if self.take("<-[") {
                self.directed(true)?
            } else if self.take("-[") {
                self.directed(false)?
            } else if self.take(">") {
                Step::Neighbor(false, Vec::new(), None)
            } else if self.take("<") {
                Step::Neighbor(true, Vec::new(), None)
            } else {
                let name = self.identifier()?;
                if !matches!(
                    name,
                    "simpleType"
                        | "aggregateType"
                        | "dataType"
                        | "serviceType"
                        | "collection"
                        | "number"
                        | "enum"
                        | "intEnum"
                        | "list"
                        | "set"
                        | "map"
                        | "structure"
                        | "union"
                        | "member"
                        | "service"
                        | "operation"
                        | "resource"
                ) && SimpleType::from_keyword(name).is_none()
                {
                    return None;
                }
                Step::Type(name)
            };
            steps.push(step);
            self.skip_space();
        }
        if steps.len() > 1 {
            steps.retain(|step| !matches!(step, Step::Type("*")));
            if steps.is_empty() {
                steps.push(Step::Type("*"));
            }
        }
        // Java's AndSelector checks only for the first emission immediately
        // before a root-only suffix, even when that suffix produces nothing.
        if matches!(steps.last(), Some(Step::Root(..)))
            && let Some(step) = steps
                .iter_mut()
                .rfind(|step| !matches!(step, Step::Root(..)))
            && step.uses_variables()
            && matches!(
                step,
                Step::Union(_) | Step::Recursive(..) | Step::TopDown(_)
            )
        {
            let producer = std::mem::replace(step, Step::Type("*"));
            *step = Step::Test(vec![Predicate::new(Self::selector(
                vec![producer],
                position,
            ))]);
        }
        (!steps.is_empty()).then(|| Self::selector(steps, position))
    }

    // Only the complete selector tells us whether a caller can observe
    // duplicate emissions. Predicates, stores and roots consume their inputs
    // internally; a union passes each emission to the calling sequence.
    fn normalize(selector: &mut Selector<'a>, observed: bool) {
        let last_access = selector.steps.iter().rposition(Step::uses_variables);
        let mut result = Vec::with_capacity(selector.steps.len());
        for (i, mut step) in selector.steps.drain(..).enumerate() {
            let preserve = observed || last_access.is_some_and(|last| i < last);
            match &mut step {
                Step::Union(arms) => {
                    for arm in arms {
                        Self::normalize(arm, preserve);
                    }
                }
                Step::Recursive(arg, _) => Self::normalize(arg, preserve),
                Step::Store(_, arg) | Step::Root(_, arg, _) => Self::normalize(arg, false),
                Step::Test(args) | Step::TopDown(args) => {
                    for arg in args {
                        Self::normalize(&mut arg.selector, false);
                    }
                }
                Step::In(arg) | Step::Not(arg) => Self::normalize(&mut arg.selector, false),
                _ => {}
            }
            // Normalize wrappers before factoring negation, so a lifted
            // membership or test cannot hide an exclusion.
            let step = match step {
                Step::Not(arg) => Self::miss(arg.selector),
                other => other,
            };
            let can_lift = |arg: &Selector<'_>| {
                (!preserve || arg.steps.iter().all(Step::is_single_filter))
                    && Effect::of(&arg.steps) == Effect::Exclusion
            };
            match step {
                // Keep the inner endpoint witnesses when negating an exclusion.
                Step::Not(arg) if Effect::of(&arg.selector.steps) == Effect::Exclusion => {
                    result.push(Self::miss(arg.selector));
                }
                Step::Test(mut args) if args.len() == 1 && can_lift(&args[0].selector) => {
                    result.extend(args.remove(0).selector.steps);
                }
                Step::In(arg) if can_lift(&arg.selector) => result.extend(arg.selector.steps),
                Step::Recursive(arg, _)
                    if arg.stream_len == 0
                        && (is_filtered_closure(&arg.steps)
                            || arg.steps.iter().all(Step::is_single_filter)
                            || !preserve && Effect::of(&arg.steps) != Effect::Boundary) =>
                {
                    result.extend(arg.steps);
                }
                _ => result.push(step),
            }
        }
        let position = selector.error_continuations[0].get_mut().position;
        let steps = Self::combine_exclusions(result, observed);
        *selector = Self::selector(Self::group_local_errors(steps, observed), position);
    }

    // Filters keep the same input. Evaluate their exclusions as one negated
    // union so complementary witnesses meet before either becomes a bool.
    // Traversals and binding accesses end a group before the next step.
    fn combine_exclusions(steps: Vec<Step<'a>>, observed: bool) -> Vec<Step<'a>> {
        if steps
            .iter()
            .filter(|s| s.effect() == Effect::Exclusion)
            .nth(1)
            .is_none()
        {
            return steps;
        }
        let mut result = Vec::with_capacity(steps.len());
        let mut exclusions = Vec::new();
        let last_access = steps.iter().rposition(Step::uses_variables);
        let mut steps = steps
            .into_iter()
            .enumerate()
            .map(|(i, step)| {
                let effect = if matches!(step, Step::Union(_))
                    && (observed || last_access.is_some_and(|last| i < last))
                {
                    Effect::Boundary
                } else {
                    step.effect()
                };
                (step, effect)
            })
            .peekable();
        while let Some((step, effect)) = steps.next() {
            if effect == Effect::Exclusion {
                exclusions.push(step);
            } else {
                result.push(step);
            }
            if !exclusions.is_empty()
                && steps
                    .peek()
                    .is_none_or(|(_, effect)| *effect == Effect::Boundary)
            {
                if exclusions.len() == 1 {
                    result.append(&mut exclusions);
                } else {
                    let arms = Self::excluded_paths(exclusions.drain(..), &mut result);
                    let position = arms[0].error_continuations[0].borrow().position;
                    result.push(Step::Not(Box::new(Self::alternatives(position, arms))));
                }
            }
        }
        result
    }

    fn excluded_paths(
        steps: impl IntoIterator<Item = Step<'a>>,
        gates: &mut Vec<Step<'a>>,
    ) -> Vec<Selector<'a>> {
        let mut excluded = Vec::new();
        for step in steps {
            match (step.effect(), step) {
                (Effect::Exclusion, Step::Not(arg)) => excluded.push(arg.selector),
                (Effect::Exclusion, Step::Local(steps)) => {
                    excluded.extend(Self::excluded_paths(steps, gates));
                }
                // A local union fails only when every arm misses.
                (Effect::Exclusion, Step::Union(arms)) => {
                    let position = arms[0].error_continuations[0].borrow().position;
                    let misses = arms.into_iter().map(Self::miss).collect();
                    excluded.push(Self::selector(misses, position));
                }
                (_, other) => gates.push(other),
            }
        }
        excluded
    }

    fn miss(arm: Selector<'a>) -> Step<'a> {
        if Effect::of(&arm.steps) != Effect::Exclusion {
            return Step::Not(Box::new(Predicate::new(arm)));
        }
        // A gated arm misses if its gates fail OR an excluded path matches.
        // Keep each path's endpoint witnesses instead of negating a boolean
        // for the whole arm. Nested unions stay factored.
        let position = arm.error_continuations[0].borrow().position;
        let mut gates = Vec::new();
        let mut excluded = Self::excluded_paths(arm.steps, &mut gates);
        if !gates.is_empty() {
            let gate = Box::new(Predicate::new(Self::selector(gates, position)));
            excluded.push(Self::selector(vec![Step::Not(gate)], position));
        }
        Step::Test(vec![Self::alternatives(position, excluded)])
    }

    fn alternatives(position: usize, mut arms: Vec<Selector<'a>>) -> Predicate<'a> {
        let selector = if arms.len() == 1 {
            arms.remove(0)
        } else {
            Self::selector(vec![Step::Union(arms)], position)
        };
        Predicate::new(selector)
    }

    fn group_local_errors(steps: Vec<Step<'a>>, observed: bool) -> Vec<Step<'a>> {
        if matches!(steps.as_slice(), [step] if !matches!(step, Step::Union(_))) {
            return steps;
        }
        let last_access = steps.iter().rposition(Step::uses_variables);
        let mut result = Vec::with_capacity(steps.len());
        let mut steps = steps
            .into_iter()
            .enumerate()
            .map(|(i, step)| {
                // A union can emit a vertex more than once. Keep those
                // emissions when a later binding access can observe them.
                let preserve = observed || last_access.is_some_and(|last| i < last);
                let reads = if step.effect() == Effect::Boundary
                    || preserve && matches!(step, Step::Union(_))
                {
                    None
                } else {
                    Some(step.input_prefix().reads)
                };
                (step, reads)
            })
            .peekable();
        while steps.peek().is_some() {
            let start = result.len();
            let mut reads = 0;
            while let Some(count) = steps.peek().and_then(|(_, reads)| *reads) {
                reads += count;
                result.extend(steps.next().map(|(step, _)| step));
            }
            // Nested groups reuse the outer choice.
            if reads > 1 {
                let group = result.split_off(start);
                result.push(Step::Local(group));
            }
            result.extend(steps.next().map(|(step, _)| step));
        }
        result
    }

    fn selector(mut steps: Vec<Step<'a>>, position: usize) -> Selector<'a> {
        // Discard vertices of the wrong kind before allocating reverse lanes.
        let mut next_kind = None;
        for step in steps.iter_mut().rev() {
            if let Step::Neighbor(true, _, kind) = step {
                *kind = next_kind;
            }
            next_kind = match step {
                Step::Type(kind) => Some(*kind),
                _ => None,
            };
        }
        Selector {
            attribute_reads: steps
                .iter()
                .map(Step::attribute_reads)
                .max()
                .unwrap_or_default(),
            is_local: steps.iter().all(Step::is_local),
            stream_len: steps.iter().rposition(Step::uses_variables).map_or(0, |i| {
                // Keep adjacent filters together so recursive seeds can be
                // filtered once before binding-dependent checks.
                let start = i + 1;
                start
                    + steps[start..]
                        .iter()
                        .take_while(|step| step.is_simple_filter())
                        .count()
            }),
            steps,
            continuations: Box::default(),
            error_continuations: [position; 2].map(|position| {
                super::ErrorCache {
                    position,
                    ..super::ErrorCache::default()
                }
                .into()
            }),
        }
    }

    fn variable(&mut self, depth: usize) -> Option<Step<'a>> {
        self.skip_space();
        if self.take("{") {
            self.skip_space();
            let name = self.identifier()?;
            self.skip_space();
            return self.take("}").then_some(Step::Get(name));
        }
        let name = self.identifier()?;
        self.skip_space();
        self.take("(").then_some(())?;
        let selector = self.sequence(depth)?;
        self.take(")").then_some(Step::Store(name, selector))
    }

    fn function(&mut self, depth: usize) -> Option<Step<'a>> {
        self.skip_space();
        let name = self.identifier()?;
        self.skip_space();
        self.take("(").then_some(())?;
        let mut arguments = vec![self.sequence(depth)?];
        while self.take(",") {
            arguments.push(self.sequence(depth)?);
        }
        self.take(")").then_some(())?;
        match name {
            "test" if arguments.len() > 1 && arguments.iter().all(|arg| arg.stream_len == 0) => {
                Some(Step::Test(vec![Self::alternatives(
                    self.0.len(),
                    arguments,
                )]))
            }
            "test" => Some(Step::Test(
                arguments.into_iter().map(Predicate::new).collect(),
            )),
            "is" | "each" => Some(Step::Union(arguments)),
            "topdown" if arguments.len() <= 2 => Some(Step::TopDown(
                arguments.into_iter().map(Predicate::new).collect(),
            )),
            "topdown" => None,
            "not" | "in" | "recursive" | "root" if arguments.len() != 1 => None,
            "not" => Some(Step::Not(Box::new(Predicate::new(arguments.pop()?)))),
            "in" => Some(Step::In(Box::new(Predicate::new(arguments.pop()?)))),
            "recursive" => Some(Step::Recursive(arguments.pop()?, Box::default())),
            "root" => Some(Step::Root(self.0.len(), arguments.pop()?, Box::default())),
            // Smithy requires unknown functions to yield the empty set.
            _ => Some(Step::Union(Vec::new())),
        }
    }

    fn directed(&mut self, reverse: bool) -> Option<Step<'a>> {
        let mut labels = Vec::new();
        loop {
            self.skip_space();
            // Unknown identifiers match no edges, not all edges.
            labels.push(self.identifier()?);
            self.skip_space();
            if !self.take(",") {
                break;
            }
        }
        self.take(if reverse { "]-" } else { "]->" })
            .then_some(Step::Neighbor(reverse, labels, None))
    }

    fn attribute(&mut self) -> Option<Attribute<'a>> {
        let scoped = self.take("@");
        self.skip_space();
        let (path, scope) = if scoped && self.0.starts_with(':') {
            (Vec::new(), PathKind::Shape)
        } else {
            self.path(PathKind::Shape, true)?
        };
        let attribute = if scoped {
            self.take(":").then_some(())?;
            let mut assertions = Vec::new();
            loop {
                assertions.push((self.operand(Some(scope))?, self.comparison(Some(scope))?));
                if !self.take("&&") {
                    break;
                }
            }
            Attribute::Scoped(path, assertions)
        } else {
            let comparison = if self.0.starts_with(']') {
                None
            } else {
                Some(self.comparison(None)?)
            };
            Attribute::Plain(path, comparison)
        };
        self.take("]").then_some(attribute)
    }

    fn path(&mut self, mut kind: PathKind, root: bool) -> Option<(Vec<Segment<'a>>, PathKind)> {
        let mut path = Vec::new();
        // A scoped assertion starts on one element, not the enclosing projection.
        let mut projected = false;
        loop {
            self.skip_space();
            let start = self.0;
            let segment = if root && path.is_empty() {
                Key(self.identifier()?)
            } else {
                self.segment()?
            };
            let Some(next) = kind.descend(segment, &mut projected) else {
                self.0 = start;
                return None;
            };
            // Validate the original key before canonicalizing trait aliases.
            let segment = match (kind, segment) {
                (PathKind::Traits, Key(name)) => {
                    Key(name.strip_prefix("smithy.api#").unwrap_or(name))
                }
                _ => segment,
            };
            kind = next;
            path.push(segment);
            self.skip_space();
            if !self.take("|") {
                return Some((path, kind));
            }
        }
    }

    fn segment(&mut self) -> Option<Segment<'a>> {
        if !self.take("(") {
            return self.literal().map(Key);
        }
        self.skip_space();
        let property = self.identifier()?;
        self.skip_space();
        self.take(")").then_some(())?;
        match property {
            "first" => Some(Segment::First),
            "length" => Some(Segment::Length),
            "values" => Some(Segment::Values),
            "keys" => Some(Segment::Keys),
            _ => None,
        }
    }

    fn operand(&mut self, scope: Option<PathKind>) -> Option<Operand<'a>> {
        self.skip_space();
        let value = if let Some(prefix) = scope
            && self.take("@{")
        {
            let (path, _) = self.path(prefix, false)?;
            self.take("}").then_some(())?;
            Operand::Path(path)
        } else {
            Operand::Literal(self.literal()?)
        };
        self.skip_space();
        Some(value)
    }

    fn comparison(&mut self, scope: Option<PathKind>) -> Option<Comparison<'a>> {
        let operator = [
            "!=", "=", "^=", "$=", "*=", "?=", ">=", "<=", ">", "<", "{<}", "{<<}", "{=}", "{!=}",
        ]
        .into_iter()
        .find(|op| self.take(op))?;
        let mut values = vec![self.operand(scope)?];
        while self.take(",") {
            values.push(self.operand(scope)?);
        }
        dedup_operands(&mut values);
        let insensitive = self.take("i");
        self.skip_space();
        Some(Comparison {
            operator,
            values,
            insensitive,
        })
    }

    fn literal(&mut self) -> Option<&'a str> {
        let text = self.0;
        let first = text.chars().next()?;
        if matches!(first, '\'' | '"') {
            let (value, rest) = text.get(1..)?.split_once(first)?;
            self.0 = rest;
            return Some(value);
        }
        if first.is_ascii_digit() || first == '-' {
            let (len, valid) = number_prefix(text);
            let (value, rest) = text.split_at(len);
            self.0 = rest;
            return valid.then_some(value);
        }
        self.shape_id()
    }

    fn shape_id(&mut self) -> Option<&'a str> {
        let text = self.0;
        let _ = self.identifier()?;
        let qualified = self.0.starts_with('.');
        while self.take(".") {
            let _ = self.identifier()?;
        }
        if self.take("#") {
            let _ = self.identifier()?;
        } else if qualified {
            return None;
        }
        text.get(..text.len() - self.0.len())
    }

    fn is_trait_id(&mut self) -> bool {
        self.shape_id().is_some()
            && (!self.take("$") || self.identifier().is_some())
            && self.0.is_empty()
    }
}

#[derive(Clone, Copy)]
enum PathKind {
    Shape,
    Variables,
    Service,
    Traits,
    Id,
    Text,
    Length,
    Dynamic,
    Absent,
}

impl PathKind {
    fn descend(self, segment: Segment<'_>, projected: &mut bool) -> Option<Self> {
        if *projected && matches!(segment, Segment::First) {
            *projected = false;
            return Some(self);
        }
        Some(match (self, segment) {
            (Self::Shape, Key("var")) => Self::Variables,
            (Self::Variables, Key(_)) => {
                *projected = true;
                Self::Shape
            }
            (Self::Shape, Key("service")) => Self::Service,
            (Self::Shape, Key("trait")) => Self::Traits,
            (Self::Traits, Segment::Keys) => {
                *projected = true;
                Self::Id
            }
            (Self::Traits, Key(name)) => Parser(name).is_trait_id().then_some(Self::Dynamic)?,
            (Self::Traits, Segment::Values) => Self::Dynamic,
            (Self::Shape | Self::Service, Key("id")) => Self::Id,
            (Self::Service, Key("version")) | (Self::Id, Key("name" | "member" | "namespace")) => {
                Self::Text
            }
            (Self::Id | Self::Text | Self::Traits | Self::Length, Segment::Length) => Self::Length,
            (Self::Text | Self::Length, _) => Self::Absent,
            (Self::Dynamic | Self::Absent, _) => self,
            _ => return None,
        })
    }
}
