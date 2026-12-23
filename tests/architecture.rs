//! The layer table in `ARCHITECTURE.md`, held against the paths `src` really
//! uses: a module may use its own layer and the ones below, and no two
//! top-level modules may depend on each other in a circle.
//!
//! Test code is not judged. A path a macro assembles from its arguments is not
//! seen.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use syn::buffer::{Cursor, TokenBuffer};
use syn::visit::{self, Visit};

type Graph = BTreeMap<String, BTreeMap<String, String>>;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// Module name to layer number, from the table's `| n | … | `a`, `b` |` rows.
fn layers(document: &str) -> BTreeMap<String, u32> {
    let mut out = BTreeMap::new();
    for row in document.lines().filter(|l| l.starts_with("| ")) {
        let cells: Vec<_> = row.trim_matches('|').split('|').map(str::trim).collect();
        let (Some(Ok(layer)), Some(modules)) = (cells.first().map(|c| c.parse()), cells.last())
        else {
            continue;
        };
        for module in modules.split(',').map(|m| m.trim().trim_matches('`')) {
            let twice = out.insert(module.to_owned(), layer).is_some();
            assert!(!twice, "ARCHITECTURE.md lists {module} twice");
        }
    }
    out
}

fn is_test_only(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("test")
            || attr.meta.require_list().is_ok_and(|cfg| {
                let when = cfg.tokens.to_string().replace(' ', "");
                cfg.path.is_ident("cfg") && (when == "test" || when.starts_with("all(test,"))
            })
    })
}

/// Collects every path of one file that starts at the crate root, resolving
/// `super` and `self` against the module the file defines.
struct Paths {
    module: Vec<String>,
    found: BTreeSet<Vec<String>>,
}

impl Paths {
    fn record(&mut self, path: &[String]) {
        let mut at = self.module.clone();
        let mut rest = path;
        match rest.first().map(String::as_str) {
            Some("crate") => {
                at.clear();
                rest = &rest[1..];
            }
            Some("self") => rest = &rest[1..],
            Some("super") => {}
            _ => return,
        }
        while rest.first().is_some_and(|s| s == "super") {
            at.pop();
            rest = &rest[1..];
        }
        at.extend(rest.iter().cloned());
        self.found.insert(at);
    }

    /// Macro arguments and bodies are not always Rust syntax, so read the paths
    /// out of the tokens. `prefix` is the path before a `{…}` group.
    /// Attributes also name paths inside strings: `with = "crate::a::b"`.
    fn tokens(&mut self, mut at: Cursor, prefix: &[String], strings: bool) {
        while !at.eof() {
            if let Some((inside, _, _, rest)) = at.any_group() {
                self.tokens(inside, prefix, strings);
                at = rest;
            } else if let Some((name, mut rest)) = at.ident() {
                let mut names = prefix.to_vec();
                names.push(name.to_string());
                while let Some(after) = path_separator(rest) {
                    if let Some((name, next)) = after.ident() {
                        names.push(name.to_string());
                        rest = next;
                    } else {
                        if let Some((inside, _, _, next)) = after.any_group() {
                            self.tokens(inside, &names, strings);
                            rest = next;
                        }
                        break;
                    }
                }
                // A lone `crate` or `super` here is a visibility.
                if names.len() > 1 {
                    self.record(&names);
                }
                at = rest;
            } else {
                if strings
                    && let Some((text, _)) = at.literal()
                    && let Ok(text) = syn::parse_str::<syn::LitStr>(&text.to_string())
                    && let Ok(path) = text.parse::<syn::Path>()
                {
                    self.visit_path(&path);
                }
                at = at.token_tree().unwrap().1;
            }
        }
    }
}

fn path_separator(at: Cursor) -> Option<Cursor> {
    let (first, at) = at.punct()?;
    let (second, at) = at.punct()?;
    (first.as_char() == ':' && second.as_char() == ':').then_some(at)
}

/// The paths a `use` names, each with the name it goes by afterwards.
fn imports(prefix: &[String], tree: &syn::UseTree) -> Vec<(Vec<String>, String)> {
    let with = |name: &syn::Ident| [prefix, &[name.to_string()]].concat();
    match tree {
        syn::UseTree::Path(p) => imports(&with(&p.ident), &p.tree),
        syn::UseTree::Name(n) => vec![(with(&n.ident), n.ident.to_string())],
        syn::UseTree::Rename(n) => vec![(with(&n.ident), n.rename.to_string())],
        syn::UseTree::Glob(_) => vec![(prefix.to_vec(), "*".to_owned())],
        syn::UseTree::Group(g) => g.items.iter().flat_map(|t| imports(prefix, t)).collect(),
    }
}

