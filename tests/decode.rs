//! How configurations arrive: values from variables, null, connections, and transform.init,
//! where values are not known yet.

use std::collections::HashMap;

use runnel_plugin::testing::Client;
use runnel_plugin::{
    Action, Config, ConnectionInfo, ConnectionType, InitInput, InitResult, Plugin, Problem, TestResult, Transform,
};
use serde::Deserialize;
use serde_json::{Value as Json, json};

#[derive(Deserialize, Config, Default, Debug)]
#[serde(default)]
struct Conn {
    #[serde(flatten)]
    info: ConnectionInfo,
    /// Server
    host: String,
    /// Port
    port: u16,
    /// Encrypted
    tls: bool,
}

#[derive(Deserialize, Config, Default, Debug)]
#[serde(default)]
struct Settings {
    /// Server
    #[runnel(connection = "demo")]
    server: Conn,
    /// Another server
    #[runnel(connection = "demo")]
    backup: Option<Conn>,
    /// Any value
    data: Json,
    /// Any values by name
    extra: HashMap<String, Json>,
    /// Small number
    small: u8,
    /// Signed number
    signed: i8,
    /// Large number
    large: u64,
}

#[derive(Deserialize, Default, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    #[default]
    Fast,
    Exact,
}

impl runnel_plugin::schema::SchemaType for Mode {
    fn schema_at(_: usize) -> Result<runnel_plugin::ConfigSchema, runnel_plugin::schema::SchemaError> {
        Ok(runnel_plugin::ConfigSchema::of_type("string"))
    }
}

#[derive(Deserialize, Config, Default, Debug)]
#[serde(default)]
struct Column {
    /// Name
    name: String,
    /// Largest value
    max: Option<i64>,
}

/// Without defaults: a missing value is an error of serde.
#[derive(Deserialize, Config, Debug)]
struct Strict {
    /// Size
    size: i64,
}

#[derive(Deserialize, Config, Default, Debug)]
#[serde(default)]
struct Table {
    /// Columns
    columns: Vec<Column>,
    /// Widths
    widths: Vec<i64>,
    /// Limits by name
    limits: HashMap<String, i64>,
    /// Mode
    mode: Mode,
    /// Strict
    strict: Option<Strict>,
    /// Seed
    seed: Option<i64>,
    /// Small number
    small: u8,
    /// Text
    text: String,
}

fn plugin() -> Plugin {
    let mut p = Plugin::new("demo", "1.0.0");
    p.connection_type(ConnectionType::new("demo", "Demo", "A server").test(|_, c: Conn| {
        Ok(TestResult {
            ok: true,
            message: format!("{}:{} {}", c.host, c.port, c.tls),
            ..Default::default()
        })
    }));
    p.action(Action::new("demo.show", "Show", "Shows it", |_, c: Settings| {
        Ok(json!({
            "server": format!("{} {}:{} {}", c.server.info.name, c.server.host, c.server.port, c.server.tls),
            "backup": c.backup.map(|b| b.port),
            "data": c.data,
            "extra": c.extra,
            "large": c.large,
        }))
    }));
    p.transform(
        Transform::new("demo.table", "Table", "A table", |_, _: Table| Ok(())).init(|_, input, c: Table| InitResult {
            output: None,
            problems: vec![Problem::warning(
                &input.unresolved.join(" "),
                format!(
                    "{:?} {:?} {:?} {:?} {} {:?}",
                    c.columns.iter().map(|c| (c.name.as_str(), c.max)).collect::<Vec<_>>(),
                    c.widths,
                    c.mode,
                    c.strict.map(|s| s.size),
                    input.is_unresolved("seed"),
                    c.seed,
                ),
            )],
        }),
    );
    p
}

fn show(config: Json) -> Result<Json, String> {
    Client::start(&plugin())
        .execute("demo.show", config)
        .map_err(|e| e.message)
}

fn init(config: Json) -> Vec<Problem> {
    Client::start(&plugin())
        .init("demo.table", config, &InitInput::default())
        .unwrap()
        .problems
}

