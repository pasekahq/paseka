//! The tools of ADR-0126 section 11.2 over the store: catalogue, meals with their checks and
//! revisions, dishes, days and periods against the dated targets, waiting questions and the
//! closing of a day.

use std::collections::{BTreeMap, BTreeSet};

use paseka_contracts::generated::c12::{EventOut, RefusalCode};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::values::{self, SEVEN, Target, Total, Values};
use crate::{layer, time, weight};

/// A refusal: its C12 code and one line for the reader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fail {
    /// The code.
    pub code: RefusalCode,
    /// The reason.
    pub message: String,
}

/// An `invalid` refusal.
pub fn invalid(message: impl Into<String>) -> Fail {
    Fail {
        code: RefusalCode::Invalid,
        message: message.into(),
    }
}

/// An `internal` refusal.
pub fn internal(message: impl Into<String>) -> Fail {
    Fail {
        code: RefusalCode::Internal,
        message: message.into(),
    }
}

fn not_found(message: impl Into<String>) -> Fail {
    Fail {
        code: RefusalCode::NotFound,
        message: message.into(),
    }
}

impl From<rusqlite::Error> for Fail {
    fn from(e: rusqlite::Error) -> Self {
        internal(format!("store: {e}"))
    }
}

/// A call of a host's tool with its arguments, answered by its result or its refusal.
pub type Calls<'a> = dyn FnMut(&str, Value) -> Result<Value, Fail> + 'a;

/// What a tool answers: its result and the events of its change.
#[derive(Debug, Clone, PartialEq)]
pub struct Done {
    /// The result.
    pub result: Value,
    /// The events to emit.
    pub events: Vec<EventOut>,
}

impl Done {
    fn only(result: Value) -> Self {
        Self {
            result,
            events: Vec::new(),
        }
    }
}

/// The request's clock, day and settings as a tool sees them.
#[derive(Debug, Clone, PartialEq)]
pub struct Ctx {
    /// The host's time, Unix seconds.
    pub now: i64,
    /// The owner's UTC offset at `now`, seconds.
    pub offset: i64,
    /// The day boundary, seconds after midnight.
    pub day_start: i64,
    /// The logical day of `now`.
    pub day: String,
    /// The owner's current settings, key to text.
    pub settings: Map<String, Value>,
    /// The history of the dated settings as `(key, valid_from, value)`.
    pub dated: Vec<(String, String, String)>,
    /// The event a host delivery carries: `(id, name, day)`.
    pub event: Option<(String, String, Option<String>)>,
    /// Whether the owner's language is Russian (else English): the language of the questions
    /// the program opens itself.
    pub ru: bool,
}

fn parse<T: DeserializeOwned>(args: &Map<String, Value>) -> Result<T, Fail> {
    serde_json::from_value(Value::Object(args.clone()))
        .map_err(|e| invalid(format!("arguments: {e}")))
}

fn json_text(value: &impl serde::Serialize) -> Result<String, Fail> {
    serde_json::to_string(value).map_err(|e| internal(format!("encode: {e}")))
}

fn event(name: &str, day: &str, payload: Value) -> EventOut {
    EventOut {
        name: name.to_owned(),
        day: Some(day.to_owned()),
        payload: match payload {
            Value::Object(map) => map,
            _ => Map::new(),
        },
    }
}

/// Runs `tool` with `args`; `host` calls the host's tools, none in a run that may not call.
///
/// # Errors
/// The tool's refusal: unknown tool, invalid arguments, a failed check, a missing record, a
/// refusal of a host's tool.
pub fn call(
    conn: &mut Connection,
    ctx: &Ctx,
    host: Option<&mut Calls<'_>>,
    tool: &str,
    args: &Map<String, Value>,
) -> Result<Done, Fail> {
    match tool {
        "nutrition_find" => find(conn, &parse(args)?).map(Done::only),
        "nutrition_lookup_barcode" => lookup_barcode(conn, &parse(args)?).map(Done::only),
        "nutrition_product_upsert" => product_upsert(conn, ctx, &parse(args)?).map(Done::only),
        "nutrition_log" => log(conn, ctx, &parse(args)?),
        "nutrition_correct" => correct(conn, ctx, &parse(args)?),
        "nutrition_dish" => dish(conn, ctx, &parse(args)?).map(Done::only),
        "nutrition_day" => {
            let args: DayArgs = parse(args)?;
            let day = args.day.unwrap_or_else(|| ctx.day.clone());
            let Some(days) = time::parse_date(&day) else {
                return Err(invalid("day must be YYYY-MM-DD"));
            };
            let mut view = day_view(conn, ctx, &day)?;
            if let Some(w) = host.map(|h| weight::of_day(h, days)).transpose()?.flatten() {
                view["weight"] = w;
            }
            Ok(Done::only(view))
        }
        "nutrition_goals" => {
            let args: DayArgs = parse(args)?;
            let day = args.day.unwrap_or_else(|| ctx.day.clone());
            if time::parse_date(&day).is_none() {
                return Err(invalid("day must be YYYY-MM-DD"));
            }
            goals_view(conn, ctx, &day).map(Done::only)
        }
        "nutrition_period" => period(conn, ctx, &parse(args)?).map(Done::only),
        "nutrition_waiting" => waiting(conn, ctx, &parse(args)?),
        "nutrition_close_day" => close_day(conn, ctx).map(Done::only),
        "nutrition_replay" => replay(conn, &parse(args)?),
        other => Err(Fail {
            code: RefusalCode::UnknownTool,
            message: format!("no tool {other}"),
        }),
    }
}

// ---------------------------------------------------------------------------------------------
// Catalogue

/// One version of a product.
#[derive(Debug, Clone, PartialEq)]
pub struct Product {
    /// The row id of this version.
    pub id: i64,
    /// The stable key across versions.
    pub key: String,
    /// The version, from 1.
    pub version: i64,
    /// The name.
    pub name: String,
    /// Lower-case aliases.
    pub aliases: Vec<String>,
    /// The brand.
    pub brand: Option<String>,
    /// The barcode.
    pub barcode: Option<String>,
    /// `g` or `ml`.
    pub unit: String,
    /// Grams (or ml) of one piece.
    pub piece_g: Option<f64>,
    /// The default portion in grams (or ml).
    pub portion: Option<f64>,
    /// Values per 100 g (or ml).
    pub per_100: Values,
    /// The source of each value.
    pub sources: BTreeMap<String, String>,
    /// Whether it is archived.
    pub archived: bool,
}

const PRODUCT_COLUMNS: &str = "id, key, version, name, aliases, brand, barcode, unit, piece_g, portion, per_100, sources, archived";

fn product_row(r: &Row<'_>) -> rusqlite::Result<Product> {
    let aliases: String = r.get(4)?;
    let per_100: String = r.get(10)?;
    let sources: String = r.get(11)?;
    Ok(Product {
        id: r.get(0)?,
        key: r.get(1)?,
        version: r.get(2)?,
        name: r.get(3)?,
        aliases: serde_json::from_str(&aliases).unwrap_or_default(),
        brand: r.get(5)?,
        barcode: r.get(6)?,
        unit: r.get(7)?,
        piece_g: r.get(8)?,
        portion: r.get(9)?,
        per_100: serde_json::from_str(&per_100).unwrap_or_default(),
        sources: serde_json::from_str(&sources).unwrap_or_default(),
        archived: r.get(12)?,
    })
}

fn product_json(p: &Product) -> Value {
    json!({
        "product_id": p.id,
        "key": p.key,
        "version": p.version,
        "name": p.name,
        "aliases": p.aliases,
        "brand": p.brand,
        "barcode": p.barcode,
        "unit": p.unit,
        "piece_g": p.piece_g,
        "portion": p.portion,
        "per_100": p.per_100,
        "sources": p.sources,
        "archived": p.archived,
    })
}

/// The current version of every product, archived ones too.
fn current_products(conn: &Connection) -> Result<Vec<Product>, Fail> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {PRODUCT_COLUMNS} FROM product WHERE valid_to IS NULL ORDER BY key"
    ))?;
    let rows = stmt.query_map([], product_row)?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

fn product_by_id(conn: &Connection, id: i64) -> Result<Option<Product>, Fail> {
    Ok(conn
        .query_row(
            &format!("SELECT {PRODUCT_COLUMNS} FROM product WHERE id = ?1"),
            params![id],
            product_row,
        )
        .optional()?)
}

fn current_by_key(conn: &Connection, key: &str) -> Result<Option<Product>, Fail> {
    Ok(conn
        .query_row(
            &format!("SELECT {PRODUCT_COLUMNS} FROM product WHERE key = ?1 AND valid_to IS NULL"),
            params![key],
            product_row,
        )
        .optional()?)
}

/// How well `p` matches `query` (lower case): 0 exact, 1 prefix, 2 substring, none.
fn rank(p: &Product, query: &str) -> Option<u8> {
    let mut names: Vec<String> = vec![p.name.to_lowercase(), p.key.clone()];
    names.extend(p.aliases.iter().cloned());
    if p.barcode.as_deref() == Some(query) || names.iter().any(|n| n == query) {
        return Some(0);
    }
    if names.iter().any(|n| n.starts_with(query)) {
        return Some(1);
    }
    names.iter().any(|n| n.contains(query)).then_some(2)
}

