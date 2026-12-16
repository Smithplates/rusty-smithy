use proc_macro2::Span;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{Ident, ImplItemFn, ItemFn, TraitItemFn};

#[derive(Debug)]
pub(super) struct Function {
    pub(super) name: String,
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) code: String,
}

pub(super) fn extract_functions(source: &str) -> syn::Result<Vec<Function>> {
    let file = syn::parse_file(source)?;
    let mut extractor = Extractor::default();
    extractor.visit_file(&file);
    extractor.functions.into_iter().collect()
}

#[derive(Default)]
struct Extractor {
    functions: Vec<syn::Result<Function>>,
}

impl Extractor {
    fn record(&mut self, name: &Ident, span: Span) {
        self.functions.push(
            span.source_text()
                .map(|code| Function {
                    name: name.to_string(),
                    start: span.start().line,
                    end: span.end().line,
                    code,
                })
                .ok_or_else(|| syn::Error::new(span, "function source is unavailable")),
        );
    }
}

impl Visit<'_> for Extractor {
    fn visit_item_fn(&mut self, item: &ItemFn) {
        self.record(&item.sig.ident, item.span());
        visit::visit_item_fn(self, item);
    }

    fn visit_impl_item_fn(&mut self, item: &ImplItemFn) {
        self.record(&item.sig.ident, item.span());
        visit::visit_impl_item_fn(self, item);
    }

    fn visit_trait_item_fn(&mut self, item: &TraitItemFn) {
        if item.default.is_some() {
            self.record(&item.sig.ident, item.span());
        }
        visit::visit_trait_item_fn(self, item);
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
    fn preserves_utf8_source_and_inclusive_line_numbers() {
        let code = "#[test]\r\nfn café() {\r\n    // λ\r\n}";
        let found = extract_functions(&format!("\n/* 🦀 */ {code} fn next() {{}}")).unwrap();
        assert_eq!(found[0].code, code);
        assert_eq!((found[0].start, found[0].end), (2, 5));
    }

    #[test]
    fn rejects_malformed_source() {
        assert!(extract_functions("fn missing_body()").is_err());
    }
}
