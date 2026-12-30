//! Breaking changes of an `OpenAPI` document's operations: their parameters, request bodies and
//! responses, by the rules of [`super::breaking`]. The component schemas are compared by name with
//! the other definitions, so a `$ref` to one is judged by its text here.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use super::{annotation, breaking, keys};

/// The keys of a path item that are operations.
const METHODS: [&str; 8] = [
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];

/// The entries of the object `v`; none of another value.
fn entries(v: &Value) -> impl Iterator<Item = (&String, &Value)> {
    v.as_object().into_iter().flat_map(Map::iter)
}

/// `v`, or what its `$ref` into `doc` leads to, a `$ref` there followed too (at most 8); the last
/// one found when a ref names nothing.
fn resolved<'a>(doc: &'a Value, mut v: &'a Value) -> &'a Value {
    for _ in 0..8 {
        match resolved_once(doc, v) {
            Some(target) => v = target,
            None => break,
        }
    }
    v
}

/// What the `$ref` of `v` names in `doc`.
fn resolved_once<'a>(doc: &'a Value, v: &Value) -> Option<&'a Value> {
    doc.pointer(v["$ref"].as_str()?.strip_prefix('#')?)
}

/// The path item `item` with what its `$ref` leads to, a `$ref` there followed too (at most 8). A
/// key beside a `$ref` wins, the parameters of both sides count, and a `$ref` that names nothing
/// in `doc` stays.
fn path_item(doc: &Value, item: &Value) -> Value {
    let mut whole = item.clone();
    for _ in 0..8 {
        let target = resolved_once(doc, &whole).and_then(Value::as_object);
        let (Some(target), Some(own)) = (target.cloned(), whole.as_object_mut()) else {
            break;
        };
        own.remove("$ref");
        for (k, v) in target {
            match (own.get_mut(&k), v) {
                (None, v) => {
                    own.insert(k, v);
                }
                // The later of two equal parameters counts, so those of the target go first.
                (Some(Value::Array(own)), Value::Array(mut all)) if k == "parameters" => {
                    all.append(own);
                    *own = all;
                }
                _ => {}
            }
        }
    }
    whole
}

/// The breaking changes of the operations of `old`, compared with `new`.
pub fn operations(old: &Value, new: &Value, out: &mut Vec<String>) {
    if old["servers"] != new["servers"] {
        out.push("`servers` changed".to_owned());
    }
    let schemes = |doc: &Value| doc["components"]["securitySchemes"].clone();
    for (name, o) in entries(&schemes(old)) {
        let at = format!("security scheme `{name}`");
        match schemes(new).get(name) {
            None => out.push(format!("{at}: removed")),
            Some(n) => valued(&at, resolved(old, o), resolved(new, n), out),
        }
    }
    for (path, item) in entries(&old["paths"]) {
        let item = &path_item(old, item);
        let new_item = &path_item(new, &new["paths"][path]);
        for k in keys(item, new_item) {
            let judged = k == "parameters" || METHODS.contains(&k);
            if !judged && !annotation(k) && item[k] != new_item[k] {
                out.push(format!("{path}: `{k}` changed"));
            }
        }
        for (method, op) in entries(item).filter(|(k, _)| METHODS.contains(&k.as_str())) {
            let at = format!("{method} {path}");
            let Some(new_op) = new_item.get(method) else {
                out.push(format!("{at}: operation removed"));
                continue;
            };
            parameters(
                &at,
                &parameters_of(old, item, op),
                &parameters_of(new, new_item, new_op),
                out,
            );
            let body = |doc, op: &'_ Value| op.get("requestBody").map(|b| resolved(doc, b).clone());
            request_body(&at, body(old, op).as_ref(), body(new, new_op).as_ref(), out);
            // An operation without its own `security` has the document's; none is an empty one.
            let security = |doc: &Value, op: &Value| {
                let own = op.get("security").or_else(|| doc.get("security"));
                own.cloned().unwrap_or_else(|| Value::Array(Vec::new()))
            };
            if security(old, op) != security(new, new_op) {
                out.push(format!("{at}: `security` changed"));
            }
            for k in keys(op, new_op) {
                let judged = matches!(k, "parameters" | "requestBody" | "responses" | "security");
                let named = matches!(k, "operationId" | "tags") || annotation(k);
                if !judged && !named && op[k] != new_op[k] {
                    out.push(format!("{at}: `{k}` changed"));
                }
            }
            for (status, answer) in entries(&op["responses"]) {
                let at = format!("{at} {status}");
                match new_op["responses"].get(status) {
                    None => out.push(format!("{at}: response removed")),
                    Some(n) => response(
                        &at,
                        (old, resolved(old, answer)),
                        (new, resolved(new, n)),
                        out,
                    ),
                }
            }
        }
    }
}

