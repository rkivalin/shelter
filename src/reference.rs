//! The reference of the configuration, the command line and the metrics,
//! which `doc/reference.json` holds for the documentation to show.
//!
//! The reference is a JSON object, with the members of each object in the
//! order of their names:
//!
//! - `format`: the version of this format, [`FORMAT`].
//! - `configuration`: the JSON Schema of the configuration file, of draft
//!   2020-12. A section is an object. A setting has a `description` in
//!   Markdown, with each paragraph on a line, its `default` if it has one,
//!   and is in its section's `required` if the file has to set it. A
//!   setting that is a duration or a size refers to `duration` or `size` in
//!   `$defs`, which say how the file spells one.
//! - `command_line`: the `name` of the command, its `about` and its
//!   `arguments`, in the order of `--help`. An argument has its `long` and
//!   its `short` name without their dashes, the `value_name` of the value
//!   that it takes, its `default`, the `env`ironment variable that sets it
//!   too, the `values` that it takes if they are few, each with its `name`
//!   and its `help`, and its own `help`, as `-h` shows it. `required` is `true` for an
//!   argument that has to be given. An argument leaves out a member that
//!   doesn't apply to it.
//! - `metrics`: what `/metrics` reports, in its order, each with its
//!   `name`, its `type` (`counter`, `gauge` or `histogram`), the names of
//!   its `labels`, its `help` and, for a histogram, the upper bounds of its
//!   `buckets` in seconds. A sample of a histogram has `le` among its
//!   labels too.

use clap::{Arg, Command};
use serde_json::{Map, Value, json};

use crate::config;
use crate::metrics::{BUCKETS, FAMILIES, Kind};

/// The version of the format of the reference. It goes up when a member
/// changes what it means or goes away, but not when one is added.
pub const FORMAT: u32 = 1;

/// The reference of the configuration, of the command line that `command`
/// parses and of the metrics, as the text of `doc/reference.json`.
pub fn generate(command: &Command) -> String {
    let reference = json!({
        "format": FORMAT,
        "configuration": config::schema(),
        "command_line": command_line(command),
        "metrics": metrics(),
    });
    let mut text = serde_json::to_string_pretty(&reference).expect("the reference is JSON");
    text.push('\n');
    text
}

fn command_line(command: &Command) -> Value {
    let mut command = command.clone();
    command.build();
    let mut line = Map::new();
    line.insert("name".to_owned(), command.get_name().into());
    if let Some(about) = command.get_about() {
        line.insert("about".to_owned(), about.to_string().into());
    }
    let arguments = command.get_arguments().filter(|arg| !arg.is_hide_set());
    let arguments: Vec<Value> = arguments.map(argument).collect();
    line.insert("arguments".to_owned(), arguments.into());
    line.into()
}

fn argument(arg: &Arg) -> Value {
    let mut argument = Map::new();
    let mut add = |name: &str, value: Value| {
        argument.insert(name.to_owned(), value);
    };
    if let Some(long) = arg.get_long() {
        add("long", long.into());
    }
    if let Some(short) = arg.get_short() {
        add("short", short.to_string().into());
    }
    if arg.get_action().takes_values() {
        let name = match arg.get_value_names() {
            Some(names) => names.iter().map(ToString::to_string).collect(),
            None => vec![arg.get_id().as_str().to_uppercase()],
        };
        add("value_name", name.join(" ").into());
    }
    if arg.is_required_set() {
        add("required", true.into());
    }
    let defaults: Vec<String> = arg
        .get_default_values()
        .iter()
        .map(|value| value.to_string_lossy().into_owned())
        .collect();
    match defaults.as_slice() {
        [] => {}
        [default] => add("default", default.as_str().into()),
        _ => add("default", defaults.into()),
    }
    if let Some(env) = arg.get_env() {
        add("env", env.to_string_lossy().into());
    }
    let values: Vec<Value> = arg
        .get_possible_values()
        .iter()
        .filter(|value| !value.is_hide_set())
        .map(|value| {
            let mut possible = Map::new();
            possible.insert("name".to_owned(), value.get_name().into());
            if let Some(help) = value.get_help() {
                possible.insert("help".to_owned(), help.to_string().into());
            }
            possible.into()
        })
        .collect();
    if !values.is_empty() {
        add("values", values.into());
    }
    if let Some(help) = arg.get_help().or(arg.get_long_help()) {
        add("help", help.to_string().into());
    }
    argument.into()
}

fn metrics() -> Value {
    let metrics = FAMILIES.iter().map(|family| {
        let mut metric = json!({
            "name": family.name,
            "type": family.kind.name(),
            "labels": family.labels,
            "help": family.help,
        });
        if family.kind == Kind::Histogram {
            metric["buckets"] = json!(BUCKETS);
        }
        metric
    });
    metrics.collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    /// Adds to `settings` the names of the settings of `schema`, as in
    /// `storage.part_size`, and to `sections` those of its sections, as in
    /// `[auth.oidc]`.
    fn names(
        schema: &Value,
        prefix: &str,
        settings: &mut BTreeSet<String>,
        sections: &mut BTreeSet<String>,
    ) {
        let properties = schema["properties"].as_object().unwrap();
        for (key, setting) in properties {
            let name = format!("{prefix}{key}");
            if setting["type"] == "object" {
                sections.insert(format!("[{name}]"));
                names(setting, &format!("{name}."), settings, sections);
            } else {
                settings.insert(name);
            }
        }
    }

    /// The names in backticks of the headings in `text` that begin with
    /// `level`.
    fn headings(text: &str, level: &str) -> BTreeSet<String> {
        text.lines()
            .filter_map(|line| line.strip_prefix(level)?.strip_prefix('`'))
            .filter_map(|name| name.strip_suffix('`'))
            .map(str::to_owned)
            .collect()
    }

    /// Asserts that `document` names what the code has, and says what
    /// differs.
    fn same_names(document: &str, documented: &BTreeSet<String>, code: &BTreeSet<String>) {
        let missing: Vec<_> = code.difference(documented).collect();
        let stale: Vec<_> = documented.difference(code).collect();
        assert!(
            missing.is_empty() && stale.is_empty(),
            "{document} leaves out {missing:?}, and names {stale:?}, which the code doesn't have"
        );
    }

    #[test]
    fn has_a_section_of_the_configuration_documentation_for_each_setting() {
        let schema = serde_json::to_value(config::schema()).unwrap();
        let (mut settings, mut sections) = (BTreeSet::new(), BTreeSet::new());
        names(&schema, "", &mut settings, &mut sections);
        let documentation = include_str!("../doc/configuration.md");
        let document = "doc/configuration.md";
        same_names(document, &headings(documentation, "### "), &settings);
        same_names(document, &headings(documentation, "## "), &sections);
    }

    #[test]
    fn has_each_metric_with_its_labels_in_the_design() {
        let design = include_str!("../doc/design.md");
        let section = design.split("\n### 10.2 ").nth(1).unwrap();
        let section = section.split("\n## ").next().unwrap();
        let listed: BTreeSet<String> = section
            .lines()
            .filter_map(|line| line.strip_prefix("| `")?.split(" | ").next())
            .flat_map(|cell| cell.split(", "))
            .map(|metric| metric.trim_matches('`').to_owned())
            .collect();
        let metrics: BTreeSet<String> = FAMILIES
            .iter()
            .map(|family| match family.labels {
                [] => family.name.to_owned(),
                labels => format!("{}{{{}}}", family.name, labels.join(",")),
            })
            .collect();
        same_names("doc/design.md §10.2", &listed, &metrics);
    }
}