/// A port from a variable arrives as text, in a step as in the test of the connection.
#[test]
fn connection_fields_are_converted() {
    let conn = json!({"name": "erp", "type": "demo", "host": "db1", "port": "636", "tls": "true"});
    let c = Client::start(&plugin());
    assert_eq!(c.test_connection(conn.clone()).unwrap().message, "db1:636 true");
    let out = show(json!({"server": conn, "backup": {"name": "b", "port": "1"}})).unwrap();
    assert_eq!(out["server"], "erp db1:636 true");
    assert_eq!(out["backup"], 1);
    let out = show(json!({"server": {"name": "erp", "host": null, "port": 1}})).unwrap();
    assert_eq!(out["server"], "erp :1 false");
    assert_eq!(
        show(json!({"server": {"name": "erp", "port": "many"}})).unwrap_err(),
        r#"field "server.port": expected a whole number, got string"#
    );
}

#[test]
fn null_in_values_of_any_type_stays() {
    let data = json!({"keep": 1, "empty": null, "list": [null, {"a": null}]});
    let out = show(json!({"data": data, "extra": {"x": null, "y": data}, "small": null})).unwrap();
    assert_eq!(out["data"], data);
    assert_eq!(out["extra"], json!({"x": null, "y": data}));
}

#[test]
fn numbers_out_of_range() {
    for (config, want) in [
        (
            json!({"small": 300}),
            r#"field "small": expected a whole number from 0 to 255, got 300"#,
        ),
        (
            json!({"small": "300"}),
            r#"field "small": expected a whole number from 0 to 255, got 300"#,
        ),
        (
            json!({"small": -1}),
            r#"field "small": expected a whole number not below 0, got number"#,
        ),
        (
            json!({"signed": -129}),
            r#"field "signed": expected a whole number from -128 to 127, got -129"#,
        ),
        (
            json!({"server": {"port": 70000}}),
            r#"field "server.port": expected a whole number from 0 to 65535, got 70000"#,
        ),
    ] {
        assert_eq!(show(config).unwrap_err(), want);
    }
    for large in [json!(u64::MAX), json!(u64::MAX.to_string())] {
        assert_eq!(show(json!({"large": large})).unwrap()["large"], json!(u64::MAX));
    }
}

/// One unknown value in a list leaves the other values and entries as they are.
#[test]
fn init_keeps_lists_with_variables() {
    let got = init(json!({
        "columns": [{"name": "id", "max": "${M}"}, "${COLUMN}", {"name": "n", "max": 5}],
        "widths": [1, "${W}", 3],
        "limits": {"a": "{{ params.A }}"},
        "seed": "${SEED}",
        "text": "costs $${5}",
    }));
    assert_eq!(
        got,
        [Problem::warning(
            "columns[0].max columns[1] limits.a seed widths[1]",
            r#"[("id", None), ("", None), ("n", Some(5))] [1, 0, 3] Fast None true None"#
        )]
    );
    let got = init(json!({"columns": "${COLUMNS}", "seed": "7"}));
    assert_eq!(got, [Problem::warning("columns", "[] [] Fast None false Some(7)")]);
}

/// Types the schema does not describe: only the unknown values are left out.
#[test]
fn init_with_enums_and_structs_without_defaults() {
    let got = init(json!({"mode": "${MODE}", "strict": {"size": "${S}"}, "widths": [1]}));
    assert_eq!(
        got,
        [Problem::warning("mode strict.size", "[] [1] Fast None false None")]
    );
    let got = init(json!({"mode": "slow"}));
    assert_eq!(got.len(), 1);
    assert!(!got[0].warning && got[0].message.contains("slow"), "{got:?}");
}

#[test]
fn init_reports_numbers_out_of_range() {
    let got = init(json!({"small": 300, "widths": [2]}));
    assert_eq!(
        got,
        [
            Problem::error(
                "small",
                r#"field "small": expected a whole number from 0 to 255, got 300"#
            ),
            Problem::warning("", "[] [2] Fast None false None")
        ]
    );
}
