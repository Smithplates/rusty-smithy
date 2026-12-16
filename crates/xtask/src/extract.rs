use proc_macro2::Span;
use syn::ext::IdentExt;
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{
    Attribute, Ident, ImplItemFn, ItemFn, ItemImpl, ItemMod, ItemTrait, Path, Token, TraitItemFn,
    Type,
};

#[derive(Debug)]
pub(super) struct Function {
    pub(super) name: String,
    pub(super) start: proc_macro2::LineColumn,
    pub(super) code: String,
    pub(super) module: String,
    pub(super) is_test: bool,
    pub(super) owner: Option<String>,
}

pub(super) fn extract_functions(source: &str) -> syn::Result<Vec<Function>> {
    let file = syn::parse_file(source)?;
    let mut extractor = Extractor {
        is_test: has_test_attr(&file.attrs),
        ..Extractor::default()
    };
    extractor.visit_file(&file);
    extractor.functions.into_iter().collect()
}

#[derive(Default)]
struct Extractor<'ast> {
    functions: Vec<syn::Result<Function>>,
    modules: Vec<String>,
    is_test: bool,
    owner: Option<&'ast Ident>,
}

fn has_test_attr(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        is_bare_name(attr.path(), "test")
            || (is_bare_name(attr.path(), "cfg")
                && attr
                    .parse_args_with(Punctuated::<Path, Token![,]>::parse_terminated)
                    .is_ok_and(|args| {
                        args.len() == 1
                            && args.first().is_some_and(|path| is_bare_name(path, "test"))
                    }))
    })
}

fn is_bare_name(path: &Path, name: &str) -> bool {
    path.get_ident().is_some_and(|ident| ident.unraw() == name)
}

impl Extractor<'_> {
    fn with_test_context(&mut self, is_test: bool, visit: impl FnOnce(&mut Self)) {
        let previous = self.is_test;
        self.is_test |= is_test;
        visit(self);
        self.is_test = previous;
    }

    fn record(&mut self, name: &Ident, span: Span, owner: Option<&Ident>) {
        self.functions.push(
            span.source_text()
                .map(|code| Function {
                    name: name.to_string(),
                    start: span.start(),
                    code,
                    module: self.modules.join("::"),
                    is_test: self.is_test,
                    owner: owner.map(ToString::to_string),
                })
                .ok_or_else(|| syn::Error::new(span, "function source is unavailable")),
        );
    }
}

