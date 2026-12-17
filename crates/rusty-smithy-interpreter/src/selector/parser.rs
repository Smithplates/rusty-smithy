use rusty_smithy_ast::lexical::{identifier_prefix, is_valid_identifier, number_prefix};
use rusty_smithy_ast::{Lifecycle, SimpleType};

use super::{
    Predicate, Selector, Step,
    attribute::{Attribute, Segment},
};

fn is_filtered_closure(steps: &[Step<'_>]) -> bool {
    let mut traversals = steps.iter().filter(|step| !step.is_filter());
    matches!(traversals.next(), Some(Step::Recursive(..))) && traversals.next().is_none()
}

#[derive(PartialEq, Eq)]
enum Effect {
    Filter,
    Exclusion,
    Traversal,
}

impl Effect {
    // Both sequences and alternatives preserve the input only if every
    // constituent does. A traversal anywhere prevents lifting exclusions.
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
    pub(super) fn preserves_input(&self) -> bool {
        self.effect() != Effect::Traversal
    }

    fn has_positive_error_gate(&self) -> bool {
        match self {
            Self::Attribute(attr) => attr.reads_error_value(),
            Self::Test(arg) | Self::In(arg) => arg.steps.needs_error_choices(false),
            Self::Union(arms) => arms
                .iter()
                .flat_map(|arm| &arm.steps)
                .any(Self::has_positive_error_gate),
            _ => false,
        }
    }

    fn effect(&self) -> Effect {
        match self {
            Self::Not(arg) if arg.steps.needs_error_choices(false) => Effect::Exclusion,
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
        if depth >= 64 {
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
            match step {
                // Existence and membership coincide when the only possible
                // result is the input. Expose the whole conjunction, gates
                // included, before combining it with surrounding exclusions.
                Step::Test(arg) | Step::In(arg)
                    if Effect::of(&arg.steps.steps) == Effect::Exclusion =>
                {
                    steps.extend(arg.steps.steps);
                }
                // A positive closure of filters is just one application.
                Step::Recursive(arg, _) if Effect::of(&arg.steps) != Effect::Traversal => {
                    steps.extend(arg.steps);
                }
                // Restricting either endpoint of a transitive relation to a
                // filter preserves transitivity, even on a long acyclic path.
                Step::Recursive(arg, _) if is_filtered_closure(&arg.steps) => {
                    steps.extend(arg.steps);
                }
                _ => steps.push(step),
            }
            self.skip_space();
        }
        if steps.len() > 1 {
            steps.retain(|step| !matches!(step, Step::Type("*")));
            if steps.is_empty() {
                steps.push(Step::Type("*"));
            }
        }
        (!steps.is_empty()).then(|| Self::selector(position, Self::combine_exclusions(steps)))
    }

    // Filters keep the same input. Evaluate their exclusions as one negated
    // union so complementary witnesses meet before either becomes a bool.
    // Traversals start a new group; unrelated endpoints keep distinct pins.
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
                    let arms = Self::excluded_paths(exclusions.drain(..), &mut result);
                    let position = arms[0].error_continuations[0].borrow().position;
                    result.push(Step::Not(Self::alternatives(position, arms)));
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
                (Effect::Exclusion, Step::Not(arg)) => excluded.push(arg.steps),
                // A local union fails only when every arm misses.
                (Effect::Exclusion, Step::Union(arms)) => {
                    let position = arms[0].error_continuations[0].borrow().position;
                    let misses = arms.into_iter().map(Self::miss).collect();
                    excluded.push(Self::selector(position, misses));
                }
                (_, other) => gates.push(other),
            }
        }
        excluded
    }

    fn miss(arm: Selector<'a>) -> Step<'a> {
        if Effect::of(&arm.steps) != Effect::Exclusion {
            return Step::Not(Predicate::new(arm));
        }
        // A gated arm misses if its gates fail OR an excluded path matches.
        // Keep each path's endpoint witnesses instead of negating a boolean
        // for the whole arm. Nested unions stay factored.
        let position = arm.error_continuations[0].borrow().position;
        let mut gates = Vec::new();
        let mut excluded = Self::excluded_paths(arm.steps, &mut gates);
        if !gates.is_empty() {
            let gate = Predicate::new(Self::selector(position, gates));
            excluded.push(Self::selector(position, vec![Step::Not(gate)]));
        }
        Step::Test(Self::alternatives(position, excluded))
    }

    fn alternatives(position: usize, mut arms: Vec<Selector<'a>>) -> Predicate<'a> {
        let selector = if arms.len() == 1 {
            arms.remove(0)
        } else {
            Self::selector(position, vec![Step::Union(arms)])
        };
        Predicate::new(selector)
    }

    fn selector(position: usize, mut steps: Vec<Step<'a>>) -> Selector<'a> {
        // Apply an immediate type filter before initializing or checking a scope.
        let mut next_kind = None;
        for step in steps.iter_mut().rev() {
            if let Step::Neighbor(_, _, kind) = step {
                *kind = next_kind;
            }
            next_kind = match step {
                Step::Type(kind) => Some(*kind),
                _ => None,
            };
        }
        Selector {
            steps,
            continuations: Default::default(),
            error_continuations: [position; 2].map(|position| {
                super::ErrorCache {
                    position,
                    ..super::ErrorCache::default()
                }
                .into()
            }),
        }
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
            "test" => Some(Step::Test(Self::alternatives(self.0.len(), arguments))),
            "is" | "each" => Some(Step::Union(arguments)),
            "topdown" if arguments.len() <= 2 => Some(Step::TopDown(
                arguments.into_iter().map(Predicate::new).collect(),
            )),
            "topdown" => None,
            "not" | "in" | "recursive" | "root" if arguments.len() != 1 => None,
            // Negate local exclusions while their paths are still factored.
            // Projecting a multi-endpoint miss first would lose its pins.
            "not" => Some(Self::miss(arguments.pop()?)),
            "in" => Some(Step::In(Predicate::new(arguments.pop()?))),
            "recursive" => Some(Step::Recursive(arguments.pop()?, Box::default())),
            "root" => Some(Step::Root(
                self.0.len(),
                arguments.pop()?,
                Default::default(),
            )),
            // Smithy requires unknown functions to yield the empty set.
            _ => Some(Step::Union(Vec::new())),
        }
    }

    fn directed(&mut self, reverse: bool) -> Option<Step<'a>> {
        let mut labels = Vec::new();
        loop {
            self.skip_space();
            let label = self.identifier()?;
            if !matches!(
                label,
                "member"
                    | "trait"
                    | "input"
                    | "output"
                    | "error"
                    | "resource"
                    | "operation"
                    | "identifier"
                    | "property"
                    | "collectionOperation"
            ) && Lifecycle::from_keyword(label).is_none()
            {
                return None;
            }
            labels.push(label);
            self.skip_space();
            if !self.take(",") {
                break;
            }
        }
        self.take(if reverse { "]-" } else { "]->" })
            .then_some(Step::Neighbor(reverse, labels, None))
    }

    fn attribute(&mut self) -> Option<Attribute<'a>> {
        use Segment::{Keys, Length, Name, Values};

        self.skip_space();
        let mut path = vec![Name(self.identifier()?)];
        self.skip_space();
        while self.take("|") {
            self.skip_space();
            let segment = if self.take("(") {
                self.skip_space();
                let property = self.identifier()?;
                self.skip_space();
                self.take(")").then_some(())?;
                match property {
                    "length" => Length,
                    "values" => Values,
                    "keys" => Keys,
                    _ => return None,
                }
            } else {
                let start = self.0;
                let segment = self.literal()?;
                if path == [Name("trait")] {
                    let mut id = Self(segment);
                    if !id.is_trait_id() {
                        self.0 = start;
                        return None;
                    }
                }
                Name(segment)
            };
            path.push(segment);
            self.skip_space();
        }
        match path.as_slice() {
            [Name("service")] | [Name("trait"), ..] | [Name("service"), Name("version"), ..] => {}
            [Name("id"), tail @ ..] | [Name("service"), Name("id"), tail @ ..] => {
                // ID properties are checked; subsequent scalar lookups can be absent.
                if !matches!(
                    tail,
                    [] | [Name("name" | "member" | "namespace") | Length, ..]
                ) {
                    return None;
                }
            }
            _ => return None,
        }
        let mut attr = Attribute {
            path,
            operator: "",
            values: Vec::new(),
            insensitive: false,
        };
        if !self.take("]") {
            attr.operator = ["!=", "=", "^=", "$=", "*=", "?=", ">=", "<=", ">", "<"]
                .into_iter()
                .find(|op| self.take(op))?;
            loop {
                self.skip_space();
                attr.values.push(self.literal()?);
                self.skip_space();
                if !self.take(",") {
                    break;
                }
            }
            attr.insensitive = self.take("i");
            self.skip_space();
            self.take("]").then_some(())?;
        }
        Some(attr)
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