impl<'ast> Visit<'ast> for Paths {
    fn visit_item(&mut self, item: &'ast syn::Item) {
        let attrs: &[syn::Attribute] = match item {
            syn::Item::Mod(i) => &i.attrs,
            syn::Item::Fn(i) => &i.attrs,
            syn::Item::Use(i) => &i.attrs,
            syn::Item::Impl(i) => &i.attrs,
            syn::Item::Struct(i) => &i.attrs,
            syn::Item::Enum(i) => &i.attrs,
            syn::Item::Trait(i) => &i.attrs,
            syn::Item::Type(i) => &i.attrs,
            syn::Item::Static(i) => &i.attrs,
            syn::Item::Const(i) => &i.attrs,
            syn::Item::Macro(i) => &i.attrs,
            _ => &[],
        };
        if !is_test_only(attrs) {
            visit::visit_item(self, item);
        }
    }
    fn visit_item_mod(&mut self, module: &'ast syn::ItemMod) {
        self.module.push(module.ident.to_string());
        visit::visit_item_mod(self, module);
        self.module.pop();
    }
    fn visit_impl_item_fn(&mut self, method: &'ast syn::ImplItemFn) {
        if !is_test_only(&method.attrs) {
            visit::visit_impl_item_fn(self, method);
        }
    }
    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        if let syn::Meta::List(list) = &attr.meta {
            self.tokens(TokenBuffer::new2(list.tokens.clone()).begin(), &[], true);
        }
    }
    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        for (path, _) in imports(&[], &item.tree) {
            self.record(&path);
        }
    }
    /// `pub(crate)` names no dependency.
    fn visit_visibility(&mut self, _: &'ast syn::Visibility) {}
    fn visit_path(&mut self, path: &'ast syn::Path) {
        let names: Vec<_> = path.segments.iter().map(|s| s.ident.to_string()).collect();
        self.record(&names);
        visit::visit_path(self, path);
    }
    fn visit_macro(&mut self, call: &'ast syn::Macro) {
        self.tokens(TokenBuffer::new2(call.tokens.clone()).begin(), &[], false);
        visit::visit_macro(self, call);
    }
}

