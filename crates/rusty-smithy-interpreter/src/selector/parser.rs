use rusty_smithy_ast::lexical::{identifier_prefix, is_valid_identifier, is_valid_number};
use rusty_smithy_ast::{Lifecycle, SimpleType};

use super::{
    Predicate, Selector, Step,
    attribute::{Attribute, Comparison, Operand, Segment, Segment::Key},
};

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
            // After a root, steps depend only on its result until another root
            // is reached. Keep each suffix with the root that caches it.
            if !matches!(step, Step::Root { .. })
                && let Some(Step::Root { suffix, .. }) = steps.last_mut()
            {
                suffix.push(step);
            } else {
                steps.push(step);
            }
            self.skip_space();
        }
        (!steps.is_empty()).then_some(steps)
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
            "root" => Some(Step::Root {
                argument: arguments.pop()?,
                suffix: Vec::new(),
                results: std::cell::OnceCell::new(),
            }),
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
            let path = self.path(first)?;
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

    fn operand(&mut self, scope: Option<&[Segment<'_>]>) -> Option<Operand<'a>> {
        self.skip_space();
        let value = if self.take("@{") {
            let prefix = scope?;
            let first = self.segment()?;
            let path = self.path(first)?;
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

fn validate_root(path: &[Segment<'_>]) -> Option<()> {
    // On a scalar, (first) and every subsequent lookup yield absence.
    let scalar = |tail: &[Segment<'_>]| {
        matches!(
            tail,
            [] | [Segment::Length] | [Segment::First, ..] | [Segment::Length, Segment::First, ..]
        )
        .then_some(())
    };
    match path {
        [Key("trait"), Segment::First, ..] => None,
        [Key("trait"), Key(name), ..] => {
            let mut parser = Parser(name);
            let root = parser.shape_id()?;
            if root.contains('#') && parser.take("$") {
                let _ = parser.identifier()?;
            }
            parser.0.is_empty().then_some(())
        }
        [Key("service")] | [Key("trait"), ..] => Some(()),
        [Key("service"), Key("version"), tail @ ..] => scalar(tail),
        [Key("id"), tail @ ..] | [Key("service"), Key("id"), tail @ ..] => match tail {
            [Key("name" | "member" | "namespace"), rest @ ..] => scalar(rest),
            [] | [Segment::Length, ..] => scalar(tail),
            _ => None,
        },
        _ => None,
    }
}
