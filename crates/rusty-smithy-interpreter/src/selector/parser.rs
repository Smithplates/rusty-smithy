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

fn dedup_substring_operands(values: &mut Vec<Operand<'_>>) {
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
    Traversal,
}

impl Effect {
    fn of<'s, 'a: 's>(steps: impl IntoIterator<Item = &'s Step<'a>>) -> Self {
        let mut effect = Self::Filter;
        for step in steps {
            match step.effect() {
                Self::Traversal => return Self::Traversal,
                Self::Exclusion => effect = Self::Exclusion,
                Self::Filter => {}
            }
        }
        effect
    }
}

impl Step<'_> {
    fn effect(&self) -> Effect {
        match self {
            // Even an input-preserving step can read or write a capture.
            step if step.uses_variables() => Effect::Traversal,
            Self::Not(arg) if arg.selector.needs_error_choices(false) => Effect::Exclusion,
            Self::Union(arms) => Effect::of(arms.iter().flat_map(|arm| &arm.steps)),
            _ if self.is_filter() => Effect::Filter,
            _ => Effect::Traversal,
        }
    }
}

pub(super) fn parse(text: &str) -> Result<Selector<'_>, usize> {
    let mut parser = Parser(text);
    match parser.sequence(0) {
        Some(steps) if parser.0.is_empty() => Ok(steps),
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
                Step::Neighbor(false, Vec::new())
            } else if self.take("<") {
                Step::Neighbor(true, Vec::new())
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
            Self::push_step(&mut steps, step);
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
        (!steps.is_empty()).then(|| Self::selector(Self::combine_exclusions(steps), position))
    }

    fn push_step(steps: &mut Vec<Step<'a>>, step: Step<'a>) {
        match step {
            // Expose the conjunction when either predicate can only emit its input.
            Step::Test(mut args) if matches!(args.as_slice(), [arg] if Effect::of(&arg.selector.steps) == Effect::Exclusion) =>
            {
                Self::lift_filters(steps, args.pop().expect("one predicate").selector);
            }
            Step::In(arg) if Effect::of(&arg.selector.steps) == Effect::Exclusion => {
                Self::lift_filters(steps, arg.selector);
            }
            // Preserve the closure's deduplication when lifting its filters.
            Step::Recursive(arg, _) if Effect::of(&arg.steps) == Effect::Exclusion => {
                Self::lift_filters(steps, arg);
            }
            // Restricting a capture-free transitive relation with filters preserves it.
            Step::Recursive(arg, _) if arg.stream_len == 0 && is_filtered_closure(&arg.steps) => {
                steps.extend(arg.steps);
            }
            _ => steps.push(step),
        }
    }

    fn lift_filters(steps: &mut Vec<Step<'a>>, selector: Selector<'a>) {
        let position = selector.error_continuations[0].borrow().position;
        steps.extend(selector.steps.into_iter().map(|step| {
            let effect = step.effect();
            match step {
                // A lifted union must still emit its input at most once.
                Step::Union(arms) if effect == Effect::Exclusion => {
                    Step::Not(Box::new(Predicate::new(Self::union_misses(arms))))
                }
                Step::Union(arms) => Step::Test(vec![Self::alternatives(position, arms)]),
                other => other,
            }
        }));
    }

    // Same-input exclusions can share a witness test. Traversals and steps
    // that read or write captures end the group.
    fn combine_exclusions(steps: Vec<Step<'a>>) -> Vec<Step<'a>> {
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
        let mut steps = steps.into_iter().peekable();
        while let Some(step) = steps.next() {
            if step.effect() == Effect::Exclusion {
                exclusions.push(step);
            } else {
                result.push(step);
            }
            if !exclusions.is_empty()
                && steps.peek().is_none_or(|s| s.effect() == Effect::Traversal)
            {
                if exclusions.len() == 1 {
                    result.append(&mut exclusions);
                } else {
                    Self::append_exclusions(&mut result, exclusions.drain(..));
                }
            }
        }
        result
    }

    fn append_exclusions(result: &mut Vec<Step<'a>>, steps: impl Iterator<Item = Step<'a>>) {
        let mut excluded = Vec::new();
        for step in steps {
            match step {
                Step::Not(arg) => excluded.push(arg.selector),
                // A local union fails only when every arm misses. Keep that
                // conjunction intact rather than distributing paths.
                Step::Union(arms) if !arms.is_empty() => excluded.push(Self::union_misses(arms)),
                other => result.push(other),
            }
        }
        if let Some(first) = excluded.first() {
            let position = first.error_continuations[0].borrow().position;
            result.push(Step::Not(Box::new(Self::alternatives(position, excluded))));
        }
    }

    fn union_misses(arms: Vec<Selector<'a>>) -> Selector<'a> {
        let position = arms[0].error_continuations[0].borrow().position;
        Self::selector(arms.into_iter().map(Self::miss).collect(), position)
    }

    fn miss(mut arm: Selector<'a>) -> Step<'a> {
        // Double negation is existence, not a reason to collapse several
        // independent endpoint witnesses into a single possible match.
        if matches!(arm.steps.as_slice(), [Step::Not(_)])
            && let Some(Step::Not(arg)) = arm.steps.pop()
        {
            return Step::Test(vec![*arg]);
        }
        Step::Not(Box::new(Predicate::new(arm)))
    }

    fn alternatives(position: usize, mut arms: Vec<Selector<'a>>) -> Predicate<'a> {
        let selector = if arms.len() == 1 {
            arms.remove(0)
        } else {
            Self::selector(vec![Step::Union(arms)], position)
        };
        Predicate::new(selector)
    }

    fn selector(steps: Vec<Step<'a>>, position: usize) -> Selector<'a> {
        Selector {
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
            .then_some(Step::Neighbor(reverse, labels))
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
        if operator == "*=" {
            dedup_substring_operands(&mut values);
        }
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