/// The current, not archived product named exactly `name` (name, key, alias or barcode).
fn resolve_product(conn: &Connection, name: &str) -> Result<Option<Product>, Fail> {
    let query = name.trim().to_lowercase();
    Ok(current_products(conn)?
        .into_iter()
        .find(|p| !p.archived && rank(p, &query) == Some(0)))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FindArgs {
    query: String,
    limit: Option<usize>,
}

fn find(conn: &Connection, args: &FindArgs) -> Result<Value, Fail> {
    let query = args.query.trim().to_lowercase();
    if query.is_empty() {
        return Err(invalid("query is empty"));
    }
    let mut hits: Vec<(u8, Product)> = current_products(conn)?
        .into_iter()
        .filter(|p| !p.archived)
        .filter_map(|p| rank(&p, &query).map(|r| (r, p)))
        .collect();
    hits.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.name.cmp(&b.1.name)));
    let limit = args.limit.unwrap_or(5).clamp(1, 20);
    let candidates: Vec<Value> = hits
        .iter()
        .take(limit)
        .map(|(r, p)| {
            let mut v = product_json(p);
            v["match"] = json!(match r {
                0 => "exact",
                1 => "prefix",
                _ => "partial",
            });
            v
        })
        .collect();
    Ok(json!({ "query": args.query, "candidates": candidates }))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BarcodeArgs {
    barcode: String,
}

fn lookup_barcode(conn: &Connection, args: &BarcodeArgs) -> Result<Value, Fail> {
    let barcode = args.barcode.trim();
    if barcode.is_empty() || !barcode.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid("barcode must be digits"));
    }
    let hit = current_products(conn)?
        .into_iter()
        .find(|p| p.barcode.as_deref() == Some(barcode));
    Ok(match hit {
        Some(p) => json!({"barcode": barcode, "found": "local", "product": product_json(&p)}),
        None => json!({
            "barcode": barcode,
            "found": null,
            "message": "not found locally; online lookup unavailable",
        }),
    })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProductArgs {
    name: String,
    key: Option<String>,
    #[serde(default)]
    aliases: Vec<String>,
    brand: Option<String>,
    barcode: Option<String>,
    unit: Option<String>,
    piece_g: Option<f64>,
    portion: Option<f64>,
    #[serde(default)]
    per_100: Values,
    source: Option<String>,
    #[serde(default)]
    sources: BTreeMap<String, String>,
    archived: Option<bool>,
}

/// The rank of a value's source: the owner over a label over Open Food Facts over an estimate.
fn source_rank(source: &str) -> u8 {
    match source {
        "owner" => 4,
        "label" => 3,
        s if s.starts_with("off") => 2,
        "estimate" => 1,
        _ => 0,
    }
}

fn valid_source(source: &str) -> bool {
    matches!(source, "owner" | "label" | "estimate")
        || source == "off"
        || source.starts_with("off:")
}

fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.trim().to_lowercase().chars() {
        if c.is_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_owned()
}

fn differs(a: Option<f64>, b: Option<f64>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => (x - y).abs() > 1e-9,
        (None, None) => false,
        _ => true,
    }
}

/// The source a value of `args` claims: its own, the call's, or the owner.
fn given_source(args: &ProductArgs, key: &str) -> String {
    args.sources
        .get(key)
        .cloned()
        .or_else(|| args.source.clone())
        .unwrap_or_else(|| "owner".to_owned())
}

/// `current` (or a new product) with `args` merged in: a value is kept when its source ranks
/// above the new one's. Answers the merged product and the keys kept.
fn merged(
    current: Option<&Product>,
    args: &ProductArgs,
    key: &str,
) -> Result<(Product, Vec<String>), Fail> {
    let mut next = current.cloned().unwrap_or_else(|| Product {
        id: 0,
        key: key.to_owned(),
        version: 0,
        name: args.name.clone(),
        aliases: Vec::new(),
        brand: None,
        barcode: None,
        unit: "g".to_owned(),
        piece_g: None,
        portion: None,
        per_100: Values::new(),
        sources: BTreeMap::new(),
        archived: false,
    });
    let mut kept = Vec::new();
    for (k, v) in &args.per_100 {
        let source = given_source(args, k);
        let theirs = next.sources.get(k).map_or(0, |s| source_rank(s));
        let has_value = next.per_100.get(k).copied().flatten().is_some();
        if current.is_some() && has_value && theirs > source_rank(&source) {
            kept.push(k.clone());
            continue;
        }
        next.per_100.insert(k.clone(), *v);
        next.sources.insert(k.clone(), source);
    }
    let missing = values::missing(&next.per_100);
    if !missing.is_empty() {
        return Err(invalid(format!(
            "a product needs the seven values per 100, each a number (a best guess marked an estimate when the label lacks it, never null); missing {}",
            missing.join(", ")
        )));
    }
    let mut aliases: BTreeSet<String> = next.aliases.iter().cloned().collect();
    aliases.extend(args.aliases.iter().map(|a| a.trim().to_lowercase()));
    next.aliases = aliases.into_iter().filter(|a| !a.is_empty()).collect();
    next.name.clone_from(&args.name);
    if let Some(brand) = &args.brand {
        next.brand = Some(brand.clone());
    }
    if let Some(barcode) = &args.barcode {
        next.barcode = Some(barcode.clone());
    }
    if let Some(unit) = &args.unit {
        next.unit.clone_from(unit);
    }
    next.piece_g = args.piece_g.or(next.piece_g);
    next.portion = args.portion.or(next.portion);
    next.archived = args.archived.unwrap_or(next.archived);
    Ok((next, kept))
}

/// Whether `next` differs from `current` in what makes a new version: brand, barcode, unit or
/// a value.
fn new_version(current: &Product, next: &Product) -> bool {
    current.brand != next.brand
        || current.barcode != next.barcode
        || current.unit != next.unit
        || SEVEN.iter().copied().chain(values::OPTIONAL).any(|k| {
            differs(
                current.per_100.get(k).copied().flatten(),
                next.per_100.get(k).copied().flatten(),
            )
        })
}

fn product_upsert(conn: &mut Connection, ctx: &Ctx, args: &ProductArgs) -> Result<Value, Fail> {
    values::check(&args.per_100, "per_100").map_err(invalid)?;
    let key = args.key.clone().unwrap_or_else(|| slug(&args.name));
    if key.is_empty() {
        return Err(invalid("the product needs a name"));
    }
    if args.unit.as_deref().is_some_and(|u| u != "g" && u != "ml") {
        return Err(invalid("unit must be g or ml"));
    }
    for k in args.per_100.keys() {
        if !valid_source(&given_source(args, k)) {
            return Err(invalid(format!(
                "source of {k} must be owner, label, off:<barcode> or estimate"
            )));
        }
    }
    let tx = conn.transaction()?;
    let current = current_by_key(&tx, &key)?;
    let (next, kept) = merged(current.as_ref(), args, &key)?;
    let versioned = current.as_ref().is_none_or(|p| new_version(p, &next));
    if versioned {
        if let Some(p) = &current {
            tx.execute(
                "UPDATE product SET valid_to = ?1 WHERE id = ?2",
                params![ctx.now, p.id],
            )?;
        }
        tx.execute(
            "INSERT INTO product (key, version, name, aliases, brand, barcode, unit, piece_g,
                                  portion, per_100, sources, valid_from, archived, origin)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 'owner')",
            params![
                key,
                next.version + 1,
                next.name,
                json_text(&next.aliases)?,
                next.brand,
                next.barcode,
                next.unit,
                next.piece_g,
                next.portion,
                json_text(&next.per_100)?,
                json_text(&next.sources)?,
                ctx.now,
                next.archived
            ],
        )?;
    } else {
        tx.execute(
            "UPDATE product SET name = ?1, aliases = ?2, piece_g = ?3, portion = ?4, archived = ?5,
                                sources = ?6 WHERE id = ?7",
            params![
                next.name,
                json_text(&next.aliases)?,
                next.piece_g,
                next.portion,
                next.archived,
                json_text(&next.sources)?,
                next.id
            ],
        )?;
    }
    let stored = current_by_key(&tx, &key)?.ok_or_else(|| internal("the product vanished"))?;
    tx.commit()?;
    Ok(json!({
        "product": product_json(&stored),
        "created": current.is_none(),
        "new_version": versioned && current.is_some(),
        "kept_values": kept,
    }))
}

// ---------------------------------------------------------------------------------------------
// Items and meals

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemArgs {
    product: Option<String>,
    product_id: Option<i64>,
    dish_id: Option<i64>,
    description: Option<String>,
    amount: Option<f64>,
    unit: Option<String>,
    #[serde(default)]
    values: Values,
    #[serde(default)]
    estimate: bool,
    #[serde(default)]
    estimates: Vec<String>,
    source: Option<String>,
}

/// One resolved item of a meal or a dish.
#[derive(Debug, Clone, PartialEq)]
struct Item {
    product_id: Option<i64>,
    dish_id: Option<i64>,
    description: String,
    amount: Option<f64>,
    unit: Option<String>,
    grams: Option<f64>,
    share: Option<f64>,
    values: Values,
    estimates: BTreeSet<String>,
    source: String,
    fingerprint: String,
}

