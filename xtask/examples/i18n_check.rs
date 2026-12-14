//! Verify the actual registered workbench strings, including registrations built from command IDs.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};
use syn::visit::{self, Visit};
type Catalog = BTreeMap<String, String>;

fn placeholders(text: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        if (c == '{' || c == '}') && it.peek() == Some(&c) {
            it.next();
            continue;
        }
        if c == '{' {
            let arg: String = it.by_ref().take_while(|v| *v != '}').collect();
            result.push(arg);
        }
    }
    result.sort();
    result
}
fn compare(zh: &Catalog, en: &Catalog) -> Vec<String> {
    let mut errors = Vec::new();
    for (key, text) in zh {
        match en.get(key) {
            None => errors.push(format!("crates/rove-i18n/en.json: missing {key}")),
            Some(other) if placeholders(text) != placeholders(other) => errors.push(format!(
                "crates/rove-i18n/en.json: {key} placeholders {:?} != {:?}",
                placeholders(text),
                placeholders(other)
            )),
            Some(other) if other.is_empty() && !text.is_empty() => {
                errors.push(format!("crates/rove-i18n/en.json: empty {key}"))
            }
            _ => {}
        }
    }
    for key in en.keys().filter(|k| !zh.contains_key(*k)) {
        errors.push(format!(
            "crates/rove-ui/src/skeleton/appearance.rs: missing registration for {key}"
        ));
    }
    errors
}
#[derive(Default)]
struct Scan {
    literals: Vec<String>,
}
fn production(attrs: &[syn::Attribute]) -> bool {
    !attrs.iter().any(|a| {
        a.path().is_ident("test")
            || a.path().segments.last().is_some_and(|s| s.ident == "test")
            || (a.path().is_ident("cfg") && a.parse_args::<syn::Ident>().is_ok_and(|i| i == "test"))
    })
}
impl Scan {
    fn tokens(&mut self, ts: proc_macro2::TokenStream) {
        use proc_macro2::TokenTree;
        for t in ts {
            match t {
                TokenTree::Group(g)
                    if g.delimiter() == proc_macro2::Delimiter::Bracket
                        && matches!(g.stream().into_iter().next(),Some(TokenTree::Ident(i)) if i=="doc") =>
                    {}
                TokenTree::Group(g) => self.tokens(g.stream()),
                TokenTree::Literal(l) => {
                    if let Ok(s) = syn::parse_str::<syn::LitStr>(&l.to_string()) {
                        self.literals.push(s.value());
                    }
                }
                _ => {}
            }
        }
    }
}
impl<'ast> Visit<'ast> for Scan {
    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        if production(&m.attrs) {
            visit::visit_item_mod(self, m);
        }
    }
    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        if production(&f.attrs) {
            visit::visit_item_fn(self, f);
        }
    }
    fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
        if production(&f.attrs) {
            visit::visit_impl_item_fn(self, f);
        }
    }
    fn visit_attribute(&mut self, _: &'ast syn::Attribute) {}
    fn visit_lit_str(&mut self, l: &'ast syn::LitStr) {
        self.literals.push(l.value());
    }
    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        self.tokens(m.tokens.clone());
    }
}
fn scan(
    dir: &Path,
    counts: &mut BTreeMap<String, usize>,
    errors: &mut Vec<String>,
) -> Result<(), Box<dyn std::error::Error>> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name == "tests"
            || name == "tests.rs"
            || name.ends_with("_tests.rs")
            || name.ends_with("_tests")
        {
            continue;
        }
        if entry.file_type()?.is_dir() {
            scan(&path, counts, errors)?;
            continue;
        }
        if path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        let mut check = Scan::default();
        let source = fs::read_to_string(&path)?;
        check.visit_file(&syn::parse_file(&source)?);
        for text in check.literals {
            if text.chars().any(|c| matches!(c, '\u{3400}'..='\u{9fff}')) {
                errors.push(format!("{}: literal {text:?}", path.display()));
            }
            *counts.entry(text).or_default() += 1;
        }
    }
    Ok(())
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let strict = std::env::args().any(|s| s == "--strict");
    let table = rove_ui::skeleton::appearance::strings()?;
    let zh = table
        .entries()
        .map(|(k, v)| (k.to_owned(), v.to_string()))
        .collect::<Catalog>();
    let en = rove_ui::skeleton::locale::english_entries();
    let mut errors = compare(&zh, en);
    let mut counts = BTreeMap::new();
    for path in ["crates/rove-ui/src", "crates/rove-app/src"] {
        scan(Path::new(path), &mut counts, &mut errors)?;
    }
    let unused = zh
        .keys()
        .filter(|k| counts.get(*k).copied().unwrap_or_default() < 2)
        .collect::<BTreeSet<_>>();
    for key in unused.iter().take(if strict { usize::MAX } else { 10 }) {
        eprintln!("warning: possibly unused or dynamically resolved key {key}");
    }
    for msg in &errors {
        eprintln!("{msg}");
    }
    println!(
        "{} registered keys, {} English keys, {} errors, {} possible unused",
        zh.len(),
        en.len(),
        errors.len(),
        unused.len()
    );
    if !errors.is_empty() || (strict && !unused.is_empty()) {
        return Err("i18n-check failed".into());
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_missing_english_entries_and_arguments_in_the_workbench() {
        let table = rove_ui::skeleton::appearance::strings().unwrap();
        let zh = table
            .entries()
            .map(|(k, v)| (k.to_owned(), v.to_string()))
            .collect::<Catalog>();
        let mut en = rove_ui::skeleton::locale::english_entries().clone();
        assert!(compare(&zh, &en).is_empty());
        en.remove("menu.find");
        *en.get_mut("peek.referenceCount").unwrap() = "references".into();
        let errors = compare(&zh, &en);
        assert_eq!(errors.len(), 2);
        assert!(errors
            .iter()
            .any(|e| e.contains("en.json: missing menu.find")));
        assert!(errors
            .iter()
            .any(|e| e.contains("peek.referenceCount") && e.contains("count")));
    }
    #[test]
    fn detects_missing_keys_and_placeholder_multiplicity() {
        let zh = Catalog::from([("sample".into(), "{{x}} {count} {count}".into())]);
        assert!(compare(&zh, &Catalog::new())[0].contains("sample"));
        assert!(!compare(&zh, &Catalog::from([("sample".into(), "{count}".into())])).is_empty());
        assert!(compare(
            &zh,
            &Catalog::from([("sample".into(), "{count} and {count}".into())])
        )
        .is_empty());
    }
}