impl<'ast> Visit<'ast> for Extractor<'ast> {
    fn visit_item_mod(&mut self, item: &'ast ItemMod) {
        self.modules.push(item.ident.to_string());
        self.with_test_context(
            item.ident.unraw() == "tests" || has_test_attr(&item.attrs),
            |this| {
                visit::visit_item_mod(this, item);
            },
        );
        drop(self.modules.pop());
    }

    fn visit_item_impl(&mut self, item: &'ast ItemImpl) {
        let owner = match item.self_ty.as_ref() {
            Type::Path(path) if path.qself.is_none() => {
                path.path.segments.last().map(|segment| &segment.ident)
            }
            _ => None,
        };
        let previous = std::mem::replace(&mut self.owner, owner);
        self.with_test_context(has_test_attr(&item.attrs), |this| {
            visit::visit_item_impl(this, item);
        });
        self.owner = previous;
    }

    fn visit_item_trait(&mut self, item: &'ast ItemTrait) {
        let previous = self.owner.replace(&item.ident);
        self.with_test_context(has_test_attr(&item.attrs), |this| {
            visit::visit_item_trait(this, item);
        });
        self.owner = previous;
    }

    fn visit_item_fn(&mut self, item: &'ast ItemFn) {
        self.with_test_context(has_test_attr(&item.attrs), |this| {
            this.record(&item.sig.ident, item.span(), None);
            visit::visit_item_fn(this, item);
        });
    }

    fn visit_impl_item_fn(&mut self, item: &'ast ImplItemFn) {
        self.with_test_context(has_test_attr(&item.attrs), |this| {
            this.record(&item.sig.ident, item.span(), this.owner);
            visit::visit_impl_item_fn(this, item);
        });
    }

    fn visit_trait_item_fn(&mut self, item: &'ast TraitItemFn) {
        self.with_test_context(has_test_attr(&item.attrs), |this| {
            if item.default.is_some() {
                this.record(&item.sig.ident, item.span(), this.owner);
            }
            visit::visit_trait_item_fn(this, item);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::extract_functions;

    #[test]
    fn finds_only_functions_with_bodies() {
        for (source, names) in [
            (
                "impl S { fn method(&self) { fn nested() {} } }",
                vec!["method", "nested"],
            ),
            (
                "trait T { fn required(); fn provided() {} }",
                vec!["provided"],
            ),
            ("mod tests { #[test] fn candidate() {} }", vec!["candidate"]),
        ] {
            let found = extract_functions(source).unwrap();
            assert_eq!(
                found.iter().map(|f| &f.name).collect::<Vec<_>>(),
                names,
                "{source}"
            );
        }
    }

    #[test]
    fn records_module_paths_and_owners() {
        for (source, expected) in [
            (
                "mod outer { mod inner { fn f() {} } } fn root() {}",
                vec![("f", "outer::inner", None), ("root", "", None)],
            ),
            (
                "mod m { impl<T> Trait for crate::S<T> { fn method() { fn nested() {} } } }",
                vec![("method", "m", Some("S")), ("nested", "m", None)],
            ),
            (
                "trait T { fn provided() {} } impl Trait for (A, B) { fn method() {} }",
                vec![("provided", "", Some("T")), ("method", "", None)],
            ),
        ] {
            let found = extract_functions(source).unwrap();
            let actual: Vec<_> = found
                .iter()
                .map(|f| (f.name.as_str(), f.module.as_str(), f.owner.as_deref()))
                .collect();
            assert_eq!(actual, expected, "{source}");
        }
    }

    #[test]
    fn inherits_test_context_within_each_scope() {
        for (source, expected) in [
            ("#![cfg(test)] fn f() { fn nested() {} }", vec![true, true]),
            (
                "mod tests { mod inner { fn helper() {} } } fn sibling() {}",
                vec![true, false],
            ),
            ("mod m { #![cfg(test)] fn f() {} }", vec![true]),
            (
                "#[cfg(test)] impl S { fn helper() { fn nested() {} } } fn sibling() {}",
                vec![true, true, false],
            ),
            (
                "impl S { #[cfg(test)] fn helper() { fn nested() {} } fn sibling() {} }",
                vec![true, true, false],
            ),
            (
                "#[cfg(test)] trait T { fn helper() {} } #[test] fn f() { fn nested() {} }",
                vec![true, true, true],
            ),
            (
                "#[cfg(test)] fn f() {} #[cfg(not(test))] fn sibling() {}",
                vec![true, false],
            ),
            ("#[cfg(test,)] fn f() {} fn sibling() {}", vec![true, false]),
            ("#[r#test] fn f() {} fn sibling() {}", vec![true, false]),
            (
                "mod r#tests { fn f() {} } fn sibling() {}",
                vec![true, false],
            ),
            ("#[r#cfg(r#test,)] fn f() {}", vec![true]),
            (
                "#[other::test] fn f() {} #[cfg(all(test, unix))] fn sibling() {}",
                vec![false, false],
            ),
        ] {
            let found = extract_functions(source).unwrap();
            let actual: Vec<_> = found.iter().map(|f| f.is_test).collect();
            assert_eq!(actual, expected, "{source}");
        }
    }

    #[test]
    fn preserves_utf8_source_and_start_line() {
        let code = "#[test]\r\nfn café() {\r\n    // λ\r\n}";
        let found = extract_functions(&format!("\n/* 🦀 */ {code} fn next() {{}}")).unwrap();
        assert_eq!(found[0].code, code);
        assert_eq!(found[0].start.line, 2);
    }

    #[test]
    fn rejects_malformed_source() {
        assert!(extract_functions("fn missing_body()").is_err());
    }
}