/// The grams of `amount` `unit` of `product`.
fn grams_of(
    n: usize,
    product: &Product,
    amount: Option<f64>,
    unit: Option<&str>,
) -> Result<f64, Fail> {
    let need = |what: Option<f64>, name: &str| {
        what.ok_or_else(|| {
            invalid(format!(
                "item {n}: {} has no {name}; give the amount in g",
                product.name
            ))
        })
    };
    let grams = match unit {
        None | Some("g" | "ml") => match amount {
            Some(a) => a,
            None => need(product.portion, "default portion")?,
        },
        Some("piece") => amount.unwrap_or(1.0) * need(product.piece_g, "piece weight")?,
        Some("portion") => amount.unwrap_or(1.0) * need(product.portion, "default portion")?,
        Some(other) => {
            return Err(invalid(format!(
                "item {n}: unit {other} is not g, ml, piece or portion"
            )));
        }
    };
    if !(grams.is_finite() && grams > 0.0) {
        return Err(invalid(format!("item {n}: the amount must be above 0")));
    }
    Ok(grams)
}

fn resolve_catalogue(conn: &Connection, n: usize, arg: &ItemArgs) -> Result<Item, Fail> {
    let product = match (arg.product_id, arg.product.as_deref()) {
        (Some(id), _) => product_by_id(conn, id)?
            .ok_or_else(|| not_found(format!("item {n}: no product {id}")))?,
        (None, Some(name)) => resolve_product(conn, name)?.ok_or_else(|| {
            not_found(format!(
                "item {n}: no product {name:?} in the catalogue; find it with nutrition_find, add it with nutrition_product_upsert, or log it with a description and its values"
            ))
        })?,
        (None, None) => return Err(internal("no product")),
    };
    let grams = grams_of(n, &product, arg.amount, arg.unit.as_deref())?;
    let mut values = values::scaled(&product.per_100, grams / 100.0);
    let mut estimates: BTreeSet<String> = product
        .sources
        .iter()
        .filter(|(k, s)| s.as_str() == "estimate" && values.contains_key(*k))
        .map(|(k, _)| k.clone())
        .collect();
    for (k, v) in &arg.values {
        values.insert(k.clone(), *v);
        estimates.remove(k);
    }
    if arg.estimate {
        estimates.extend(
            arg.values
                .iter()
                .filter(|(_, v)| v.is_some())
                .map(|(k, _)| k.clone()),
        );
    }
    estimates.extend(arg.estimates.iter().cloned());
    Ok(Item {
        product_id: Some(product.id),
        dish_id: None,
        description: arg
            .description
            .clone()
            .unwrap_or_else(|| product.name.clone()),
        amount: arg.amount,
        unit: Some(arg.unit.clone().unwrap_or_else(|| product.unit.clone())),
        grams: Some(values::round(grams)),
        share: None,
        values,
        estimates,
        source: format!("catalogue:{}@{}", product.key, product.version),
        fingerprint: format!("p{}:{grams:.0}", product.key),
    })
}

fn resolve_dish(conn: &Connection, n: usize, id: i64, arg: &ItemArgs) -> Result<Item, Fail> {
    let row = conn
        .query_row(
            "SELECT name, totals, estimates, cooked_g FROM dish WHERE id = ?1",
            params![id],
            |r| {
                let totals: String = r.get(1)?;
                let estimates: String = r.get(2)?;
                let totals: Values = serde_json::from_str(&totals).unwrap_or_default();
                let estimates: BTreeSet<String> =
                    serde_json::from_str(&estimates).unwrap_or_default();
                Ok((r.get::<_, String>(0)?, totals, estimates))
            },
        )
        .optional()?;
    let (name, totals, estimates) =
        row.ok_or_else(|| not_found(format!("item {n}: no dish {id}")))?;
    let cooked: Option<f64> = conn.query_row(
        "SELECT cooked_g FROM dish WHERE id = ?1",
        params![id],
        |r| r.get(0),
    )?;
    let amount = arg
        .amount
        .ok_or_else(|| invalid(format!("item {n}: a dish item needs an amount")))?;
    let (share, grams) = match arg.unit.as_deref() {
        Some("share") => (amount, cooked.map(|c| c * amount)),
        None | Some("g") => {
            let cooked = cooked.ok_or_else(|| {
                invalid(format!(
                    "item {n}: dish {id} has no cooked weight; give the amount as unit share (0-1) or set cooked_g"
                ))
            })?;
            (amount / cooked, Some(amount))
        }
        Some(other) => return Err(invalid(format!("item {n}: unit {other} is not g or share"))),
    };
    if !(share.is_finite() && share > 0.0 && share <= 1.0) {
        return Err(invalid(format!(
            "item {n}: the share of a dish must be above 0 and at most 1"
        )));
    }
    Ok(Item {
        product_id: None,
        dish_id: Some(id),
        description: arg.description.clone().unwrap_or(name),
        amount: Some(amount),
        unit: Some(arg.unit.clone().unwrap_or_else(|| "g".to_owned())),
        grams: grams.map(values::round),
        share: Some(share),
        values: values::scaled(&totals, share),
        estimates,
        source: format!("dish:{id}"),
        fingerprint: format!("d{id}:{share:.3}"),
    })
}

fn resolve_free(n: usize, arg: &ItemArgs) -> Result<Item, Fail> {
    let description = arg
        .description
        .clone()
        .filter(|d| !d.trim().is_empty())
        .ok_or_else(|| {
            invalid(format!(
                "item {n}: name a product, a dish or give a description"
            ))
        })?;
    let missing = values::missing(&arg.values);
    if !missing.is_empty() {
        return Err(invalid(format!(
            "item {n}: {} missing; give each of the seven values as a number (a best guess marked an estimate when not known, never null)",
            missing.join(", ")
        )));
    }
    let mut estimates: BTreeSet<String> = arg.estimates.iter().cloned().collect();
    if arg.estimate {
        estimates.extend(
            arg.values
                .iter()
                .filter(|(_, v)| v.is_some())
                .map(|(k, _)| k.clone()),
        );
    }
    let source = arg
        .source
        .clone()
        .unwrap_or_else(|| if arg.estimate { "estimate" } else { "owner" }.to_owned());
    if !valid_source(&source) {
        return Err(invalid(format!(
            "item {n}: source must be owner, label, off:<barcode> or estimate"
        )));
    }
    let energy = arg
        .values
        .get("energy_kcal")
        .copied()
        .flatten()
        .unwrap_or(-1.0);
    Ok(Item {
        product_id: None,
        dish_id: None,
        fingerprint: format!("f{}:{energy:.0}", description.trim().to_lowercase()),
        description,
        amount: arg.amount,
        unit: arg.unit.clone(),
        grams: arg
            .amount
            .filter(|_| matches!(arg.unit.as_deref(), None | Some("g" | "ml"))),
        share: None,
        values: arg.values.clone(),
        estimates,
        source,
    })
}

fn resolve(conn: &Connection, n: usize, arg: &ItemArgs) -> Result<Item, Fail> {
    let what = format!("item {n}");
    values::check(&arg.values, &what).map_err(invalid)?;
    for k in &arg.estimates {
        if !values::is_nutrient(k) {
            return Err(invalid(format!("{what}: estimate {k} is not a nutrient")));
        }
    }
    if let Some(a) = arg.amount
        && !(a.is_finite() && a > 0.0)
    {
        return Err(invalid(format!("{what}: the amount must be above 0")));
    }
    match (
        arg.product_id.is_some() || arg.product.is_some(),
        arg.dish_id,
    ) {
        (true, Some(_)) => Err(invalid(format!("{what}: a product or a dish, not both"))),
        (true, None) => resolve_catalogue(conn, n, arg),
        (false, Some(id)) => resolve_dish(conn, n, id, arg),
        (false, None) => resolve_free(n, arg),
    }
}

fn resolve_all(conn: &Connection, args: &[ItemArgs]) -> Result<Vec<Item>, Fail> {
    if args.is_empty() {
        return Err(invalid("a meal needs at least one item"));
    }
    args.iter()
        .enumerate()
        .map(|(i, arg)| resolve(conn, i + 1, arg))
        .collect()
}

fn fingerprint(items: &[Item]) -> String {
    let mut parts: Vec<&str> = items.iter().map(|i| i.fingerprint.as_str()).collect();
    parts.sort_unstable();
    parts.join("|")
}

fn insert_items(conn: &Connection, meal: i64, items: &[Item]) -> Result<(), Fail> {
    for (pos, item) in items.iter().enumerate() {
        let estimates: Vec<&String> = item.estimates.iter().collect();
        conn.execute(
            "INSERT INTO meal_item (meal_id, pos, product_id, dish_id, description, amount, unit,
                                    grams, share, nutrients, estimates, source)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                meal,
                i64::try_from(pos + 1).unwrap_or(i64::MAX),
                item.product_id,
                item.dish_id,
                item.description,
                item.amount,
                item.unit,
                item.grams,
                item.share,
                json_text(&item.values)?,
                json_text(&estimates)?,
                item.source
            ],
        )?;
        if let (Some(dish), Some(share)) = (item.dish_id, item.share) {
            conn.execute(
                "UPDATE dish SET eaten_share = eaten_share + ?1 WHERE id = ?2",
                params![share, dish],
            )?;
        }
    }
    Ok(())
}

