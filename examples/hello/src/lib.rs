//! The example plugin of the Rust SDK: the action `hello.greet` returns a greeting, the
//! transform `hello.greet` adds one to every record. The program (src/main.rs) serves it;
//! build it into `plugins/hello/bin/` of a project (see README.md of the SDK).

use runnel_plugin::{
    Action, Call, Config, Context, Error, Field, InitInput, InitResult, OutputField, Plugin, Problem, RecordSchema,
    Reference, Stream, TO_ERROR, TO_MAIN, Transform, Value, error_fields, error_row, field_index, types,
};
use serde::{Deserialize, Serialize};

/// Must match version in hello.plugin.yaml (a test checks it).
pub const VERSION: &str = "1.0.0";

#[derive(Deserialize, Config, Default)]
#[serde(default)]
struct GreetConfig {
    /// Whom to greet, e.g. World
    #[runnel(required, example = "World")]
    name: String,
    /// Word to greet with
    #[runnel(values = "Hello|Hi|Moin", default = "Hello")]
    greeting: String,
    /// Write the greeting in capital letters
    shout: bool,
}

#[derive(Serialize)]
struct GreetOutput {
    message: String,
    length: usize,
}

fn greet(call: &Call, c: GreetConfig) -> Result<GreetOutput, Error> {
    if c.name.trim().is_empty() {
        return Err("name is empty".into());
    }
    let greeting = if c.greeting.is_empty() { "Hello" } else { &c.greeting };
    let mut message = format!("{greeting}, {}!", c.name);
    if c.shout {
        message = message.to_uppercase();
    }
    call.log
        .info(format_args!("greeting {} in run {}", c.name, call.run_id));
    Ok(GreetOutput {
        length: message.chars().count(),
        message,
    })
}

#[derive(Deserialize, Config, Default)]
#[serde(default)]
struct GreetFieldConfig {
    /// Field with the name, e.g. name
    #[runnel(required, format = "runnel-field", example = "name")]
    field: String,
    /// New field for the greeting
    #[runnel(default = "greeting")]
    target: String,
    /// Word to greet with
    #[runnel(values = "Hello|Hi|Moin", default = "Hello")]
    greeting: String,
}

impl GreetFieldConfig {
    fn defaults(mut self) -> Self {
        if self.target.is_empty() {
            self.target = "greeting".into();
        }
        if self.greeting.is_empty() {
            self.greeting = "Hello".into();
        }
        self
    }
}

/// Adds the greeting to every record; records without a name go to the error link with
/// _error and _errorField.
fn greet_records(s: &mut Stream, c: GreetFieldConfig) -> Result<(), Error> {
    let c = c.defaults();
    while let Some(b) = s.next()? {
        let at =
            field_index(&b.fields, &c.field).ok_or_else(|| format!("field {:?} is not in the records", c.field))?;
        let mut out = b.fields.clone();
        out.push(Field::new(&c.target, types::STRING));
        let (mut good, mut bad) = (Vec::new(), Vec::new());
        for mut row in b.rows {
            match row[at].as_str().map(str::trim).filter(|n| !n.is_empty()) {
                Some(name) => {
                    let greeting = format!("{}, {name}!", c.greeting);
                    row.push(Value::String(greeting));
                    good.push(row);
                }
                None => bad.push(error_row(&row, "name is empty", &c.field)),
            }
        }
        s.emit(TO_MAIN, &out, &good)?;
        s.emit(TO_ERROR, &error_fields(&b.fields), &bad)?;
    }
    Ok(())
}

/// Tells Runnel the fields of the output: the input and the greeting.
fn init_greet(_ctx: &Context, input: &InitInput, c: GreetFieldConfig) -> InitResult {
    let c = c.defaults();
    let mut res = InitResult::default();
    if !input.input.open && field_index(&input.input.fields, &c.field).is_none() {
        res.problems.push(Problem::error(
            "field",
            format!("field {:?} is not in the input", c.field),
        ));
    }
    if field_index(&input.input.fields, &c.target).is_some() {
        res.problems
            .push(Problem::error("target", format!("field {:?} exists already", c.target)));
    }
    let mut fields = input.input.fields.clone();
    fields.push(Field::new(&c.target, types::STRING));
    res.output = Some(RecordSchema {
        fields,
        open: input.input.open,
    });
    res
}

/// The plugin with its actions; main serves it, the tests call it directly.
pub fn plugin() -> Plugin {
    let mut p = Plugin::new("hello", VERSION);
    p.action(
        Action::new("hello.greet", "Greet", "Returns a greeting for a name", greet)
            .example("type: hello.greet\nwith:\n  name: World\n")
            .external(false) // only computes: tests (kind: Test) need no mock
            .reference(
                Reference::new()
                    .output(OutputField::new(
                        "output.message",
                        "string",
                        "The greeting, e.g. Hello, World!",
                    ))
                    .output(OutputField::new(
                        "output.length",
                        "integer",
                        "Number of characters of the greeting",
                    ))
                    .errors("Fails when name is empty."),
            ),
    );
    p.transform(
        Transform::new(
            "hello.greet",
            "Greet",
            "Adds a greeting for the name in a field of every record",
            greet_records,
        )
        .example("type: hello.greet\nwith:\n  field: name\n  target: greeting\n")
        .record_errors()
        .parallel()
        .external(false)
        .init(init_greet)
        .reference(
            Reference::new()
                .output(OutputField::new("<target>", "string", "The greeting for the name in field"))
                .records("Passes every record with a name on over the data links, with the greeting added.")
                .errors(
                    "Records whose field is empty go to the error link with _error and _errorField; without error link the pipeline stops. Fails when field is not in the records.",
                ),
        ),
    );
    p
}
