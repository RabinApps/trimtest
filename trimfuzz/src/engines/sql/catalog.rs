//! Reads what a Postgres database holds from its own catalog.
use super::db::name;
use super::judge::mentions;
use super::schema::{Argument, Check, Column, Foreign, Function, Hints, Returns, Schema, Table, Unique};
use super::values::Type;
use super::wire::Client;
use anyhow::{anyhow, Context, Result};
use serde::de::DeserializeOwned;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};

/// What belongs to Postgres itself or to an extension is not the application's.
const OURS: &str = "n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname NOT LIKE 'pg\\_%'
  AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.objid = x.oid AND d.deptype = 'e')";

/// Ids are text, because they are only compared.
pub fn ids(client: &mut Client) -> Result<Vec<String>> {
    let sql = "SELECT oid::text FROM pg_class WHERE relkind IN ('r', 'p', 'v') UNION ALL SELECT oid::text FROM pg_proc";
    json(client, &format!("SELECT coalesce(json_agg(oid), '[]') FROM ({sql}) t"))
}

fn json<T: DeserializeOwned>(client: &mut Client, sql: &str) -> Result<T> {
    let answer = client.run(sql, None).map_err(|p| anyhow!("cannot read the schema: {}", p.describe()))?;
    let text = answer.rows.first().and_then(|r| r.first()).and_then(|c| c.as_deref()).context("the catalog gave no answer")?;
    serde_json::from_str(text).context("cannot read the schema")
}

fn list<T: DeserializeOwned>(client: &mut Client, sql: &str) -> Result<Vec<T>> {
    json(client, &format!("SELECT coalesce(json_agg(t), '[]') FROM ({sql}) t"))
}

#[derive(Deserialize)]
struct RawTable {
    id: String,
    schema: String,
    name: String,
    kind: String,
    row_security: bool,
    bounds: Vec<String>,
    partition_key: Vec<i32>,
    triggers: Vec<String>,
}

#[derive(Deserialize)]
struct RawColumn {
    table: String,
    number: i32,
    name: String,
    r#type: String,
    modifier: i32,
    cast: String,
    required: bool,
    default: bool,
    identity: String,
    generated: String,
}

#[derive(Deserialize)]
struct RawConstraint {
    owner: String,
    name: String,
    kind: String,
    columns: Vec<i32>,
    parent: String,
    referenced: Vec<i32>,
    deferrable: bool,
    definition: String,
}

#[derive(Deserialize)]
struct RawType {
    id: String,
    name: String,
    cast: String,
    kind: String,
    category: String,
    element: String,
    base: String,
    modifier: i32,
    required: bool,
    labels: Vec<String>,
    fields: Vec<String>,
    subtype: Option<String>,
}

#[derive(Deserialize)]
struct RawFunction {
    id: String,
    schema: String,
    name: String,
    arguments: Vec<String>,
    kind: String,
    set: bool,
    variadic: bool,
    returns: String,
    /// A function that returns `record` works only when its columns are known.
    untyped: bool,
    source: String,
}