/// Removes a meal's items, giving their dish shares back.
fn delete_items(conn: &Connection, meal: i64) -> Result<(), Fail> {
    conn.execute(
        "UPDATE dish SET eaten_share = MAX(0, eaten_share - COALESCE(
           (SELECT SUM(share) FROM meal_item WHERE meal_item.meal_id = ?1 AND meal_item.dish_id = dish.id), 0))
         WHERE id IN (SELECT dish_id FROM meal_item WHERE meal_id = ?1 AND dish_id IS NOT NULL)",
        params![meal],
    )?;
    conn.execute("DELETE FROM meal_item WHERE meal_id = ?1", params![meal])?;
    Ok(())
}

/// The values and estimates of every item of `day`.
fn day_items(conn: &Connection, day: &str) -> Result<Vec<(Values, BTreeSet<String>)>, Fail> {
    let mut stmt = conn.prepare(
        "SELECT i.nutrients, i.estimates FROM meal_item i JOIN meal m ON m.id = i.meal_id
         WHERE m.day = ?1 ORDER BY m.at, i.pos",
    )?;
    let rows = stmt.query_map(params![day], |r| {
        let values: String = r.get(0)?;
        let estimates: String = r.get(1)?;
        Ok((values, estimates))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (values, estimates) = row?;
        out.push((
            serde_json::from_str(&values).unwrap_or_default(),
            serde_json::from_str(&estimates).unwrap_or_default(),
        ));
    }
    Ok(out)
}

fn day_totals(conn: &Connection, day: &str) -> Result<(BTreeMap<String, Total>, usize), Fail> {
    let items = day_items(conn, day)?;
    let totals = values::totals(items.iter().map(|(v, e)| (v, e)));
    Ok((totals, items.len()))
}

/// A meal with its items.
fn meal_json(conn: &Connection, meal: i64) -> Result<Value, Fail> {
    let head = conn
        .query_row(
            "SELECT at, local_at, logged_at, day, words, origin, archive_ids, revision
             FROM meal WHERE id = ?1",
            params![meal],
            |r| {
                let archive_ids: String = r.get(6)?;
                Ok(json!({
                    "meal_id": meal,
                    "at": r.get::<_, i64>(0)?,
                    "local_at": r.get::<_, String>(1)?,
                    "logged_at": r.get::<_, i64>(2)?,
                    "day": r.get::<_, String>(3)?,
                    "words": r.get::<_, String>(4)?,
                    "origin": r.get::<_, String>(5)?,
                    "archive_ids": serde_json::from_str::<Value>(&archive_ids).unwrap_or(Value::Null),
                    "revision": r.get::<_, i64>(7)?,
                }))
            },
        )
        .optional()?;
    let mut view = head.ok_or_else(|| not_found(format!("no meal {meal}")))?;
    let mut stmt = conn.prepare(
        "SELECT pos, product_id, dish_id, description, amount, unit, grams, share, nutrients,
                estimates, source
         FROM meal_item WHERE meal_id = ?1 ORDER BY pos",
    )?;
    let rows = stmt.query_map(params![meal], |r| {
        let nutrients: String = r.get(8)?;
        let estimates: String = r.get(9)?;
        Ok(json!({
            "pos": r.get::<_, i64>(0)?,
            "product_id": r.get::<_, Option<i64>>(1)?,
            "dish_id": r.get::<_, Option<i64>>(2)?,
            "description": r.get::<_, String>(3)?,
            "amount": r.get::<_, Option<f64>>(4)?,
            "unit": r.get::<_, Option<String>>(5)?,
            "grams": r.get::<_, Option<f64>>(6)?,
            "share": r.get::<_, Option<f64>>(7)?,
            "values": serde_json::from_str::<Value>(&nutrients).unwrap_or(Value::Null),
            "estimates": serde_json::from_str::<Value>(&estimates).unwrap_or(Value::Null),
            "source": r.get::<_, String>(10)?,
        }))
    })?;
    let items: Vec<Value> = rows.collect::<Result<_, _>>()?;
    let item_values: Vec<(Values, BTreeSet<String>)> = items
        .iter()
        .map(|i| {
            (
                serde_json::from_value(i["values"].clone()).unwrap_or_default(),
                serde_json::from_value(i["estimates"].clone()).unwrap_or_default(),
            )
        })
        .collect();
    let totals = values::totals(item_values.iter().map(|(v, e)| (v, e)));
    view["items"] = Value::Array(items);
    view["totals"] = values::totals_json(&totals);
    Ok(view)
}

fn is_closed(conn: &Connection, day: &str) -> Result<bool, Fail> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM day_summary WHERE day = ?1)",
        params![day],
        |r| r.get(0),
    )?)
}

const ORIGINS: [&str; 6] = ["chat", "photo", "barcode", "receipt", "backfill", "import"];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LogArgs {
    words: String,
    items: Vec<ItemArgs>,
    at: Option<String>,
    origin: Option<String>,
    #[serde(default)]
    archive_ids: Vec<String>,
    #[serde(default)]
    force: bool,
}