fn paths(module: &[String], source: &str) -> BTreeSet<Vec<String>> {
    let mut paths = Paths {
        module: module.to_vec(),
        found: BTreeSet::new(),
    };
    paths.visit_file(&syn::parse_file(source).unwrap());
    paths.found
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// Which top-level module uses which, with one file as the example.
fn graph(files: &[(Vec<String>, String)]) -> Graph {
    // `lib.rs` re-exports, such as `crate::Error`, belong to their module.
    let (_, library) = files.iter().find(|(module, _)| module.is_empty()).unwrap();
    let mut reexports = BTreeMap::new();
    for item in syn::parse_file(library).unwrap().items {
        let syn::Item::Use(item) = item else {
            continue;
        };
        for (path, name) in imports(&[], &item.tree) {
            assert_ne!(name, "*", "src/lib.rs re-exports a glob; name each item");
            let module = path.iter().find(|s| *s != "crate" && *s != "self");
            reexports.insert(name, module.unwrap().clone());
        }
    }
    let mut out = Graph::new();
    for (module, source) in files.iter().filter(|(module, _)| !module.is_empty()) {
        let uses = out.entry(module[0].clone()).or_default();
        for path in paths(module, source) {
            let Some(first) = path.first() else {
                panic!("{module:?} imports the crate root; name the module instead");
            };
            let target = reexports.get(first).unwrap_or(first);
            if target != &module[0] {
                uses.entry(target.clone())
                    .or_insert_with(|| module.join("/"));
            }
        }
    }
    out
}

fn violations(layers: &BTreeMap<String, u32>, graph: &Graph) -> Vec<String> {
    let mut out = Vec::new();
    for module in graph.keys().filter(|m| !layers.contains_key(*m)) {
        out.push(format!(
            "{module} has no layer; add it to the table in ARCHITECTURE.md"
        ));
    }
    for module in layers.keys().filter(|m| !graph.contains_key(*m)) {
        out.push(format!(
            "ARCHITECTURE.md lists {module}, which does not exist"
        ));
    }
    for (from, uses) in graph {
        for (to, file) in uses {
            if !graph.contains_key(to) {
                out.push(format!(
                    "src/{file} uses crate::{to}, which is no module; name the module that owns it"
                ));
            }
            if let (Some(a), Some(b)) = (layers.get(from), layers.get(to))
                && a < b
            {
                out.push(format!(
                    "src/{file} uses {to}: layer {a} may not depend on layer {b}; move what it \
                     needs down, or pass it in from the caller"
                ));
            }
        }
    }
    // Peel off modules that use nothing left; what cannot be peeled is a circle.
    let mut left: BTreeSet<&String> = graph.keys().collect();
    while let Some(leaf) = left
        .iter()
        .copied()
        .find(|m| graph[*m].keys().all(|to| !left.contains(to)))
    {
        left.remove(leaf);
    }
    if !left.is_empty() {
        out.push(format!(
            "these modules depend on each other in a circle, or on one that does: {left:?}"
        ));
    }
    out
}

fn module_of(file: &Path) -> Vec<String> {
    let mut names: Vec<String> = file
        .with_extension("")
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    if names == ["lib"] {
        names.clear();
    }
    assert!(
        names.last().is_none_or(|name| name != "mod"),
        "{}: name the file after its module; `super` is read from the file's name",
        file.display()
    );
    names
}

#[test]
fn modules_follow_the_layers() {
    let src = root().join("src");
    let mut found = Vec::new();
    sources(&src, &mut found);
    let files: Vec<_> = found
        .iter()
        .map(|path| {
            (
                module_of(path.strip_prefix(&src).unwrap()),
                std::fs::read_to_string(path).unwrap(),
            )
        })
        .filter(|(module, _)| *module != ["main"])
        .collect();
    let layers = layers(&std::fs::read_to_string(root().join("ARCHITECTURE.md")).unwrap());
    let found = violations(&layers, &graph(&files));
    assert!(found.is_empty(), "\n{}", found.join("\n"));
}

/// `low` is layer 1 and `high` layer 2; `source` is the body of `low`.
fn judged(source: &str) -> Vec<String> {
    let files = [
        (
            vec![],
            "pub use high::{Shown, Shown as Alias}; pub use crate::high::Full;".to_owned(),
        ),
        (vec!["low".to_owned()], source.to_owned()),
        (vec!["high".to_owned()], "use crate::low::Fact;".to_owned()),
    ];
    violations(
        &layers("| 1 | base | `low` |\n| 2 | entry | `high` |\n"),
        &graph(&files),
    )
}

#[test]
fn every_way_to_write_an_upward_path_is_caught() {
    for source in [
        "use crate::high;",
        "use crate::{std_like, high::{self, Shown}};",
        "use super::high::Shown;",
        "mod inner { use super::super::high::Shown; }",
        "fn f() { crate::high::show() }",
        "fn f(_: &crate::high::Shown) {}",
        "fn f() { println!(\"{}\", crate::high::show()) }",
        "fn f() { println!(\"{}\", super::high::show()) }",
        "macro_rules! m { () => { use crate::{high::Shown}; } }",
        "#[serde(with = \"crate::high::codec\")] struct S;",
        "struct S { #[arg(value_parser = crate::high::parse)] a: u8 }",
        "use crate::Shown;",
        "use crate::Alias;",
        "use crate::Full;",
    ] {
        let found = judged(source);
        assert!(
            found.iter().any(|v| v.contains("may not depend on layer")),
            "{source}: {found:?}"
        );
    }
}

#[test]
fn downward_and_test_only_paths_pass() {
    for source in [
        "pub(crate) fn f() {}",
        "#[cfg(all(test, unix))] use crate::high::Shown;",
        "use std::fmt; use self::inner::X; mod inner { pub struct X; }",
        "#[cfg(test)] mod tests { use crate::high::Shown; }",
        "// crate::high is only named here\nconst A: &str = \"crate::high\";",
        "fn f() { println!(\"crate::high::show\") }",
        "macro_rules! m { () => { pub(crate) fn f() {} } }",
        "#[cfg(test)] enum E { A(crate::high::Shown) }",
        "struct S; impl S { #[cfg(test)] fn f() { crate::high::show() } }",
        "#[doc = \"crate::high\"] #[serde(rename = \"high\")] struct S;",
    ] {
        assert_eq!(judged(source), Vec::<String>::new(), "{source}");
    }
}

#[test]
fn an_item_of_the_crate_root_is_caught() {
    for source in ["fn f() { crate::show() }", "use crate::{self as me};"] {
        let found = judged(source);
        assert!(
            found.iter().any(|v| v.contains("which is no module")),
            "{source}: {found:?}"
        );
    }
}

#[test]
fn a_circle_inside_one_layer_is_caught() {
    let files = [
        (vec![], String::new()),
        (vec!["a".to_owned()], "use crate::b::B;".to_owned()),
        (vec!["b".to_owned()], "use crate::a::A;".to_owned()),
    ];
    let found = violations(&layers("| 1 | base | `a`, `b` |\n"), &graph(&files));
    assert!(found[0].contains("circle"), "{found:?}");
}
