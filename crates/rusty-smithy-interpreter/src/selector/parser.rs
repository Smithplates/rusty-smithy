use rusty_smithy_ast::lexical::{identifier_prefix, is_valid_identifier, is_valid_number};
use rusty_smithy_ast::{Lifecycle, SimpleType};

use super::{
    Predicate, Root, Selector, Step,
    attribute::{Attribute, Comparison, Operand, Segment, Segment::Key},
};

pub(super) fn parse(text: &str) -> Result<Selector<'_>, usize> {
    let mut parser = Parser(text);
    match parser.sequence(0) {
        Some(mut steps) if parser.0.is_empty() => {
            let streaming = steps.iter().any(Step::uses_variables);
            cache_suffixes(&mut steps, streaming);
            Ok(steps)
        }
        _ => Err(text.len() - parser.0.len()),
    }
}

fn cache_suffixes(steps: &mut Selector<'_>, streaming: bool) {
    for step in &mut *steps {
        match step {
            Step::Root(root) => {
                // Each root argument starts with fresh bindings.
                let isolated = root.argument.iter().any(Step::uses_variables);
                cache_suffixes(&mut root.argument, isolated);
            }
            Step::Store(_, arg) | Step::Recursive(arg) => cache_suffixes(arg, streaming),
            Step::Union(args) => {
                for arg in args {
                    cache_suffixes(arg, streaming);
                }
            }
            Step::Test(args) | Step::TopDown(args) => {
                for arg in args {
                    cache_suffixes(&mut arg.steps, streaming);
                }
            }
            Step::Not(arg) | Step::In(arg) => cache_suffixes(&mut arg.steps, streaming),
            _ => {}
        }
    }
    if steps.iter().any(|step| matches!(step, Step::Root(_))) {
        for step in std::mem::take(steps) {
            // Streaming must preserve discovery order and binding effects.
            // Type filters alone can always run on the cached set.
            if !matches!(step, Step::Root(_))
                && (!streaming || matches!(step, Step::Type(_)))
                && let Some(Step::Root(root)) = steps.last_mut()
            {
                root.suffix.push(step);
            } else {
                steps.push(step);
            }
        }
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
            steps.push(step);
            self.skip_space();
        }
        (!steps.is_empty()).then_some(steps)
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
        let name = self.identifier()?;
        self.skip_space();
        self.take("(").then_some(())?;
        let mut arguments = vec![self.sequence(depth)?];
        while self.take(",") {
            arguments.push(self.sequence(depth)?);
        }
        self.take(")").then_some(())?;
        match name {
            "test" => Some(Step::Test(
                arguments.into_iter().map(Predicate::new).collect(),
            )),
            "is" | "each" => Some(Step::Union(arguments)),
            "topdown" if arguments.len() <= 2 => Some(Step::TopDown(
                arguments.into_iter().map(Predicate::new).collect(),
            )),
            "topdown" => None,
            "not" | "in" | "recursive" | "root" if arguments.len() != 1 => None,
            "not" => Some(Step::Not(Predicate::new(arguments.pop()?))),
            "in" => Some(Step::In(Predicate::new(arguments.pop()?))),
            "recursive" => Some(Step::Recursive(arguments.pop()?)),
            "root" => Some(Step::Root(Root {
                argument: arguments.pop()?,
                suffix: Vec::new(),
                results: std::cell::OnceCell::new(),
            })),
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
            self.path(first)?
        };
        let scope = PathKind::Shape.resolve(&path)?;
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

    fn path(&mut self, first: Segment<'a>) -> Option<Vec<Segment<'a>>> {
        let mut path = vec![first];
        self.skip_space();
        while self.take("|") {
            path.push(self.segment()?);
            self.skip_space();
        }
        Some(path)
    }

    fn segment(&mut self) -> Option<Segment<'a>> {
        self.skip_space();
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
        let value = if self.take("@{") {
            let first = self.segment()?;
            let path = self.path(first)?;
            self.take("}").then_some(())?;
            let _ = scope?.resolve(&path)?;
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
            self.0 = text.trim_start_matches(|c: char| {
                c.is_ascii_digit() || matches!(c, '.' | '+' | '-' | 'e' | 'E')
            });
            let value = text.get(..text.len() - self.0.len())?;
            return is_valid_number(value).then_some(value);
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
    // A scoped assertion starts on one element, not the enclosing projection.
    fn resolve(mut self, path: &[Segment<'_>]) -> Option<Self> {
        let mut projected = false;
        for &segment in path {
            if projected && matches!(segment, Segment::First) {
                projected = false;
                continue;
            }
            self = match (self, segment) {
                (Self::Shape, Key("var")) => Self::Variables,
                (Self::Variables, Key(_)) => {
                    projected = true;
                    Self::Shape
                }
                (Self::Shape, Key("service")) => Self::Service,
                (Self::Shape, Key("trait")) => Self::Traits,
                (Self::Traits, Segment::Keys) => {
                    projected = true;
                    Self::Id
                }
                (Self::Traits, Key(name)) => {
                    let mut parser = Parser(name);
                    let root = parser.shape_id()?;
                    if root.contains('#') && parser.take("$") {
                        let _ = parser.identifier()?;
                    }
                    parser.0.is_empty().then_some(Self::Dynamic)?
                }
                (Self::Traits, Segment::Values | Segment::Length) => Self::Dynamic,
                (Self::Shape | Self::Service, Key("id")) => Self::Id,
                (Self::Service, Key("version"))
                | (Self::Id, Key("name" | "member" | "namespace")) => Self::Text,
                (Self::Id | Self::Text, Segment::Length) => Self::Length,
                (Self::Text | Self::Length, Segment::First) => Self::Absent,
                (Self::Dynamic | Self::Absent, _) => return Some(self),
                _ => return None,
            };
        }
        Some(self)
    }
}