fn log(conn: &mut Connection, ctx: &Ctx, args: &LogArgs) -> Result<Done, Fail> {
    let origin = args.origin.clone().unwrap_or_else(|| "chat".to_owned());
    if !ORIGINS.contains(&origin.as_str()) {
        return Err(invalid(format!(
            "origin must be one of {}",
            ORIGINS.join(", ")
        )));
    }
    let when = match args.at.as_deref() {
        None => time::When {
            at: ctx.now,
            local: time::when(None, ctx.now, ctx.offset, ctx.day_start)
                .map(|w| w.local)
                .map_err(invalid)?,
            day: ctx.day.clone(),
        },
        Some(at) => time::when(Some(at), ctx.now, ctx.offset, ctx.day_start).map_err(invalid)?,
    };
    let tx = conn.transaction()?;
    let items = resolve_all(&tx, &args.items)?;
    let print = fingerprint(&items);
    if !args.force {
        let twin: Option<i64> = tx
            .query_row(
                "SELECT id FROM meal WHERE fingerprint = ?1 AND logged_at >= ?2 ORDER BY id DESC LIMIT 1",
                params![print, ctx.now - 3600],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(twin) = twin {
            return Err(Fail {
                code: RefusalCode::Duplicate,
                message: format!(
                    "meal {twin} with the same items was logged within the last hour; correct it with nutrition_correct, or log again with force if it was eaten twice"
                ),
            });
        }
    }
    tx.execute(
        "INSERT INTO meal (at, local_at, logged_at, day, words, origin, archive_ids, fingerprint)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            when.at,
            when.local,
            ctx.now,
            when.day,
            args.words,
            origin,
            json_text(&args.archive_ids)?,
            print
        ],
    )?;
    let meal = tx.last_insert_rowid();
    insert_items(&tx, meal, &items)?;
    let asked = ask_defaulted(&tx, ctx, meal, &args.items, &items)?;
    let closed = is_closed(&tx, &when.day)?;
    let meal_view = meal_json(&tx, meal)?;
    let day = day_view(&tx, ctx, &when.day)?;
    let published = layer::changed(&tx, meal)?;
    tx.commit()?;
    let mut events = vec![event(
        "nutrition.meal_logged",
        &when.day,
        json!({"meal_id": meal, "day": when.day, "at": when.at}),
    )];
    if closed {
        events.push(event(
            "nutrition.day_changed",
            &when.day,
            json!({"day": when.day}),
        ));
    }
    events.push(published);
    let mut result = json!({"meal": meal_view, "day": day});
    if !asked.is_empty() {
        result["asked"] = Value::Array(asked);
    }
    Ok(Done { result, events })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CorrectArgs {
    meal_id: i64,
    reason: String,
    items: Option<Vec<ItemArgs>>,
    at: Option<String>,
    words: Option<String>,
    #[serde(default)]
    delete: bool,
}

fn correct(conn: &mut Connection, ctx: &Ctx, args: &CorrectArgs) -> Result<Done, Fail> {
    if args.reason.trim().is_empty() {
        return Err(invalid("a correction needs a reason"));
    }
    if args.items.is_none() && args.at.is_none() && args.words.is_none() && !args.delete {
        return Err(invalid(
            "a correction changes items, at, words or deletes the meal",
        ));
    }
    let tx = conn.transaction()?;
    let previous = meal_json(&tx, args.meal_id)?;
    let old_day = previous["day"].as_str().unwrap_or_default().to_owned();
    let revision = previous["revision"].as_i64().unwrap_or(0) + 1;
    tx.execute(
        "INSERT INTO meal_revision (meal_id, revision, at, reason, previous) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![args.meal_id, revision, ctx.now, args.reason, previous.to_string()],
    )?;
    let mut new_day = old_day.clone();
    let mut published = None;
    if args.delete {
        let mut gone = layer::record_of(&tx, args.meal_id)?;
        gone.deleted = Some(true);
        published = Some(layer::one(gone)?);
        delete_items(&tx, args.meal_id)?;
        tx.execute("DELETE FROM meal WHERE id = ?1", params![args.meal_id])?;
    } else {
        if let Some(at) = args.at.as_deref() {
            let when = time::when(Some(at), ctx.now, ctx.offset, ctx.day_start).map_err(invalid)?;
            tx.execute(
                "UPDATE meal SET at = ?1, local_at = ?2, day = ?3 WHERE id = ?4",
                params![when.at, when.local, when.day, args.meal_id],
            )?;
            new_day = when.day;
        }
        if let Some(words) = &args.words {
            tx.execute(
                "UPDATE meal SET words = ?1 WHERE id = ?2",
                params![words, args.meal_id],
            )?;
        }
        if let Some(items) = &args.items {
            delete_items(&tx, args.meal_id)?;
            let items = resolve_all(&tx, items)?;
            insert_items(&tx, args.meal_id, &items)?;
            tx.execute(
                "UPDATE meal SET fingerprint = ?1 WHERE id = ?2",
                params![fingerprint(&items), args.meal_id],
            )?;
        }
        tx.execute(
            "UPDATE meal SET revision = ?1 WHERE id = ?2",
            params![revision, args.meal_id],
        )?;
        // The words are not published: a correction of only them leaves the record as it is.
        if args.items.is_some() || args.at.is_some() {
            published = Some(layer::changed(&tx, args.meal_id)?);
        }
    }
    let mut changed_closed = Vec::new();
    for day in [&old_day, &new_day] {
        if is_closed(&tx, day)? && !changed_closed.contains(day) {
            changed_closed.push(day.clone());
        }
    }
    let meal_view = if args.delete {
        Value::Null
    } else {
        meal_json(&tx, args.meal_id)?
    };
    let day = day_view(&tx, ctx, &new_day)?;
    let old = if old_day == new_day {
        Value::Null
    } else {
        day_view(&tx, ctx, &old_day)?
    };
    tx.commit()?;
    let mut events = vec![event(
        "nutrition.meal_corrected",
        &new_day,
        json!({"meal_id": args.meal_id, "day": new_day}),
    )];
    for day in changed_closed {
        events.push(event("nutrition.day_changed", &day, json!({"day": day})));
    }
    events.extend(published);
    Ok(Done {
        result: json!({
            "meal": meal_view,
            "deleted": args.delete,
            "revision": revision,
            "day": day,
            "previous_day": old,
        }),
        events,
    })
}

// ---------------------------------------------------------------------------------------------
// Dishes

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DishArgs {
    dish_id: Option<i64>,
    name: Option<String>,
    ingredients: Option<Vec<ItemArgs>>,
    cooked_g: Option<f64>,
    #[serde(default)]
    close: bool,
}

fn dish_json(conn: &Connection, id: i64) -> Result<Value, Fail> {
    let view = conn
        .query_row(
            "SELECT name, day, ingredients, totals, cooked_g, eaten_share, closed FROM dish WHERE id = ?1",
            params![id],
            |r| {
                let ingredients: String = r.get(2)?;
                let totals: String = r.get(3)?;
                let totals: Values = serde_json::from_str(&totals).unwrap_or_default();
                let cooked: Option<f64> = r.get(4)?;
                let per_100 = cooked
                    .filter(|c| *c > 0.0)
                    .map(|c| values::scaled(&totals, 100.0 / c));
                Ok(json!({
                    "dish_id": id,
                    "name": r.get::<_, String>(0)?,
                    "day": r.get::<_, String>(1)?,
                    "ingredients": serde_json::from_str::<Value>(&ingredients).unwrap_or(Value::Null),
                    "totals": totals,
                    "cooked_g": cooked,
                    "per_100_cooked": per_100,
                    "eaten_share": values::round(r.get::<_, f64>(5)?),
                    "closed": r.get::<_, bool>(6)?,
                }))
            },
        )
        .optional()?;
    view.ok_or_else(|| not_found(format!("no dish {id}")))
}

fn dish(conn: &mut Connection, ctx: &Ctx, args: &DishArgs) -> Result<Value, Fail> {
    if let Some(c) = args.cooked_g
        && !(c.is_finite() && c > 0.0)
    {
        return Err(invalid("cooked_g must be above 0"));
    }
    let tx = conn.transaction()?;
    let id = if let Some(id) = args.dish_id {
        let found: bool = tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM dish WHERE id = ?1)",
            params![id],
            |r| r.get(0),
        )?;
        if !found {
            return Err(not_found(format!("no dish {id}")));
        }
        if args.ingredients.is_some() {
            return Err(invalid("a dish's ingredients are fixed; make a new dish"));
        }
        if let Some(c) = args.cooked_g {
            tx.execute(
                "UPDATE dish SET cooked_g = ?1 WHERE id = ?2",
                params![c, id],
            )?;
        }
        if args.close {
            tx.execute("UPDATE dish SET closed = 1 WHERE id = ?1", params![id])?;
        }
        id
    } else {
        let name = args
            .name
            .clone()
            .filter(|n| !n.trim().is_empty())
            .ok_or_else(|| invalid("a new dish needs a name"))?;
        let ingredients = args
            .ingredients
            .as_deref()
            .ok_or_else(|| invalid("a new dish needs its ingredients with raw amounts"))?;
        let items = resolve_all(&tx, ingredients)?;
        if items.iter().any(|i| i.dish_id.is_some()) {
            return Err(invalid("a dish is not made of another dish"));
        }
        let totals = values::totals(items.iter().map(|i| (&i.values, &i.estimates)));
        let total_values: Values = totals
            .iter()
            .map(|(k, t)| (k.clone(), if t.complete { t.value } else { None }))
            .collect();
        let estimates: Vec<&String> = totals
            .iter()
            .filter(|(_, t)| t.estimated)
            .map(|(k, _)| k)
            .collect();
        let listed: Vec<Value> = items
            .iter()
            .map(|i| json!({"description": i.description, "grams": i.grams, "values": i.values, "source": i.source}))
            .collect();
        tx.execute(
            "INSERT INTO dish (name, created_at, day, ingredients, totals, estimates, cooked_g, closed)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                name,
                ctx.now,
                ctx.day,
                json_text(&listed)?,
                json_text(&total_values)?,
                json_text(&estimates)?,
                args.cooked_g,
                args.close
            ],
        )?;
        tx.last_insert_rowid()
    };
    let view = dish_json(&tx, id)?;
    tx.commit()?;
    Ok(view)
}

// ---------------------------------------------------------------------------------------------
// Days, targets and periods

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DayArgs {
    day: Option<String>,
}

/// The value of setting `key` in force on `day`: the dated history when it has one, else the
/// current value.
fn setting_on(ctx: &Ctx, key: &str, day: &str) -> Option<String> {
    let history: Vec<&(String, String, String)> =
        ctx.dated.iter().filter(|(k, _, _)| k == key).collect();
    let value = if history.is_empty() {
        ctx.settings
            .get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| default_setting(key).map(str::to_owned))
    } else {
        history
            .iter()
            .filter(|(_, from, _)| from.as_str() <= day)
            .max_by(|a, b| a.1.cmp(&b.1))
            .map(|(_, _, v)| v.clone())
            .or_else(|| default_setting(key).map(str::to_owned))
    };
    value.filter(|v| !v.trim().is_empty())
}

/// The package's defaults of the target settings (ADR-0126 section 11.4: WHO).
fn default_setting(key: &str) -> Option<&'static str> {
    match key {
        "free_sugar_share_max" | "sat_fat_share_max" => Some("10"),
        "fibre_g_min" => Some("25"),
        _ => None,
    }
}

fn number(text: Option<String>) -> Option<f64> {
    text.and_then(|t| t.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite())
}

/// The target of a `range` setting (`min-max`) in force on `day`; none when it is empty.
fn range_target(ctx: &Ctx, key: &str, day: &str) -> Target {
    setting_on(ctx, key, day)
        .and_then(|r| r.split_once('-').map(|(a, b)| (a.to_owned(), b.to_owned())))
        .map_or_else(Target::default, |(lo, hi)| Target {
            min: number(Some(lo)),
            max: number(Some(hi)),
        })
}

/// The targets in force on `day`.
fn targets(ctx: &Ctx, day: &str) -> BTreeMap<&'static str, Target> {
    let mut out = BTreeMap::new();
    out.insert("energy_kcal", range_target(ctx, "energy_kcal_range", day));
    out.insert(
        "protein_g",
        Target {
            min: number(setting_on(ctx, "protein_g_min", day)),
            max: None,
        },
    );
    out.insert("fat_g", range_target(ctx, "fat_g_range", day));
    out.insert("carbs_g", range_target(ctx, "carbs_g_range", day));
    out.insert(
        "free_sugar_share",
        Target {
            min: None,
            max: number(setting_on(ctx, "free_sugar_share_max", day)),
        },
    );
    out.insert(
        "sat_fat_share",
        Target {
            min: None,
            max: number(setting_on(ctx, "sat_fat_share_max", day)),
        },
    );
    out.insert(
        "fibre_g",
        Target {
            min: number(setting_on(ctx, "fibre_g_min", day)),
            max: None,
        },
    );
    out
}

fn targets_json(targets: &BTreeMap<&'static str, Target>) -> Value {
    let map: Map<String, Value> = targets
        .iter()
        .map(|(k, t)| ((*k).to_owned(), json!({"min": t.min, "max": t.max})))
        .collect();
    Value::Object(map)
}