pub fn read(client: &mut Client, theirs: &[String]) -> Result<Schema> {
    let theirs: HashSet<&str> = theirs.iter().map(String::as_str).collect();
    let types = Types::read(client)?;
    let functions = functions(client)?;
    let relations: Vec<RawTable> = list(
        client,
        &format!(
            "SELECT x.oid::text AS id, n.nspname AS schema, x.relname AS name, x.relkind AS kind, x.relrowsecurity AS row_security,
               ARRAY(SELECT pg_get_expr(p.relpartbound, p.oid) FROM pg_inherits i JOIN pg_class p ON p.oid = i.inhrelid WHERE i.inhparent = x.oid AND p.relispartition) AS bounds,
               coalesce((SELECT partattrs::int[] FROM pg_partitioned_table WHERE partrelid = x.oid), '{{}}') AS partition_key,
               ARRAY(SELECT DISTINCT tgfoid::text FROM pg_trigger WHERE tgrelid = x.oid AND NOT tgisinternal) AS triggers
             FROM pg_class x JOIN pg_namespace n ON n.oid = x.relnamespace
             WHERE x.relkind IN ('r', 'p', 'v') AND NOT x.relispartition AND x.relpersistence <> 't' AND {OURS} ORDER BY 2, 3"
        ),
    )?;
    let (views, relations): (Vec<_>, Vec<_>) = relations.into_iter().partition(|r| r.kind == "v");
    let index: HashMap<String, usize> = relations.iter().enumerate().map(|(i, r)| (r.id.clone(), i)).collect();
    let sources: HashMap<&str, &str> = functions.iter().map(|f| (f.id.as_str(), f.source.as_str())).collect();
    let mut tables: Vec<Table> = relations
        .iter()
        .map(|r| {
            let mut hints = Hints::default();
            r.triggers.iter().filter_map(|t| sources.get(t.as_str())).for_each(|s| hints.add(Hints::of(s)));
            Table {
                name: format!("{}.{}", name(&r.schema), name(&r.name)),
                plain: format!("{}.{}", r.schema, r.name),
                own: !theirs.contains(r.id.as_str()),
                hints,
                row_security: r.row_security,
                ..Table::default()
            }
        })
        .collect();
    let places = columns(client, &types, &index, &mut tables)?;
    constraints(client, &index, &places, &mut tables)?;
    for (t, r) in relations.iter().enumerate().filter(|(_, r)| !r.bounds.is_empty()) {
        let columns = r.partition_key.iter().filter_map(|n| places.get(&(r.id.clone(), *n)).copied()).collect();
        // Without a name, because the error for a row that fits no partition has none either.
        tables[t].checks.push(Check { name: String::new(), columns, hints: Hints::of(&r.bounds.join("\n")) });
    }
    let own_function = |f: &&RawFunction| !theirs.contains(f.id.as_str()) && !f.untyped;
    Ok(Schema {
        tables,
        functions: functions.iter().filter(own_function).map(|f| function(f, &types)).collect(),
        views: views.iter().filter(|v| !theirs.contains(v.id.as_str())).map(|v| format!("{}.{}", name(&v.schema), name(&v.name))).collect(),
    })
}

/// Where a column stands in our own list, by its table and its number in the catalog. A dropped column leaves a gap there.
type Places = HashMap<(String, i32), usize>;

