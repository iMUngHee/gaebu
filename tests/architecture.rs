//! The layer table in `ARCHITECTURE.md`, held against the paths `src` really
//! uses: a module may use its own layer and the ones below, and no two
//! top-level modules may depend on each other in a circle.
//!
//! Test code is not judged. Paths assembled by a macro definition are not seen.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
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

    fn use_tree(&mut self, prefix: &[String], tree: &syn::UseTree) {
        let mut path = prefix.to_vec();
        match tree {
            syn::UseTree::Path(p) => {
                path.push(p.ident.to_string());
                self.use_tree(&path, &p.tree);
            }
            syn::UseTree::Name(n) => {
                path.push(n.ident.to_string());
                self.record(&path);
            }
            syn::UseTree::Rename(n) => {
                path.push(n.ident.to_string());
                self.record(&path);
            }
            syn::UseTree::Glob(_) => self.record(&path),
            syn::UseTree::Group(g) => {
                for tree in &g.items {
                    self.use_tree(prefix, tree);
                }
            }
        }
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
    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        self.use_tree(&[], &item.tree);
    }
    /// `pub(crate)` names no dependency.
    fn visit_visibility(&mut self, _: &'ast syn::Visibility) {}
    fn visit_path(&mut self, path: &'ast syn::Path) {
        let names: Vec<_> = path.segments.iter().map(|s| s.ident.to_string()).collect();
        self.record(&names);
        visit::visit_path(self, path);
    }
    fn visit_macro(&mut self, call: &'ast syn::Macro) {
        // Arguments such as those of `json!` are not Rust syntax, so read
        // the paths out of their tokens.
        let text = call.tokens.to_string().replace(' ', "");
        for (at, _) in text.match_indices("crate::") {
            let names: Vec<_> = text[at..]
                .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':'))
                .next()
                .unwrap()
                .split("::")
                .map(str::to_owned)
                .collect();
            self.record(&names);
        }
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
        if let syn::Item::Use(item) = item
            && let syn::UseTree::Path(from) = &item.tree
        {
            let mut names = Paths {
                module: vec![],
                found: BTreeSet::new(),
            };
            names.use_tree(&["crate".to_owned()], &from.tree);
            for name in names.found {
                reexports.insert(name[0].clone(), from.ident.to_string());
            }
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
        (vec![], "pub use high::Shown;".to_owned()),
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
        "use crate::Shown;",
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
    ] {
        assert_eq!(judged(source), Vec::<String>::new(), "{source}");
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