/// The stats of totals against `targets`: energy, protein, fat, carbs, fibre,
/// caffeine, the shares.
fn stats(totals: &BTreeMap<String, Total>, targets: &BTreeMap<&'static str, Target>) -> Value {
    let none = Total {
        value: None,
        complete: false,
        estimated: false,
    };
    let get = |k: &str| totals.get(k).copied().unwrap_or(none);
    let target = |k: &str| targets.get(k).copied().unwrap_or_default();
    let mut out = Map::new();
    for key in [
        "energy_kcal",
        "protein_g",
        "fat_g",
        "carbs_g",
        "fibre_g",
        "caffeine_mg",
    ] {
        let t = get(key);
        out.insert(
            key.to_owned(),
            values::stat(t.value, t.complete, target(key), values::unit_of(key)),
        );
    }
    let energy = get("energy_kcal");
    for (key, nutrient, kcal_per_g) in [
        ("free_sugar_share", "free_sugar_g", 4.0),
        ("sat_fat_share", "sat_fat_g", 9.0),
    ] {
        let n = get(nutrient);
        let value = values::share(&n, kcal_per_g, &energy);
        out.insert(
            key.to_owned(),
            values::stat(value, value.is_some(), target(key), "%"),
        );
    }
    Value::Object(out)
}

