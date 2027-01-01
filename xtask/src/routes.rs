//! Route aliases: every qb route alias paseka's code falls back to (the list of
//! `paseka_contracts::routes`), the install template `deploy/paseka.toml.in` and the example
//! `docs/paseka.example.toml` name is a route of the gateway template `deploy/qb/gateway.toml.in`,
//! and product code names an alias of either only through that list.

use std::path::Path;

use toml::de::{DeTable, DeValue};

use crate::util::{self, Errors, Res};

const GATEWAY: &str = "deploy/qb/gateway.toml.in";
const LIST: &str = "crates/contracts/src/routes.rs";
const CONFIGS: [&str; 2] = ["deploy/paseka.toml.in", "docs/paseka.example.toml"];
const GENERATED: &str = "crates/contracts/src/generated/";

/// Product code whose literal equals an alias but names no route: (file, line text, why).
const NOT_ROUTES: &[(&str, &str, &str)] = &[
    (
        "crates/engine/src/tools/session_search.rs",
        r#"json_str(if full { "full" } else { "compact" })"#,
        "the detail level of a search result",
    ),
    (
        "crates/api/src/topics.rs",
        r#"const MAIN: &str = "main";"#,
        "a topic of a person's attributes",
    ),
];

pub fn run(root: &Path) -> Res {
    let gateway = gateway_aliases(&util::read(&root.join(GATEWAY)).map_err(|e| vec![e])?)
        .map_err(|e| vec![format!("{GATEWAY}: {e}")])?;
    let mut errors = Errors::new();
    let list = list_aliases(&util::read(&root.join(LIST)).map_err(|e| vec![e])?);
    if list.is_empty() {
        errors.push(format!(
            "{LIST}: no `pub const NAME: &str = \"alias\";` line"
        ));
    }
    let mut named = Vec::new();
    for (line, alias) in list {
        undefined(&mut errors, &gateway, LIST, line, &alias);
        named.push(alias);
    }
    for config in CONFIGS {
        match util::read(&root.join(config)) {
            Ok(text) => match config_aliases(&text) {
                Ok(found) => {
                    for (line, alias) in found {
                        undefined(&mut errors, &gateway, config, line, &alias);
                    }
                }
                Err(e) => errors.push(format!("{config}: {e}")),
            },
            Err(e) => errors.push(e),
        }
    }
    for alias in &gateway {
        if !named.contains(alias) {
            named.push(alias.clone());
        }
    }
    let listing = util::git_files(root, Some("crates")).map_err(|e| vec![e])?;
    for rel in listing.iter().filter(|rel| scanned(rel)) {
        match util::read(&root.join(rel)) {
            Ok(text) => {
                for (line, alias) in literals(rel, &text, &named) {
                    errors.push(format!(
                        "{rel}:{line}: the route alias literal \"{alias}\"; name it through \
                         paseka_contracts::routes"
                    ));
                }
            }
            Err(e) => errors.push(e),
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn undefined(errors: &mut Errors, gateway: &[String], file: &str, line: usize, alias: &str) {
    if !gateway.iter().any(|g| g == alias) {
        errors.push(format!(
            "{file}:{line}: route alias `{alias}` is not a route of {GATEWAY} (it defines {})",
            gateway.join(", ")
        ));
    }
}

/// The `alias` of each `[[routes]]` item of a gateway config.
fn gateway_aliases(text: &str) -> Result<Vec<String>, String> {
    let doc: toml::Table = text.parse().map_err(|e| format!("invalid TOML: {e}"))?;
    let routes = doc
        .get("routes")
        .and_then(toml::Value::as_array)
        .ok_or("no [[routes]]")?;
    routes
        .iter()
        .map(|route| {
            route
                .get("alias")
                .and_then(toml::Value::as_str)
                .map(str::to_owned)
                .ok_or_else(|| "a [[routes]] item without a string alias".to_owned())
        })
        .collect()
}

/// The 1-based line and value of each `pub const NAME: &str = "alias";` of the list.
fn list_aliases(text: &str) -> Vec<(usize, String)> {
    text.lines()
        .enumerate()
        .filter_map(|(i, line)| {
            let value = line
                .trim()
                .strip_prefix("pub const ")?
                .split_once(": &str = ")?
                .1;
            let alias = value.strip_prefix('"')?.strip_suffix("\";")?;
            Some((i + 1, alias.to_owned()))
        })
        .collect()
}

/// The 1-based line and alias of each route a paseka config names, in line order: a string value
/// of a key `route` or `*_route`, and a table `engine.routes.<alias>` or `api.routes.<alias>`, in
/// any TOML form. A `#full ` line of the install template counts; comments do not.
fn config_aliases(text: &str) -> Result<Vec<(usize, String)>, String> {
    let mut full = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        full.push_str(line.strip_prefix("#full ").unwrap_or(line));
    }
    let doc = DeTable::parse(&full).map_err(|e| format!("invalid TOML: {e}"))?;
    let mut found = Vec::new();
    table_aliases(doc.get_ref(), &mut Vec::new(), &mut found);
    found.sort();
    Ok(found
        .into_iter()
        .map(|(at, alias)| (full[..at].matches('\n').count() + 1, alias))
        .collect())
}

/// Adds the byte offset and alias of each route that `table`, at the keys `path`, names.
fn table_aliases<'a>(
    table: &'a DeTable<'_>,
    path: &mut Vec<&'a str>,
    found: &mut Vec<(usize, String)>,
) {
    let routes = matches!(path.as_slice(), ["engine" | "api", "routes"]);
    for (key, value) in table {
        let name: &str = key.get_ref();
        let named = match value.get_ref() {
            DeValue::Table(_) if routes => Some(name),
            DeValue::String(alias) if name == "route" || name.ends_with("_route") => Some(&**alias),
            _ => None,
        };
        if let Some(alias) = named {
            found.push((key.span().start, alias.to_owned()));
        }
        path.push(name);
        value_aliases(value.get_ref(), path, found);
        path.pop();
    }
}

/// [`table_aliases`] of each table in `value`, itself or in an array.
fn value_aliases<'a>(
    value: &'a DeValue<'_>,
    path: &mut Vec<&'a str>,
    found: &mut Vec<(usize, String)>,
) {
    match value {
        DeValue::Table(table) => table_aliases(table, path, found),
        DeValue::Array(items) => {
            for item in items {
                value_aliases(item.get_ref(), path, found);
            }
        }
        _ => {}
    }
}

