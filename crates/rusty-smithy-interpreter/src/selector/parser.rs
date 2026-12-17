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
            .filter(|s| matches!(s, Step::Not(_)))
            .nth(1)
            .is_none()
        {
            return steps;
        }
        let mut result = Vec::with_capacity(steps.len());
        let mut exclusions = Vec::new();
        let mut steps = steps.into_iter().peekable();
        while let Some(step) = steps.next() {
            match step {
                Step::Not(arg) if arg.steps.needs_error_choices(false) => {
                    exclusions.push(arg.steps);
                }
                _ => result.push(step),
            }
            if !exclusions.is_empty() && !steps.peek().is_some_and(Step::is_filter) {
                let position = exclusions[0].error_continuations[0].borrow().position;
                let predicate = Self::alternatives(position, std::mem::take(&mut exclusions));
                result.push(Step::Not(predicate));
            }
        }
        result
    }

    fn alternatives(position: usize, mut arms: Vec<Selector<'a>>) -> Predicate<'a> {
        let selector = if arms.len() == 1 {
            arms.remove(0)
        } else {
            Self::selector(position, vec![Step::Union(arms)])
        };
        Predicate::new(selector)
    }

    fn selector(position: usize, steps: Vec<Step<'a>>) -> Selector<'a> {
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
            "not" => Some(Step::Not(Predicate::new(arguments.pop()?))),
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
            .then_some(Step::Neighbor(reverse, labels))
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