/// The place of a parameter whose `$ref` names nothing in the document.
const UNRESOLVED: &str = "unresolved";

/// The parameters of the operation `op` by place and name, those of its path item `item` included
/// unless the operation has its own.
fn parameters_of<'a>(
    doc: &'a Value,
    item: &'a Value,
    op: &'a Value,
) -> BTreeMap<(&'a str, &'a str), &'a Value> {
    [item, op]
        .into_iter()
        .filter_map(|v| v["parameters"].as_array())
        .flatten()
        .map(|p| resolved(doc, p))
        .filter_map(|p| {
            let key = match p["$ref"].as_str() {
                Some(name) => (UNRESOLVED, name),
                None => (p["in"].as_str()?, p["name"].as_str()?),
            };
            Some((key, p))
        })
        .collect()
}

fn parameters(
    at: &str,
    old: &BTreeMap<(&str, &str), &Value>,
    new: &BTreeMap<(&str, &str), &Value>,
    out: &mut Vec<String>,
) {
    for (key @ (place, name), o) in old {
        let at = format!("{at} {place} parameter `{name}`");
        match new.get(key) {
            None => out.push(format!("{at}: removed")),
            Some(n) => valued(&at, o, n, out),
        }
    }
    for (key @ (place, name), n) in new {
        if old.contains_key(key) {
            continue;
        }
        if *place == UNRESOLVED {
            out.push(format!("{at}: {place} parameter `{name}` added"));
        } else if required(n) {
            out.push(format!("{at}: required {place} parameter `{name}` added"));
        }
    }
}

fn required(v: &Value) -> bool {
    v["required"].as_bool().unwrap_or(false)
}

/// A parameter, a header or a request body: `required`, its `schema` or `content`, and any other
/// key that is not an annotation.
fn valued(at: &str, old: &Value, new: &Value, out: &mut Vec<String>) {
    if required(new) && !required(old) {
        out.push(format!("{at}: became required"));
    }
    for k in keys(old, new) {
        let (ov, nv) = (&old[k], &new[k]);
        match k {
            "required" => {}
            "schema" => breaking(at, ov, nv, out),
            "content" => content(at, ov, nv, out),
            _ if ov != nv && !annotation(k) => out.push(format!("{at}: `{k}` changed")),
            _ => {}
        }
    }
}

fn request_body(at: &str, old: Option<&Value>, new: Option<&Value>, out: &mut Vec<String>) {
    let at = format!("{at} request body");
    match (old, new) {
        (Some(o), Some(n)) => valued(&at, o, n, out),
        (Some(_), None) => out.push(format!("{at}: removed")),
        (None, Some(n)) if required(n) => out.push(format!("{at}: required one added")),
        (None, _) => {}
    }
}

/// The media types of a body: one removed, and the changes of the schema and other keys of one
/// that stays.
fn content(at: &str, old: &Value, new: &Value, out: &mut Vec<String>) {
    for (media, o) in entries(old) {
        let at = format!("{at} {media}");
        match new.get(media) {
            None => out.push(format!("{at}: media type removed")),
            Some(n) => valued(&at, o, n, out),
        }
    }
}