/// The day: its meals, totals, stats against that day's targets and its closed summary.
fn day_view(conn: &Connection, ctx: &Ctx, day: &str) -> Result<Value, Fail> {
    let ids: Vec<i64> = {
        let mut stmt = conn.prepare("SELECT id FROM meal WHERE day = ?1 ORDER BY at, id")?;
        let rows = stmt.query_map(params![day], |r| r.get(0))?;
        rows.collect::<Result<_, _>>()?
    };
    let meals = ids
        .iter()
        .map(|id| meal_json(conn, *id))
        .collect::<Result<Vec<_>, _>>()?;
    let (totals, items) = day_totals(conn, day)?;
    let targets = targets(ctx, day);
    let complete = items > 0
        && SEVEN
            .iter()
            .all(|k| totals.get(*k).is_some_and(|t| t.complete));
    let summary: Option<(String, i64, String)> = conn
        .query_row(
            "SELECT totals, closed_at, event_id FROM day_summary WHERE day = ?1",
            params![day],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let closed = summary.map(|(totals, at, id)| {
        json!({
            "totals": serde_json::from_str::<Value>(&totals).unwrap_or(Value::Null),
            "closed_at": at,
            "event_id": id,
        })
    });
    Ok(json!({
        "day": day,
        "meals": meals,
        "items": items,
        "totals": values::totals_json(&totals),
        "complete": complete,
        "stats": stats(&totals, &targets),
        "targets": targets_json(&targets),
        "closed": closed,
    }))
}

/// The goals of `nutrition_goals`: the stat's key, its label and unit in Russian and English,
/// and the decimals it is shown with.
const GOALS: [(&str, &str, &str, &str, &str, i32); 7] = [
    ("energy_kcal", "энергия", "energy", "ккал", "kcal", 0),
    ("protein_g", "белок", "protein", "г", "g", 0),
    ("fat_g", "жиры", "fat", "г", "g", 0),
    ("carbs_g", "углеводы", "carbs", "г", "g", 0),
    ("fibre_g", "клетчатка", "fibre", "г", "g", 0),
    (
        "free_sugar_share",
        "свободный сахар",
        "free sugar",
        "% энергии",
        "% of energy",
        1,
    ),
    (
        "sat_fat_share",
        "насыщенные жиры",
        "saturated fat",
        "% энергии",
        "% of energy",
        1,
    ),
];

fn shown(x: f64, decimals: i32) -> f64 {
    let scale = 10_f64.powi(decimals);
    (x * scale).round() / scale
}

/// The day's goals as C12 `GoalState` (ADR-0143 section 1): every target of `nutrition_day` in
/// force that day whose state is judged, with the same totals, targets and states, the numbers
/// rounded for display. Energy, fat and carbs are ranges (the lower bound is the minimum),
/// protein and fibre minimums, the shares maximums. A target the program cannot judge
/// (`unknown`) is not a goal item.
fn goals_view(conn: &Connection, ctx: &Ctx, day: &str) -> Result<Value, Fail> {
    let (totals, _) = day_totals(conn, day)?;
    let judged = stats(&totals, &targets(ctx, day));
    let mut items = Vec::new();
    for (key, ru, en, unit_ru, unit_en, decimals) in GOALS {
        let stat = &judged[key];
        let state = stat["state"].as_str().unwrap_or("unknown");
        let Some(value) = stat["value"].as_f64() else {
            continue;
        };
        if !matches!(state, "met" | "under" | "over") {
            continue;
        }
        let min = stat["target"]["min"].as_f64();
        let max = stat["target"]["max"].as_f64();
        let mut item = Map::new();
        item.insert("id".into(), json!(key));
        item.insert("label".into(), json!(if ctx.ru { ru } else { en }));
        item.insert("period".into(), json!("day"));
        item.insert("unit".into(), json!(if ctx.ru { unit_ru } else { unit_en }));
        item.insert("value".into(), json!(shown(value, decimals)));
        if let Some(min) = min {
            item.insert("min".into(), json!(min));
            let left = if state == "under" { min - value } else { 0.0 };
            item.insert("remaining".into(), json!(shown(left.max(0.0), decimals)));
        }
        if let Some(max) = max {
            item.insert("max".into(), json!(max));
        }
        item.insert("state".into(), json!(state));
        items.push(Value::Object(item));
    }
    Ok(json!({"day": day, "items": items}))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PeriodArgs {
    to: Option<String>,
    days: Option<i64>,
    /// Sums and averages over the finished days only: today, while it runs, is left out of
    /// them (the tables' "average without today").
    #[serde(default)]
    exclude_today: bool,
}

/// The shares of energy the tables show beside the grams: key, nutrient, kcal per gram.
const SHARES: [(&str, &str, f64); 2] = [
    ("free_sugar_share", "free_sugar_g", 4.0),
    ("sat_fat_share", "sat_fat_g", 9.0),
];

/// The values and targets one average is made of: the sum and count of the counted days'
/// values, how many of them had a target, and the sums and counts of their bounds.
#[derive(Default)]
struct Mean {
    sum: f64,
    days: u32,
    judged: u32,
    min: (f64, u32),
    max: (f64, u32),
}

impl Mean {
    fn add(&mut self, value: f64, target: Target) {
        self.sum += value;
        self.days += 1;
        if target.is_none() {
            return;
        }
        self.judged += 1;
        if let Some(min) = target.min {
            self.min.0 += min;
            self.min.1 += 1;
        }
        if let Some(max) = target.max {
            self.max.0 += max;
            self.max.1 += 1;
        }
    }

    fn value(&self) -> f64 {
        values::round(self.sum / f64::from(self.days))
    }

    /// The target the average is judged against: the mean of the bounds of the days that had
    /// one, so a period of changed targets is judged against what was in force on its days.
    fn target(&self) -> Target {
        let mean = |(sum, n): (f64, u32)| (n > 0).then(|| values::round(sum / f64::from(n)));
        Target {
            min: mean(self.min),
            max: mean(self.max),
        }
    }

    /// The state of the shown average `value` against [`Mean::target`], so the number and its
    /// colour never disagree; none when no counted day had a target.
    fn state(&self, value: f64) -> Option<&'static str> {
        if self.judged == 0 {
            return None;
        }
        match values::state(Some(value), true, self.target()) {
            s @ ("met" | "under" | "over") => Some(s),
            _ => None,
        }
    }
}

/// `nutrition_period`: the days of a period with their totals, shares and target states, and
/// the sums and averages over the complete days. With `exclude_today` today stays out of the
/// sums and averages (`totals_without_today` says it was in the period). Each average is judged
/// against the mean target of its days (`averages_states`, `averages_goals`); a share's average
/// is the share of the summed grams in the summed energy, not a mean of the percents.
fn period(conn: &Connection, ctx: &Ctx, args: &PeriodArgs) -> Result<Value, Fail> {
    let to = args.to.clone().unwrap_or_else(|| ctx.day.clone());
    let end = time::parse_date(&to).ok_or_else(|| invalid("to must be YYYY-MM-DD"))?;
    let count = args.days.unwrap_or(7);
    if !(1..=92).contains(&count) {
        return Err(invalid("days must be from 1 to 92"));
    }
    let mut rows = Vec::new();
    let mut means: BTreeMap<String, Mean> = BTreeMap::new();
    // The summed grams and energy of each share over the days that know both.
    let mut shares: BTreeMap<&'static str, (f64, f64, Mean)> = BTreeMap::new();
    let mut without_today = false;
    for back in (0..count).rev() {
        let day = time::date(end - back);
        let (totals, items) = day_totals(conn, &day)?;
        let complete = items > 0
            && SEVEN
                .iter()
                .all(|k| totals.get(*k).is_some_and(|t| t.complete));
        let counted = !(args.exclude_today && day == ctx.day);
        without_today |= !counted;
        let day_targets = targets(ctx, &day);
        let mut row = Map::new();
        for (k, t) in &totals {
            row.insert(k.clone(), json!(t.value));
            if counted
                && items > 0
                && t.complete
                && let Some(v) = t.value
            {
                let target = day_targets.get(k.as_str()).copied().unwrap_or_default();
                means.entry(k.clone()).or_default().add(v, target);
            }
        }
        let none = Total {
            value: None,
            complete: false,
            estimated: false,
        };
        let energy = totals.get("energy_kcal").copied().unwrap_or(none);
        for (key, nutrient, kcal_per_g) in SHARES {
            let n = totals.get(nutrient).copied().unwrap_or(none);
            let share = if items > 0 {
                values::share(&n, kcal_per_g, &energy)
            } else {
                None
            };
            row.insert(key.to_owned(), json!(share));
            if counted && let (Some(v), Some(g), Some(e)) = (share, n.value, energy.value) {
                let slot = shares.entry(key).or_insert((0.0, 0.0, Mean::default()));
                slot.0 += g * kcal_per_g;
                slot.1 += e;
                let target = day_targets.get(key).copied().unwrap_or_default();
                slot.2.add(v, target);
            }
        }
        // Each target's state as `nutrition_day` judges it; a day without a meal marks none.
        let mut states = Map::new();
        if items > 0
            && let Value::Object(judged) = stats(&totals, &day_targets)
        {
            for (key, stat) in judged {
                if let Some(state @ ("met" | "under" | "over")) = stat["state"].as_str() {
                    states.insert(key, json!(state));
                }
            }
        }
        rows.push(json!({
            "day": day,
            "today": day == ctx.day,
            "items": items,
            "complete": complete,
            "totals": Value::Object(row),
            "states": Value::Object(states),
        }));
    }
    let mut out = averages_lines(&means, &shares);
    let totals: Map<String, Value> = means
        .iter()
        .map(|(k, mean)| {
            (
                k.clone(),
                json!({"sum": values::round(mean.sum), "complete_days": mean.days}),
            )
        })
        .collect();
    out.insert("from".to_owned(), json!(time::date(end - count + 1)));
    out.insert("to".to_owned(), json!(to));
    out.insert("days".to_owned(), json!(rows));
    out.insert("sums".to_owned(), Value::Object(totals));
    out.insert("averages_over".to_owned(), json!("complete days only"));
    out.insert("totals_without_today".to_owned(), json!(without_today));
    Ok(Value::Object(out))
}

/// The averages of a period with their days, states and goals (`averages`, `averages_days`,
/// `averages_states`, `averages_goals`): each nutrient's mean, and each share as the share of the
/// summed grams in the summed energy; each judged as shown against the mean target of its days.
fn averages_lines(
    means: &BTreeMap<String, Mean>,
    shares: &BTreeMap<&'static str, (f64, f64, Mean)>,
) -> Map<String, Value> {
    let mut averages = Map::new();
    let mut averages_days = Map::new();
    let mut averages_states = Map::new();
    let mut averages_goals = Map::new();
    let mut put = |key: &str, value: f64, mean: &Mean| {
        averages.insert(key.to_owned(), json!(value));
        averages_days.insert(key.to_owned(), json!(mean.days));
        if let Some(state) = mean.state(value) {
            averages_states.insert(key.to_owned(), json!(state));
            let target = mean.target();
            averages_goals.insert(
                key.to_owned(),
                json!({"min": target.min, "max": target.max, "days": mean.judged}),
            );
        }
    };
    for (k, mean) in means {
        put(k, mean.value(), mean);
    }
    for (key, (grams_kcal, energy, mean)) in shares {
        let value = if *energy > 0.0 {
            values::round(grams_kcal / energy * 100.0)
        } else {
            0.0
        };
        put(key, value, mean);
    }
    let mut out = Map::new();
    out.insert("averages".to_owned(), Value::Object(averages));
    out.insert("averages_days".to_owned(), Value::Object(averages_days));
    out.insert("averages_states".to_owned(), Value::Object(averages_states));
    out.insert("averages_goals".to_owned(), Value::Object(averages_goals));
    out
}

// ---------------------------------------------------------------------------------------------
// Waiting questions

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    question: String,
    #[serde(default)]
    options: Vec<String>,
    meal_id: Option<i64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    id: Value,
    option: Option<String>,
    text: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct WaitingArgs {
    ask: Option<Ask>,
    answer: Option<Answer>,
}

/// The multiples of a defaulted amount a question offers, with their labels in Russian and
/// English for a piece and for a portion.
const MULTIPLES: [(f64, &str, &str, &str, &str); 3] = [
    (0.5, "½ шт.", "half a piece", "½ порции", "half a portion"),
    (1.0, "1 шт.", "one piece", "1 порция", "one portion"),
    (2.0, "2 шт.", "two pieces", "2 порции", "two portions"),
];

/// Grams as the owner reads them: whole grams.
fn grams_text(grams: f64) -> String {
    format!("{grams:.0}")
}

/// The question about `item`, logged with its default amount because the owner gave none: the
/// text and the options, each with its grams (ADR-0133, amendment of 2026-11-30).
fn portion_question(ru: bool, piece: bool, item: &Item) -> Option<(String, Vec<String>, Vec<f64>)> {
    let grams = item.grams.filter(|g| *g > 0.0)?;
    let name = &item.description;
    let g = grams_text(grams);
    let question = match (ru, piece) {
        (true, true) => format!("Сколько было «{name}»? Я записал 1 шт. ({g} г)."),
        (true, false) => format!("Сколько было «{name}»? Я записал обычную порцию, {g} г."),
        (false, true) => format!("How much {name} was it? I logged one piece ({g} g)."),
        (false, false) => format!("How much {name} was it? I logged the usual portion, {g} g."),
    };
    let unit = if ru { "г" } else { "g" };
    let mut options = Vec::new();
    let mut amounts = Vec::new();
    for (factor, piece_ru, piece_en, portion_ru, portion_en) in MULTIPLES {
        let label = match (ru, piece) {
            (true, true) => piece_ru,
            (false, true) => piece_en,
            (true, false) => portion_ru,
            (false, false) => portion_en,
        };
        let amount = values::round(grams * factor);
        options.push(format!("{label} ({} {unit})", grams_text(amount)));
        amounts.push(amount);
    }
    Some((question, options, amounts))
}

/// Opens a question for each catalogue item of `meal` whose amount the owner did not give, so
/// the default portion or piece is confirmed or changed from the chat or the web; answers the
/// questions opened.
fn ask_defaulted(
    conn: &Connection,
    ctx: &Ctx,
    meal: i64,
    args: &[ItemArgs],
    items: &[Item],
) -> Result<Vec<Value>, Fail> {
    let mut asked = Vec::new();
    for (pos, (arg, item)) in args.iter().zip(items).enumerate() {
        if arg.amount.is_some() || item.product_id.is_none() {
            continue;
        }
        let piece = arg.unit.as_deref() == Some("piece");
        let Some((question, options, amounts)) = portion_question(ctx.ru, piece, item) else {
            continue;
        };
        let item_id: i64 = conn.query_row(
            "SELECT id FROM meal_item WHERE meal_id = ?1 AND pos = ?2",
            params![meal, i64::try_from(pos + 1).unwrap_or(i64::MAX)],
            |r| r.get(0),
        )?;
        conn.execute(
            "INSERT INTO waiting (created_at, question, options, meal_id, item_id, grams, meal_revision)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, (SELECT revision FROM meal WHERE id = ?4))",
            params![
                ctx.now,
                question,
                json_text(&options)?,
                meal,
                item_id,
                json_text(&amounts)?
            ],
        )?;
        asked.push(json!({
            "id": conn.last_insert_rowid().to_string(),
            "question": question,
            "options": options,
            "meal_id": meal,
        }));
    }
    Ok(asked)
}

/// The grams a free-text answer names: a positive number alone or followed by a gram or
/// millilitre unit ("150", "150 г", "150g", "200 мл"); none for anything else.
fn grams_in(text: &str) -> Option<f64> {
    let t = text.trim().to_lowercase().replace(',', ".");
    let end = t
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(t.len());
    let n: f64 = t.get(..end)?.parse().ok()?;
    let rest = t.get(end..)?.trim();
    let word = rest
        .split(|c: char| c.is_whitespace() || c == '.')
        .next()
        .unwrap_or_default();
    let unit = [
        "",
        "г",
        "гр",
        "грамм",
        "грамма",
        "граммов",
        "g",
        "gr",
        "gram",
        "grams",
        "мл",
        "ml",
    ]
    .contains(&word);
    (unit && n.is_finite() && n > 0.0).then_some(n)
}

/// What an answer may change: the meal, its item, its revision when the question was asked and
/// the grams the answer names.
#[derive(Debug, Clone, Copy)]
struct AnswerAt {
    meal: i64,
    item: i64,
    revision: i64,
    grams: f64,
}

/// Sets the item of `at` to its grams, the values scaled, as a revision of the meal; answers
/// the meal's day and events, or none when the meal is gone or was revised since the question
/// was asked (an item id may be reused by a correction).
fn apply_grams(
    conn: &Connection,
    ctx: &Ctx,
    at: &AnswerAt,
    question: i64,
) -> Result<Option<(String, Vec<EventOut>)>, Fail> {
    let AnswerAt {
        meal,
        item: item_id,
        revision: asked_revision,
        grams,
    } = *at;
    let current: Option<i64> = conn
        .query_row(
            "SELECT revision FROM meal WHERE id = ?1",
            params![meal],
            |r| r.get(0),
        )
        .optional()?;
    if current != Some(asked_revision) {
        return Ok(None);
    }
    let row: Option<(String, Option<f64>, String)> = conn
        .query_row(
            "SELECT nutrients, grams, source FROM meal_item WHERE id = ?1 AND meal_id = ?2",
            params![item_id, meal],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((nutrients, Some(old), source)) = row else {
        return Ok(None);
    };
    if old <= 0.0 {
        return Ok(None);
    }
    let values: Values =
        serde_json::from_str(&nutrients).map_err(|e| internal(format!("stored values: {e}")))?;
    let scaled = values::scaled(&values, grams / old);
    let previous = meal_json(conn, meal)?;
    let day = previous["day"].as_str().unwrap_or_default().to_owned();
    let revision = previous["revision"].as_i64().unwrap_or(0) + 1;
    conn.execute(
        "INSERT INTO meal_revision (meal_id, revision, at, reason, previous) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            meal,
            revision,
            ctx.now,
            format!("the owner's answer to question {question}"),
            previous.to_string()
        ],
    )?;
    conn.execute(
        "UPDATE meal_item SET amount = ?1, unit = 'g', grams = ?1, nutrients = ?2 WHERE id = ?3",
        params![values::round(grams), json_text(&scaled)?, item_id],
    )?;
    conn.execute(
        "UPDATE meal SET revision = ?1 WHERE id = ?2",
        params![revision, meal],
    )?;
    // The meal's fingerprint follows its new amount, as a correction's does.
    if let Some(key) = source
        .strip_prefix("catalogue:")
        .and_then(|rest| rest.split('@').next())
    {
        let print: String = conn.query_row(
            "SELECT fingerprint FROM meal WHERE id = ?1",
            params![meal],
            |r| r.get(0),
        )?;
        let (from, to) = (format!("p{key}:{old:.0}"), format!("p{key}:{grams:.0}"));
        let mut parts: Vec<String> = print.split('|').map(str::to_owned).collect();
        if let Some(part) = parts.iter_mut().find(|p| **p == from) {
            *part = to;
        }
        parts.sort_unstable();
        conn.execute(
            "UPDATE meal SET fingerprint = ?1 WHERE id = ?2",
            params![parts.join("|"), meal],
        )?;
    }
    let mut events = vec![event(
        "nutrition.meal_corrected",
        &day,
        json!({"meal_id": meal, "day": day}),
    )];
    if is_closed(conn, &day)? {
        events.push(event("nutrition.day_changed", &day, json!({"day": day})));
    }
    events.push(layer::changed(conn, meal)?);
    Ok(Some((day, events)))
}

fn open_questions(conn: &Connection) -> Result<Vec<Value>, Fail> {
    let mut stmt = conn.prepare(
        "SELECT id, created_at, question, options, meal_id FROM waiting
         WHERE answer IS NULL ORDER BY id",
    )?;
    let rows = stmt.query_map([], |r| {
        let options: String = r.get(3)?;
        Ok(json!({
            "id": r.get::<_, i64>(0)?.to_string(),
            "created_at": r.get::<_, i64>(1)?,
            "question": r.get::<_, String>(2)?,
            "options": serde_json::from_str::<Value>(&options).unwrap_or(Value::Null),
            "meal_id": r.get::<_, Option<i64>>(4)?,
        }))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// One stored question as the answer needs it: options, the answer given, the meal and item it
/// is about and the grams of each option.
type Asked = (
    String,
    Option<String>,
    Option<i64>,
    Option<i64>,
    String,
    Option<i64>,
);

fn waiting(conn: &mut Connection, ctx: &Ctx, args: &WaitingArgs) -> Result<Done, Fail> {
    let tx = conn.transaction()?;
    let mut out = Map::new();
    let mut events = Vec::new();
    if let Some(ask) = &args.ask {
        if ask.question.trim().is_empty() {
            return Err(invalid("a question is not empty"));
        }
        tx.execute(
            "INSERT INTO waiting (created_at, question, options, meal_id) VALUES (?1, ?2, ?3, ?4)",
            params![ctx.now, ask.question, json_text(&ask.options)?, ask.meal_id],
        )?;
        out.insert(
            "asked".to_owned(),
            json!(tx.last_insert_rowid().to_string()),
        );
    }
    if let Some(answer) = &args.answer {
        let id = match &answer.id {
            Value::String(s) => s.parse::<i64>().ok(),
            Value::Number(n) => n.as_i64(),
            _ => None,
        }
        .ok_or_else(|| invalid("answer.id is a question id"))?;
        let row: Option<Asked> = tx
            .query_row(
                "SELECT options, answer, meal_id, item_id, grams, meal_revision FROM waiting WHERE id = ?1",
                params![id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                    ))
                },
            )
            .optional()?;
        let (options, given, meal, item, amounts, revision) =
            row.ok_or_else(|| not_found(format!("no question {id}")))?;
        if given.is_some() {
            return Err(Fail {
                code: RefusalCode::Conflict,
                message: format!("question {id} is already answered"),
            });
        }
        let options: Vec<String> = serde_json::from_str(&options).unwrap_or_default();
        let amounts: Vec<f64> = serde_json::from_str(&amounts).unwrap_or_default();
        let (text, grams) = match (&answer.option, &answer.text) {
            (Some(o), _) => match options.iter().position(|x| x == o) {
                Some(i) => (o.clone(), amounts.get(i).copied()),
                None => return Err(invalid(format!("{o:?} is not one of the options"))),
            },
            (None, Some(t)) if !t.trim().is_empty() => (t.clone(), grams_in(t)),
            _ => return Err(invalid("an answer names an option or a text")),
        };
        tx.execute(
            "UPDATE waiting SET answer = ?1, answered_at = ?2 WHERE id = ?3",
            params![text, ctx.now, id],
        )?;
        let mut answered = json!({"id": id.to_string(), "answer": text, "applied": false});
        let applied = match (meal, item, revision, grams) {
            (Some(meal), Some(item), Some(revision), Some(grams)) => {
                let at = AnswerAt {
                    meal,
                    item,
                    revision,
                    grams,
                };
                apply_grams(&tx, ctx, &at, id)?.map(|(day, more)| (meal, item, grams, day, more))
            }
            _ => None,
        };
        if let Some((meal, item, grams, day, more)) = applied {
            tx.execute(
                "UPDATE waiting SET applied = ?1 WHERE id = ?2",
                params![format!("item {item} = {} g", grams_text(grams)), id],
            )?;
            answered["applied"] = json!(true);
            answered["meal"] = meal_json(&tx, meal)?;
            answered["day"] = day_view(&tx, ctx, &day)?;
            events = more;
        }
        out.insert("answered".to_owned(), answered);
    }
    out.insert("open".to_owned(), Value::Array(open_questions(&tx)?));
    tx.commit()?;
    Ok(Done {
        result: Value::Object(out),
        events,
    })
}

// ---------------------------------------------------------------------------------------------
// Closing a day

fn close_day(conn: &mut Connection, ctx: &Ctx) -> Result<Value, Fail> {
    let Some((id, name, event_day)) = &ctx.event else {
        return Err(invalid("nutrition_close_day takes an event from the host"));
    };
    let tx = conn.transaction()?;
    let seen: Option<String> = tx
        .query_row(
            "SELECT result FROM event_seen WHERE event_id = ?1",
            params![id],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(result) = seen {
        let mut value: Value = serde_json::from_str(&result).unwrap_or(Value::Null);
        value["repeated"] = json!(true);
        return Ok(value);
    }
    let day = event_day
        .clone()
        .ok_or_else(|| invalid("the event carries no day"))?;
    let result = if name == "core.day_closed" {
        let (totals, items) = day_totals(&tx, &day)?;
        let complete = items > 0
            && SEVEN
                .iter()
                .all(|k| totals.get(*k).is_some_and(|t| t.complete));
        let targets = targets_json(&targets(ctx, &day));
        let totals = values::totals_json(&totals);
        tx.execute(
            "INSERT INTO day_summary (day, totals, complete, targets, expenditure, closed_at, event_id)
             VALUES (?1, ?2, ?3, ?4, NULL, ?5, ?6)
             ON CONFLICT(day) DO UPDATE SET totals = ?2, complete = ?3, targets = ?4,
                                            closed_at = ?5, event_id = ?6",
            params![day, totals.to_string(), complete, targets.to_string(), ctx.now, id],
        )?;
        json!({"day": day, "closed": true, "complete": complete, "items": items, "totals": totals, "targets": targets})
    } else {
        json!({"day": day, "closed": false, "unchanged": true, "event": name})
    };
    tx.execute(
        "INSERT INTO event_seen (event_id, at, result) VALUES (?1, ?2, ?3)",
        params![id, ctx.now, result.to_string()],
    )?;
    tx.commit()?;
    Ok(result)
}

// ---------------------------------------------------------------------------------------------
// Replay

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplayArgs {
    r#type: String,
}

/// `nutrition_replay`: every stored meal again as `data.meal` events of at most
/// [`layer::BATCH`] records; the host calls it with `{type}`.
fn replay(conn: &Connection, args: &ReplayArgs) -> Result<Done, Fail> {
    if args.r#type != "meal" {
        return Err(invalid(format!(
            "nutrition writes only meal, not {}",
            args.r#type
        )));
    }
    let records = layer::records(conn, None)?;
    let events = layer::events(&records)?;
    Ok(Done {
        result: json!({"type": "meal", "sent": records.len(), "events": events.len()}),
        events,
    })
}
