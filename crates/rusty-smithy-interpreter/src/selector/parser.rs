use std::cell::OnceCell;
use std::collections::HashSet;

use rusty_smithy_ast::lexical::{identifier_prefix, is_valid_identifier, number_prefix};
use rusty_smithy_ast::{Lifecycle, SimpleType};

use super::{
    Predicate, Selector, Step,
    attribute::{Attribute, Comparison, Operand, Segment, Segment::Key},
};

fn is_filtered_closure(steps: &[Step<'_>]) -> bool {
    let mut traversals = steps.iter().filter(|step| !step.is_filter());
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
            Self::Type(_) => 0,
            Self::Attribute(attr) => usize::from(attr.reads_error_value()),
            Self::Local(_) => 1,
            Self::Test(arg) | Self::Not(arg) | Self::In(arg) => {
                InputPrefix::sequence(&arg.steps.steps).reads
            }
            // Topdown can emit its input before visiting any child.
            Self::TopDown(args) => args
                .iter()
                .map(|arg| InputPrefix::sequence(&arg.steps.steps).reads)
                .sum(),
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

    fn effect(&self) -> Effect {
        match self {
            Self::Not(arg) if arg.steps.needs_error_choices(false) => Effect::Exclusion,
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
                    let position = arms[0].error_continuations.borrow().position;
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
                    let position = arms[0].error_continuations.borrow().position;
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
        let position = arm.error_continuations.borrow().position;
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

    fn group_local_errors(steps: Vec<Step<'a>>) -> Vec<Step<'a>> {
        if matches!(steps.as_slice(), [step] if !matches!(step, Step::Union(_))) {
            return steps;
        }
        let mut result = Vec::with_capacity(steps.len());
        let mut steps = steps.into_iter().peekable();
        while steps.peek().is_some() {
            let start = result.len();
            let mut reads = 0;
            // Local groups are filters: every arm must preserve its input.
            while let Some(step) = steps
                .peek()
                .filter(|step| step.effect() != Effect::Traversal)
            {
                reads += step.input_prefix().reads;
                result.extend(steps.next());
            }
            // Collapse only repeated reads. Nested groups reuse the outer choice.
            if reads > 1 {
                let group = result.split_off(start);
                result.push(Step::Local(group));
            }
            result.extend(steps.next());
        }
        result
    }

    fn selector(position: usize, steps: Vec<Step<'a>>) -> Selector<'a> {
        Selector {
            steps: Self::group_local_errors(steps),
            continuations: super::Cache::default(),
            error_continuations: super::ErrorCache {
                position,
                ..super::ErrorCache::default()
            }
            .into(),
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
            "root" => Some(Step::Root(self.0.len(), arguments.pop()?, OnceCell::new())),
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
            .then_some(Step::Neighbor(reverse, labels))
    }

    fn attribute(&mut self) -> Option<Attribute<'a>> {
        let scoped = self.take("@");
        self.skip_space();
        let path = if scoped && self.0.starts_with(':') {
            Vec::new()
        } else {
            let first = Key(self.identifier()?);
            let path = self.path(first, true)?;
            validate_root(&path)?;
            path
        };
        let attribute = if scoped {
            self.take(":").then_some(())?;
            let mut assertions = Vec::new();
            loop {
                assertions.push((self.operand(Some(&path))?, self.comparison(Some(&path))?));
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

    fn path(&mut self, first: Segment<'a>, at_root: bool) -> Option<Vec<Segment<'a>>> {
        let mut path = vec![first];
        self.skip_space();
        while self.take("|") {
            path.push(self.segment(at_root && matches!(path.as_slice(), [Key("trait")]))?);
            self.skip_space();
        }
        Some(path)
    }

    fn segment(&mut self, trait_key: bool) -> Option<Segment<'a>> {
        self.skip_space();
        if !self.take("(") {
            let start = self.0;
            let name = self.literal()?;
            let name = if trait_key {
                if !Parser(name).is_trait_id() {
                    self.0 = start;
                    return None;
                }
                // Canonicalize only trait-map keys, never node properties.
                name.strip_prefix("smithy.api#").unwrap_or(name)
            } else {
                name
            };
            return Some(Key(name));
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

    fn operand(&mut self, scope: Option<&[Segment<'_>]>) -> Option<Operand<'a>> {
        self.skip_space();
        let value = if self.0.starts_with("@{") {
            let prefix = scope?;
            let _ = self.take("@{");
            let first = self.segment(matches!(prefix, [Key("trait")]))?;
            let path = self.path(first, prefix.is_empty())?;
            self.take("}").then_some(())?;
            if prefix.is_empty() {
                validate_root(&path)?;
            } else if !matches!(prefix, [Key("trait"), _, ..]) {
                validate_root(&[prefix, &path].concat())?;
            }
            Operand::Path(path)
        } else {
            Operand::Literal(self.literal()?)
        };
        self.skip_space();
        Some(value)
    }

    fn comparison(&mut self, scope: Option<&[Segment<'_>]>) -> Option<Comparison<'a>> {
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

fn validate_root(path: &[Segment<'_>]) -> Option<()> {
    match path {
        [Key("trait"), Segment::First, ..] => None,
        [Key("service")] | [Key("trait"), ..] | [Key("service"), Key("version"), ..] => Some(()),
        [Key("id"), tail @ ..] | [Key("service"), Key("id"), tail @ ..] => match tail {
            [] | [Key("name" | "member" | "namespace") | Segment::Length, ..] => Some(()),
            _ => None,
        },
        _ => None,
    }
}