fn columns(client: &mut Client, types: &Types, index: &HashMap<String, usize>, tables: &mut [Table]) -> Result<Places> {
    let raw: Vec<RawColumn> = list(
        client,
        "SELECT attrelid::text AS table, attnum AS number, attname AS name, atttypid::text AS type, atttypmod AS modifier, format_type(atttypid, atttypmod) AS cast,
           attnotnull AS required, atthasdef AS default, attidentity AS identity, attgenerated AS generated
         FROM pg_attribute JOIN pg_class c ON c.oid = attrelid WHERE c.relkind IN ('r', 'p') AND attnum > 0 AND NOT attisdropped ORDER BY attrelid, attnum",
    )?;
    let mut places = Places::new();
    for c in raw {
        let Some(&t) = index.get(&c.table) else { continue };
        let at = tables[t].columns.len();
        places.insert((c.table.clone(), c.number), at);
        let domains = types.domains(&c.r#type);
        tables[t].columns.push(Column {
            name: name(&c.name),
            plain: c.name,
            kind: types.get(&c.r#type, c.modifier),
            cast: c.cast,
            required: c.required || domains.iter().any(|d| d.required),
            default: c.default || !c.identity.is_empty(),
            computed: !c.generated.is_empty(),
            counted: c.identity == "a",
        });
        for check in domains.iter().flat_map(|d| types.checks.get(&d.id)).flatten() {
            tables[t].checks.push(Check { name: check.name.clone(), columns: vec![at], hints: Hints::of(&check.definition) });
        }
    }
    Ok(places)
}

fn constraints(client: &mut Client, index: &HashMap<String, usize>, places: &Places, tables: &mut [Table]) -> Result<()> {
    // Unique indexes include those of the constraints. An index on an expression has the column number 0.
    let raw: Vec<RawConstraint> = list(
        client,
        "SELECT conrelid::text AS owner, conname AS name, contype::text AS kind, coalesce(conkey, '{}')::int[] AS columns, confrelid::text AS parent,
           coalesce(confkey, '{}')::int[] AS referenced, condeferrable AS deferrable, pg_get_constraintdef(oid) AS definition
         FROM pg_constraint WHERE contype IN ('f', 'c', 'x') AND conrelid <> 0
         UNION ALL
         SELECT indrelid::text, c.relname, CASE WHEN indisprimary THEN 'p' ELSE 'u' END, (indkey::int2[])[0:indnkeyatts - 1]::int[], '0', '{}', false, coalesce(pg_get_expr(indexprs, indrelid), '')
         FROM pg_index JOIN pg_class c ON c.oid = indexrelid WHERE indisunique ORDER BY 1, 2",
    )?;
    for c in raw {
        let Some(&t) = index.get(&c.owner) else { continue };
        let of = |table: &str, numbers: &[i32]| -> Vec<usize> { numbers.iter().filter_map(|n| places.get(&(table.to_string(), *n)).copied()).collect() };
        let columns = of(&c.owner, &c.columns);
        match c.kind.as_str() {
            "f" => {
                if let Some(&parent) = index.get(&c.parent) {
                    tables[t].foreign.push(Foreign { name: c.name, columns, parent, referenced: of(&c.parent, &c.referenced), deferrable: c.deferrable });
                }
            }
            "c" => tables[t].checks.push(Check { name: c.name, columns, hints: Hints::of(&c.definition) }),
            _ => {
                // `lower(email)` says nothing about its columns, so they are found by name.
                let named = (0..tables[t].columns.len()).filter(|i| !columns.contains(i) && mentions(&c.definition, &tables[t].columns[*i].plain));
                let columns = if c.kind == "x" { columns } else { columns.iter().copied().chain(named).collect() };
                tables[t].unique.push(Unique { name: c.name, columns, primary: c.kind == "p" });
            }
        }
    }
    tables.iter_mut().for_each(|t| t.unique.sort_by_key(|u| !u.primary));
    Ok(())
}

fn functions(client: &mut Client) -> Result<Vec<RawFunction>> {
    list(
        client,
        &format!(
            "SELECT x.oid::text AS id, n.nspname AS schema, x.proname AS name, ARRAY(SELECT unnest(x.proargtypes)::text) AS arguments, x.prokind AS kind, x.proretset AS set,
               x.provariadic <> 0 AS variadic, format_type(x.prorettype, NULL) AS returns,
               x.prorettype = 'record'::regtype AND x.proretset AND x.proallargtypes IS NULL AS untyped, x.prosrc || coalesce(pg_get_function_sqlbody(x.oid), '') AS source
             FROM pg_proc x JOIN pg_namespace n ON n.oid = x.pronamespace JOIN pg_language l ON l.oid = x.prolang
             WHERE x.prokind IN ('f', 'p') AND l.lanname NOT IN ('c', 'internal') AND {OURS} ORDER BY 2, 3"
        ),
    )
}

fn function(f: &RawFunction, types: &Types) -> Function {
    Function {
        id: f.id.clone(),
        name: format!("{}.{}", name(&f.schema), name(&f.name)),
        plain: format!("{}.{}", f.schema, f.name),
        arguments: f.arguments.iter().map(|a| Argument { kind: types.get(a, -1), cast: types.cast(a) }).collect(),
        variadic: f.variadic,
        returns: match (f.kind.as_str(), f.returns.as_str(), f.set) {
            (_, "trigger" | "event_trigger", _) => Returns::Trigger,
            ("p", ..) => Returns::Nothing,
            (.., true) => Returns::Rows,
            _ => Returns::Value,
        },
        hints: Hints::of(&f.source),
    }
}

struct Types {
    all: HashMap<String, RawType>,
    /// The conditions of domains.
    checks: HashMap<String, Vec<RawConstraint>>,
}

impl Types {
    fn read(client: &mut Client) -> Result<Types> {
        let all: Vec<RawType> = list(
            client,
            "SELECT t.oid::text AS id, typname AS name, format_type(t.oid, NULL) AS cast, typtype AS kind, typcategory AS category, typelem::text AS element, typbasetype::text AS base,
               typtypmod AS modifier, typnotnull AS required, ARRAY(SELECT enumlabel::text FROM pg_enum WHERE enumtypid = t.oid ORDER BY enumsortorder) AS labels,
               ARRAY(SELECT atttypid::text FROM pg_attribute WHERE attrelid = typrelid AND typrelid <> 0 AND attnum > 0 AND NOT attisdropped ORDER BY attnum) AS fields,
               (SELECT rngsubtype::text FROM pg_range WHERE rngtypid = t.oid) AS subtype
             FROM pg_type t JOIN pg_namespace n ON n.oid = typnamespace WHERE n.nspname NOT IN ('information_schema', 'pg_toast')",
        )?;
        let conditions: Vec<RawConstraint> = list(
            client,
            "SELECT contypid::text AS owner, conname AS name, contype AS kind, '{}'::int[] AS columns, '0' AS parent, '{}'::int[] AS referenced, false AS deferrable,
               pg_get_constraintdef(oid) AS definition FROM pg_constraint WHERE contypid <> 0 AND contype = 'c'",
        )?;
        let mut checks: HashMap<String, Vec<RawConstraint>> = HashMap::new();
        conditions.into_iter().for_each(|c| checks.entry(c.owner.clone()).or_default().push(c));
        Ok(Types { all: all.into_iter().map(|t| (t.id.clone(), t)).collect(), checks })
    }

    fn cast(&self, id: &str) -> String {
        // `anyelement` and the like take any type.
        self.all.get(id).map(|t| if t.kind == "p" { "text".into() } else { t.cast.clone() }).unwrap_or_default()
    }

    /// The domains that a type goes through, down to the type below them.
    fn domains(&self, id: &str) -> Vec<&RawType> {
        std::iter::successors(self.all.get(id), |t| self.all.get(&t.base)).take_while(|t| t.kind == "d").collect()
    }

    /// `modifier` holds the size, as in `varchar(20)` and `numeric(6, 2)`.
    fn get(&self, id: &str, modifier: i32) -> Type {
        let Some(t) = self.all.get(id) else { return Type::Unknown };
        // Sizes are stored with 4 added.
        let size = usize::try_from(modifier - 4).ok();
        match (t.kind.as_str(), t.category.as_str()) {
            ("d", _) => self.get(&t.base, t.modifier),
            ("e", _) => Type::Enum(t.labels.clone()),
            ("c", _) => Type::Row(t.fields.iter().map(|f| self.get(f, -1)).collect()),
            ("r", _) => Type::Range(Box::new(t.subtype.as_deref().map_or(Type::Unknown, |s| self.get(s, -1))), false),
            // The name of a multirange follows that of its range, and its bounds are all we need.
            ("m", _) => Type::Range(Box::new(if t.name.starts_with("int") || t.name.starts_with("num") { Type::Int(32) } else { Type::Date }), true),
            (_, "A") if t.element != "0" => Type::List(Box::new(self.get(&t.element, modifier))),
            _ => match t.name.as_str() {
                "bool" => Type::Bool,
                "int2" => Type::Int(16),
                "int4" => Type::Int(32),
                "int8" => Type::Int(64),
                "numeric" => Type::Number(size.map(|s| ((s >> 16) as u32, (s & 0x7ff) as u32))),
                "float4" | "float8" => Type::Float,
                "money" => Type::Number(Some((12, 2))),
                "varchar" | "bpchar" => Type::Text(size),
                "text" | "citext" | "name" | "anyelement" | "anynonarray" | "any" => Type::Text(None),
                "uuid" => Type::Uuid,
                "json" | "jsonb" => Type::Json,
                "date" => Type::Date,
                "timestamp" | "timestamptz" => Type::Timestamp,
                "time" | "timetz" => Type::Time,
                "interval" => Type::Interval,
                "bytea" => Type::Bytes,
                "bit" => Type::Bits(usize::try_from(modifier).unwrap_or(1), false),
                "varbit" => Type::Bits(usize::try_from(modifier).unwrap_or(8), true),
                "inet" | "cidr" | "macaddr" | "macaddr8" | "point" | "box" | "line" | "lseg" | "path" | "polygon" | "circle" | "tsvector" | "tsquery" | "xml" | "ltree" | "hstore" => {
                    Type::Sample(t.name.clone())
                }
                _ => Type::Unknown,
            },
        }
    }
}