fn scanned(rel: &str) -> bool {
    rel.starts_with("crates/")
        && rel.contains("/src/")
        && rel.ends_with(".rs")
        && rel != LIST
        && !rel.starts_with(GENERATED)
}

/// The 1-based line and alias of each string literal of `aliases` in the product code of `text`,
/// the file `rel`: the lines outside each item under a `#[cfg(test)]` at the start of a line,
/// outside comments and [`NOT_ROUTES`].
fn literals(rel: &str, text: &str, aliases: &[String]) -> Vec<(usize, String)> {
    let mut found = Vec::new();
    let mut in_test = false;
    for (i, line) in text.lines().enumerate() {
        if in_test || line.starts_with("#[cfg(test)]") {
            in_test = test_item_goes_on(line);
            continue;
        }
        if line.trim_start().starts_with("//")
            || NOT_ROUTES
                .iter()
                .any(|(file, fragment, _)| *file == rel && line.contains(fragment))
        {
            continue;
        }
        for alias in aliases {
            if line.contains(&format!("\"{alias}\"")) {
                found.push((i + 1, alias.clone()));
            }
        }
    }
    found
}

/// Whether the item under a column-0 `#[cfg(test)]` goes on past `line`, one of its lines (the
/// attribute's line first). Formatted code ends a top-level item on a line that starts at column
/// 0 and ends with `;` or `}`: `mod x;`, the `};` of a `use a::{..}` or the brace closing a block.
fn test_item_goes_on(line: &str) -> bool {
    let line = line
        .strip_prefix("#[cfg(test)]")
        .map_or(line, str::trim_start)
        .trim_end();
    line.is_empty()
        || line.starts_with(char::is_whitespace)
        || line.starts_with("//")
        || !line.ends_with([';', '}'])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aliases(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn a_gateway_config_gives_its_route_aliases_in_order() {
        let text = "socket = \"@RUNTIME_DIR@/g.sock\"\n\n[[logins]]\nname = \"l\"\n\n\
                    [[routes]]\nalias = \"main\"\nrole = \"r\"\ndifficulty = 1\n\n\
                    [[routes]]\nalias = \"cheap\"\nrole = \"r\"\ndifficulty = 0\n";
        assert_eq!(gateway_aliases(text), Ok(aliases(&["main", "cheap"])));
        assert_eq!(
            gateway_aliases("socket = \"s\"\n"),
            Err("no [[routes]]".to_owned())
        );
        assert!(gateway_aliases("[[routes]]\nrole = \"r\"\n").is_err());
    }

    #[test]
    fn the_list_gives_each_string_constant() {
        let text = "//! doc\n/// The main.\npub const MAIN: &str = \"main\";\n\
                    pub const ALL: [&str; 1] = [MAIN];\npub const CHEAP: &str = \"cheap\";\n";
        assert_eq!(
            list_aliases(text),
            [(3, "main".to_owned()), (5, "cheap".to_owned())]
        );
    }

    #[test]
    fn a_config_names_routes_by_route_keys_and_route_tables() {
        let text = "[engine]\ndefault_route = \"main\"\nroute_count = 3\n\
                    [engine.compression]\nroute = \"compact\"\n\
                    #full [night]\n#full route = \"small\"\n\
                    # route = \"commented\"\n#[api.routes.commented]\n\
                    [engine.routes.big]\ncontext_length = 1\n[api.routes.\"quoted\"]\n\
                    [feedback]\nbug_route = \"bugs\"\n\
                    #fullroute = \"glued\"\n#full\n";
        assert_eq!(
            config_aliases(text),
            Ok(vec![
                (2, "main".to_owned()),
                (5, "compact".to_owned()),
                (7, "small".to_owned()),
                (10, "big".to_owned()),
                (12, "quoted".to_owned()),
                (14, "bugs".to_owned()),
            ])
        );
        assert!(config_aliases("route = \n").is_err());
    }

    #[test]
    fn a_route_beside_a_comment_or_under_a_dotted_key_is_found() {
        let text = "engine.default_route = \"dotted\"\nengine.routes.big.context_length = 1\n\
                    api = { routes = { inline = {} }, day_route = 'literal' }\n\
                    [night] # note\nroute = \"noted\" # note\n\
                    [api2.routes.other]\nx = 1\n[[steps]] # note\nroute = \"step\"\n";
        assert_eq!(
            config_aliases(text),
            Ok(vec![
                (1, "dotted".to_owned()),
                (2, "big".to_owned()),
                (3, "inline".to_owned()),
                (3, "literal".to_owned()),
                (5, "noted".to_owned()),
                (9, "step".to_owned()),
            ])
        );
    }

    #[test]
    fn a_literal_alias_in_product_code_is_found_outside_comments_tests_and_the_allowlist() {
        let known = aliases(&["main", "small"]);
        let text = "const A: &str = \"small\";\n// \"main\" in a comment\n\
                    let b = \"mainly\";\nlet c = (\"main\", \"small\");\n\
                    #[cfg(test)]\nmod tests { const D: &str = \"main\"; }\n";
        assert_eq!(
            literals("crates/x/src/a.rs", text, &known),
            [
                (1, "small".to_owned()),
                (4, "main".to_owned()),
                (4, "small".to_owned()),
            ]
        );
        let (file, fragment, _) = NOT_ROUTES[0];
        let compact = aliases(&["compact"]);
        assert!(literals(file, fragment, &compact).is_empty());
        assert_eq!(literals("crates/x/src/b.rs", fragment, &compact).len(), 1);
    }

    #[test]
    fn a_literal_after_a_test_item_is_found_and_none_inside_one() {
        let known = aliases(&["main"]);
        let text = "#[cfg(test)] mod scratch;\nconst A: &str = \"main\";\n\
                    #[cfg(test)]\nmod fake;\nconst B: &str = \"main\";\n\
                    #[cfg(test)]\n#[allow(dead_code)]\nfn helper() {\n    let c = \"main\";\n\
                    }\nconst D: &str = \"main\";\n\
                    #[cfg(test)]\nuse a::{\n    b,\n};\nconst E: &str = \"main\";\n\
                    #[cfg(test)]\nmod tests {\n    const F: &str = \"main\";\n}\n";
        assert_eq!(
            literals("crates/x/src/lib.rs", text, &known),
            [
                (2, "main".to_owned()),
                (5, "main".to_owned()),
                (11, "main".to_owned()),
                (16, "main".to_owned()),
            ]
        );
    }
}