/// A response, each side with its document: its bodies, its headers and any other key that is not
/// an annotation.
fn response(
    at: &str,
    (old_doc, old): (&Value, &Value),
    (new_doc, new): (&Value, &Value),
    out: &mut Vec<String>,
) {
    content(at, &old["content"], &new["content"], out);
    for (name, o) in entries(&old["headers"]) {
        let at = format!("{at} header `{name}`");
        match new["headers"].get(name) {
            None => out.push(format!("{at}: removed")),
            Some(n) => valued(&at, resolved(old_doc, o), resolved(new_doc, n), out),
        }
    }
    for k in keys(old, new) {
        if !matches!(k, "content" | "headers") && old[k] != new[k] && !annotation(k) {
            out.push(format!("{at}: `{k}` changed"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A document with one operation, `post /v1/turn`.
    fn doc() -> Value {
        json!({
            "paths": {"/v1/turn": {
                "parameters": [{"name": "tenant", "in": "header", "schema": {"type": "string"}}],
                "post": {
                    "operationId": "turn",
                    "parameters": [
                        {"name": "limit", "in": "query", "required": false,
                         "schema": {"type": "integer", "maximum": 100}},
                        {"$ref": "#/components/parameters/Page"}
                    ],
                    "requestBody": {"required": false, "content": {"application/json": {"schema": {
                        "type": "object", "properties": {"q": {"type": "string"}}}}}},
                    "responses": {
                        "200": {
                            "description": "ok",
                            "headers": {"ETag": {"schema": {"type": "string"}}},
                            "content": {"application/json": {"schema": {"type": "object",
                                "properties": {"a": {"type": "array", "maxItems": 100}}}}}
                        },
                        "default": {"$ref": "#/components/responses/Error"}
                    }
                }
            }},
            "components": {
                "parameters": {"Page": {"name": "page", "in": "query", "schema": {"type": "string"}}},
                "responses": {"Error": {"description": "error", "content": {"application/json": {
                    "schema": {"$ref": "#/components/schemas/Error"}}}}}
            }
        })
    }

    /// What [`operations`] says of [`doc`] with the value at each `pointer` set, or removed when
    /// it is null.
    fn changed(edits: &[(&str, Value)]) -> Vec<String> {
        let (old, mut new) = (doc(), doc());
        for (pointer, value) in edits {
            let (parent, key) = pointer.rsplit_once('/').unwrap();
            let parent = new.pointer_mut(parent).unwrap();
            match parent {
                Value::Array(items) => items.push(value.clone()),
                Value::Object(map) if value.is_null() => {
                    map.remove(key).unwrap();
                }
                other => other[key] = value.clone(),
            }
        }
        let mut out = Vec::new();
        operations(&old, &new, &mut out);
        out
    }

    const POST: &str = "/paths/~1v1~1turn/post";

    #[test]
    fn a_change_that_breaks_a_client_is_named() {
        let at = |rest: &str| format!("{POST}/{rest}");
        let text = || json!({"type": "string"});
        for (pointer, value, want) in [
            (POST.to_owned(), Value::Null, "operation removed"),
            // Parameters.
            (
                at("parameters"),
                json!([{"$ref": "#/components/parameters/Page"}]),
                "query parameter `limit`: removed",
            ),
            (
                "/paths/~1v1~1turn/parameters".to_owned(),
                Value::Null,
                "header parameter `tenant`: removed",
            ),
            (
                at("parameters/-"),
                json!({"name": "new", "in": "query", "required": true}),
                "required query parameter `new` added",
            ),
            (
                "/components/parameters/Page/required".to_owned(),
                json!(true),
                "query parameter `page`: became required",
            ),
            (
                "/components/parameters/Page/schema/type".to_owned(),
                json!("integer"),
                "query parameter `page`: `type` changed",
            ),
            (
                "/components/parameters/Page/style".to_owned(),
                json!("pipeDelimited"),
                "query parameter `page`: `style` changed",
            ),
            // The request body.
            (at("requestBody"), Value::Null, "request body: removed"),
            (
                at("requestBody/required"),
                json!(true),
                "request body: became required",
            ),
            (
                at("requestBody/content"),
                json!({"text/plain": {}}),
                "request body application/json: media type removed",
            ),
            (
                at("requestBody/content/application~1json/schema/required"),
                json!(["q"]),
                "request body application/json: `q` became required",
            ),
            (
                at("requestBody/content/application~1json/schema/properties/q/maxLength"),
                json!(5),
                "request body application/json.q: `maxLength` changed",
            ),
            (at("security"), json!([{"key": []}]), "`security` changed"),
            // Responses.
            (at("responses/200"), Value::Null, "200: response removed"),
            (
                at("responses/200/content"),
                Value::Null,
                "200 application/json: media type removed",
            ),
            (
                at("responses/200/content/application~1json/schema/properties"),
                json!({}),
                "200 application/json.a: property removed",
            ),
            (
                at("responses/200/content/application~1json/schema/properties/a/maxItems"),
                json!(1),
                "200 application/json.a: `maxItems` changed",
            ),
            (
                at("responses/200/headers"),
                Value::Null,
                "200 header `ETag`: removed",
            ),
            (
                at("responses/200/headers/ETag/schema/type"),
                json!("integer"),
                "200 header `ETag`: `type` changed",
            ),
            (
                "/components/responses/Error/content/application~1json/schema".to_owned(),
                text(),
                "default application/json: `$ref` changed; default application/json: `type` changed",
            ),
        ] {
            let want: Vec<String> = want
                .split("; ")
                .map(|w| {
                    let sep = if ["operation", "required", "`"]
                        .iter()
                        .any(|p| w.starts_with(p))
                    {
                        ":"
                    } else {
                        ""
                    };
                    format!("post /v1/turn{sep} {w}")
                })
                .collect();
            assert_eq!(changed(&[(&pointer, value)]), want, "{pointer}");
        }
    }

    #[test]
    fn an_addition_or_a_new_text_breaks_nobody() {
        let at = |rest: &str| format!("{POST}/{rest}");
        for (pointer, value) in [
            (
                "/paths/~1v1~1more".to_owned(),
                json!({"get": {"responses": {}}}),
            ),
            ("/paths/~1v1~1turn/get".to_owned(), json!({"responses": {}})),
            (at("summary"), json!("other words")),
            (at("parameters/-"), json!({"name": "new", "in": "query"})),
            (at("requestBody/description"), json!("other words")),
            (at("requestBody/content/text~1plain"), json!({})),
            (
                at("requestBody/content/application~1json/schema/properties/r"),
                json!({"type": "string"}),
            ),
            (at("responses/429"), json!({"description": "slow down"})),
            (at("responses/200/description"), json!("other words")),
            (
                at("responses/200/headers/Age"),
                json!({"schema": {"type": "integer"}}),
            ),
        ] {
            assert_eq!(
                changed(&[(&pointer, value)]),
                Vec::<String>::new(),
                "{pointer}"
            );
        }
        // Said in place instead of by a component, the parameter is the same one.
        let page = json!({"name": "page", "in": "query", "schema": {"type": "string"}});
        let limit = doc()["paths"]["/v1/turn"]["post"]["parameters"][0].clone();
        assert_eq!(
            changed(&[(&at("parameters"), json!([page, limit]))]),
            Vec::<String>::new()
        );
    }

    #[test]
    fn refs_to_a_path_item_and_from_one_component_to_another_are_followed() {
        let old = json!({
            "paths": {"/a": {"$ref": "#/components/pathItems/A", "put": {"responses": {}}}},
            "components": {
                "pathItems": {"A": {"get": {"responses": {"200": {"$ref": "#/components/responses/B"}}}}},
                "responses": {"B": {"$ref": "#/components/responses/C"},
                              "C": {"content": {"text/plain": {}}}}
            }
        });
        let said = |edit: &dyn Fn(&mut Value)| {
            let mut new = old.clone();
            edit(&mut new);
            let mut out = Vec::new();
            operations(&old, &new, &mut out);
            out
        };
        assert_eq!(said(&|_| {}), Vec::<String>::new());
        assert_eq!(
            said(&|d| d["paths"] = json!({})),
            ["put /a: operation removed", "get /a: operation removed"]
        );
        // One beside the `$ref`.
        assert_eq!(
            said(&|d| d["paths"]["/a"] = json!({"$ref": "#/components/pathItems/A"})),
            ["put /a: operation removed"]
        );
        assert_eq!(
            said(&|d| d["components"]["responses"]["C"] = json!({})),
            ["get /a 200 text/plain: media type removed"]
        );
        // A ref to itself ends.
        let own = json!({"$ref": "#"});
        assert_eq!(resolved(&own, &own), &own);
        path_item(&own, &own);
    }

    #[test]
    fn all_that_a_path_item_says_is_judged() {
        let tenant =
            |required: bool| json!([{"name": "tenant", "in": "header", "required": required}]);
        let old = json!({
            "paths": {
                "/a": {"$ref": "#/components/pathItems/A",
                       "parameters": [{"name": "x", "in": "query"}]},
                "/b": {"$ref": "other.json#/b"},
                "/c": {"servers": [{"url": "/v1"}]},
                "/d": {"get": {"parameters": [{"$ref": "common.json#/T"}]}}
            },
            "components": {"securitySchemes": {"key": {"type": "apiKey", "in": "header", "name": "A"}},
                           "pathItems": {
                "A": {"$ref": "#/components/pathItems/B", "get": {}, "parameters": tenant(false)},
                "B": {"put": {}}
            }}
        });
        for (pointer, value, want) in [
            ("/components/pathItems/A/parameters", tenant(false), vec![]),
            (
                "/components/pathItems/A/parameters",
                tenant(true),
                vec![
                    "get /a header parameter `tenant`: became required",
                    "put /a header parameter `tenant`: became required",
                ],
            ),
            (
                "/components/pathItems/A/get",
                Value::Null,
                vec!["get /a: operation removed"],
            ),
            (
                "/components/pathItems/B/put",
                Value::Null,
                vec!["put /a: operation removed"],
            ),
            ("/paths/~1b", Value::Null, vec!["/b: `$ref` changed"]),
            (
                "/paths/~1c/servers",
                Value::Null,
                vec!["/c: `servers` changed"],
            ),
            (
                "/security",
                json!([{"key": []}]),
                vec![
                    "get /a: `security` changed",
                    "put /a: `security` changed",
                    "get /d: `security` changed",
                ],
            ),
            ("/security", json!([]), vec![]),
            (
                "/servers",
                json!([{"url": "/v2"}]),
                vec!["`servers` changed"],
            ),
            (
                "/components/securitySchemes/key/name",
                json!("B"),
                vec!["security scheme `key`: `name` changed"],
            ),
            (
                "/components/securitySchemes/key",
                Value::Null,
                vec!["security scheme `key`: removed"],
            ),
            (
                "/components/securitySchemes/key/description",
                json!("other words"),
                vec![],
            ),
            (
                "/paths/~1d/get/parameters",
                json!([]),
                vec!["get /d unresolved parameter `common.json#/T`: removed"],
            ),
            (
                "/paths/~1d/get/parameters",
                json!([{"$ref": "common.json#/T"}, {"$ref": "common.json#/U"}]),
                vec!["get /d: unresolved parameter `common.json#/U` added"],
            ),
        ] {
            let mut new = old.clone();
            let (parent, key) = pointer.rsplit_once('/').unwrap();
            let key = key.replace("~1", "/");
            let parent = new.pointer_mut(parent).unwrap().as_object_mut().unwrap();
            if value.is_null() {
                parent.remove(&key).unwrap();
            } else {
                parent.insert(key, value);
            }
            let mut out = Vec::new();
            operations(&old, &new, &mut out);
            assert_eq!(out, want, "{pointer}");
        }
    }

    #[test]
    fn a_body_added_to_an_operation_breaks_only_when_it_is_required() {
        let bare = json!({"paths": {"/a": {"post": {"responses": {}}}}});
        for (required, want) in [
            (false, vec![]),
            (true, vec!["post /a request body: required one added"]),
        ] {
            let mut new = bare.clone();
            new["paths"]["/a"]["post"]["requestBody"] =
                json!({"required": required, "content": {}});
            let mut out = Vec::new();
            operations(&bare, &new, &mut out);
            assert_eq!(out, want);
        }
    }
}
