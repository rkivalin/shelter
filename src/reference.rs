//! The reference of a tool, which `doc/reference.json` holds for the
//! documentation to show: its configuration file, its command line, the
//! environment that it reads, its metrics and tables of its own.
//!
//! This file is the same in every tool that writes this format. It is
//! changed in shelter's repository first and copied from there as it is.
//! It needs `clap`, with its `env` feature, and `serde_json`, and a tool
//! gives it the JSON Schema of its configuration file as JSON.
//!
//! A tool builds its [`Reference`] from what it has, and a test of the tool
//! compares the text of [`Reference::to_json`] with `doc/reference.json`.
//! In tests, `assert_guides_exist`, `assert_configuration_documented` and
//! `assert_environment_documented` check a reference against the pages of
//! the docs. A tool that is only a binary needs this file in its tests
//! alone, and uses a part of it, so it declares the module as
//! `#[cfg(test)] #[allow(dead_code)] mod reference;`.
//!
//! # The format
//!
//! The reference is a JSON object, with the members of each object in the
//! order of their names. A reader leaves alone a member that it doesn't
//! know, and refuses a `format` that it doesn't know.
//!
//! - `format`: the version of the format, [`FORMAT`].
//! - `name`: the name of the tool, as its command is called.
//!
//! Each other member is a part of the reference, and a tool has the parts
//! that apply to it. A part that it doesn't have is left out: it is never
//! `null`, an empty list or an empty object.
//!
//! - `configuration`: the JSON Schema of the configuration file, of draft
//!   2020-12. A section is an object. A setting has a `description` in
//!   Markdown, with each paragraph on a line, its `default` if it has one,
//!   and is in its section's `required` if the file has to set it.
//! - `command_line`: the command, with its `name`, its `about` if it has
//!   one, its `arguments`, possibly none, and its `subcommands` if it has
//!   any, each a command of this same shape, all in the order of `--help`.
//!   The `help` subcommand that clap adds is left out. A reader names a
//!   subcommand by its path below the command, as in `key add`, and an
//!   argument of a subcommand by that path and the argument, as in
//!   `key add --file`.
//! - `environment`: the variables of the environment that the tool reads
//!   and that no argument has as its `env`, in the order that the tool
//!   gives them, each with its `name`, its `help` and the `default` that
//!   applies when it isn't set, if there is one.
//! - `metrics`: the metrics that the tool reports, in their order, each
//!   with its `name`, its `type` (`counter`, `gauge` or `histogram`), the
//!   names of its `labels`, its `help` and, for a histogram, the upper
//!   bounds of its `buckets`. A sample of a histogram has `le` among its
//!   labels too.
//! - `tables`: tables of what is neither a setting, an argument, a variable
//!   nor a metric, such as the functions of a script language.
//! - `guides`: the pages of the docs that explain the `configuration`, the
//!   `command_line`, the `environment` and the `metrics`, each a path from
//!   the folder of the docs, which holds the reference, with a fragment if
//!   it is a section of the page: `usage.md`, `operating.md#metrics`. The
//!   page of the configuration has a heading for each setting, as its name
//!   in code (``### `server.listen` ``), and one for each section
//!   (``## `[server]` ``), which the reference of each links to.
//!
//! An argument has its `long` and its `short` name without their dashes,
//! and the `value_name` of the value that it takes: one without either name
//! is positional. `required` is `true` for an argument that has to be
//! given. It has the `default` of the value that it takes, a string, or a
//! list of strings if there are several, the `env`ironment variable that
//! sets it too, the `values` that it takes if they are few, each with its
//! `name` and its `help`, and its own `help`, as `-h` shows it. `global` is
//! `true` for an argument that the subcommands of its command take too,
//! which they don't repeat. The arguments of a subcommand leave out
//! `--help` and `--version`, which the command lists. An argument leaves
//! out a member that doesn't apply to it.
//!
//! A table has an `id` of lower-case letters, digits and hyphens, which is
//! the path of its page: unique in the file, and none of `configuration`,
//! `command-line`, `environment` and `metrics`. It has a `title`, a noun
//! phrase in sentence case, as in `Script functions`, its `description` if
//! it has one, the `guide` that explains it, if there is one, as the
//! members of `guides` give one, the `name_title` of its first column,
//! which has the name of each row, its other `columns`, in order, each with
//! its `id`, its `title` and `code`, `true` if its cells are code, and its
//! `rows`, in order. A row has its `name`, unique in the table, shown as
//! code and used as the anchor of the row, and its `cells`, an object with
//! a member for each column that it has a value for, by the `id` of the
//! column. A cell is a string, or a list of strings shown one to a line.
//!
//! The `help` of an argument, of one of its values and of a variable, the
//! `description` of a table and a cell that isn't code are text with code
//! in backticks.

use std::collections::BTreeSet;

use clap::{Arg, ArgAction, Command};
use serde_json::{Map, Value, json};

/// The version of the format. It goes up when a reader written for the
/// version before would misread or refuse the file: when a member changes
/// what it means, goes away or stops being required. It doesn't when a
/// member is added that an older reader can leave alone.
pub const FORMAT: u32 = 2;

/// The paths of the pages of the parts, which no table can have.
const PART_PATHS: [&str; 4] = ["configuration", "command-line", "environment", "metrics"];

/// The reference of a tool, with the parts that it is given.
#[derive(Clone, Debug)]
pub struct Reference {
    name: String,
    configuration: Option<Value>,
    command_line: Option<Command>,
    environment: Vec<Variable>,
    metrics: Vec<Metric>,
    tables: Vec<Table>,
    guides: Map<String, Value>,
}

impl Reference {
    /// The reference of the tool whose command is called `name`, with no
    /// part yet.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            configuration: None,
            command_line: None,
            environment: Vec::new(),
            metrics: Vec::new(),
            tables: Vec::new(),
            guides: Map::new(),
        }
    }

    /// Has the configuration file that `schema` describes, a JSON Schema of
    /// draft 2020-12.
    pub fn configuration(mut self, schema: Value) -> Self {
        self.configuration = Some(schema);
        self
    }

    /// Has the command line that `command` parses.
    pub fn command_line(mut self, command: Command) -> Self {
        self.command_line = Some(command);
        self
    }

    /// Adds `variables` to the variables of the environment.
    pub fn environment(mut self, variables: impl IntoIterator<Item = Variable>) -> Self {
        self.environment.extend(variables);
        self
    }

    /// Adds `metrics` to the metrics.
    pub fn metrics(mut self, metrics: impl IntoIterator<Item = Metric>) -> Self {
        self.metrics.extend(metrics);
        self
    }

    /// Adds `table` to the tables.
    pub fn table(mut self, table: Table) -> Self {
        self.tables.push(table);
        self
    }

    /// Has `path` as the guide of `part`: the page of the docs that
    /// explains it, from the folder of the docs, with a fragment if it is a
    /// section of the page.
    pub fn guide(mut self, part: Part, path: impl Into<String>) -> Self {
        self.guides
            .insert(part.key().to_owned(), path.into().into());
        self
    }

    /// The text of `doc/reference.json`.
    ///
    /// # Panics
    ///
    /// If the `id` of a table isn't made of lower-case letters, digits and
    /// hyphens, is the path of a part or is that of another table, if two
    /// rows of a table have the same name, or if a row has a cell in a
    /// column that its table doesn't have.
    pub fn to_json(&self) -> String {
        let mut reference = Map::new();
        let mut add = |name: &str, value: Value| {
            reference.insert(name.to_owned(), value);
        };
        add("format", FORMAT.into());
        add("name", self.name.as_str().into());
        if let Some(schema) = &self.configuration {
            add("configuration", schema.clone());
        }
        if let Some(command) = &self.command_line {
            let mut command = command.clone();
            command.build();
            add("command_line", command_line(&command, None));
        }
        if !self.environment.is_empty() {
            let variables = self.environment.iter().map(Variable::to_json);
            add("environment", variables.collect());
        }
        if !self.metrics.is_empty() {
            add(
                "metrics",
                self.metrics.iter().map(Metric::to_json).collect(),
            );
        }
        if !self.tables.is_empty() {
            let mut ids = BTreeSet::new();
            for table in &self.tables {
                let id = table.id.as_str();
                assert!(ids.insert(id), "two tables have the id {id:?}");
            }
            add("tables", self.tables.iter().map(Table::to_json).collect());
        }
        if !self.guides.is_empty() {
            add("guides", self.guides.clone().into());
        }
        let mut reference = Value::Object(reference);
        reference.sort_all_objects();
        let mut text = serde_json::to_string_pretty(&reference).expect("the reference is JSON");
        text.push('\n');
        text
    }
}

/// A part of the reference that a guide explains.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// The configuration file.
    Configuration,
    /// The command line.
    CommandLine,
    /// The variables of the environment.
    Environment,
    /// The metrics.
    Metrics,
}

impl Part {
    /// The member of the part in the reference and in `guides`.
    fn key(self) -> &'static str {
        match self {
            Self::Configuration => "configuration",
            Self::CommandLine => "command_line",
            Self::Environment => "environment",
            Self::Metrics => "metrics",
        }
    }
}

/// A variable of the environment that the tool reads, and that no argument
/// has as its `env`.
#[derive(Clone, Debug)]
pub struct Variable {
    name: String,
    help: String,
    default: Option<String>,
}

impl Variable {
    /// The variable `name`, which does what `help` says, in text with code
    /// in backticks.
    pub fn new(name: impl Into<String>, help: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            help: help.into(),
            default: None,
        }
    }

    /// Has `default` apply when the variable isn't set.
    pub fn default(mut self, default: impl Into<String>) -> Self {
        self.default = Some(default.into());
        self
    }

    fn to_json(&self) -> Value {
        let mut variable = json!({"name": self.name, "help": self.help});
        if let Some(default) = &self.default {
            variable["default"] = default.as_str().into();
        }
        variable
    }
}

/// A metric that the tool reports.
#[derive(Clone, Debug)]
pub struct Metric {
    name: String,
    kind: &'static str,
    labels: Vec<String>,
    help: String,
    buckets: Option<Vec<f64>>,
}

impl Metric {
    /// The counter `name`, a number that only grows, which counts what
    /// `help` says.
    pub fn counter(name: impl Into<String>, help: impl Into<String>) -> Self {
        Self::new(name, "counter", help, None)
    }

    /// The gauge `name`, a number that goes up and down, which measures
    /// what `help` says.
    pub fn gauge(name: impl Into<String>, help: impl Into<String>) -> Self {
        Self::new(name, "gauge", help, None)
    }

    /// The histogram `name`, which counts what `help` says in buckets with
    /// the upper bounds `buckets`.
    pub fn histogram(
        name: impl Into<String>,
        help: impl Into<String>,
        buckets: impl IntoIterator<Item = f64>,
    ) -> Self {
        Self::new(name, "histogram", help, Some(buckets.into_iter().collect()))
    }

    fn new(
        name: impl Into<String>,
        kind: &'static str,
        help: impl Into<String>,
        buckets: Option<Vec<f64>>,
    ) -> Self {
        Self {
            name: name.into(),
            kind,
            labels: Vec::new(),
            help: help.into(),
            buckets,
        }
    }

    /// Has the labels `labels`, in the order that a sample has their
    /// values.
    pub fn labels<S: Into<String>>(mut self, labels: impl IntoIterator<Item = S>) -> Self {
        self.labels = labels.into_iter().map(Into::into).collect();
        self
    }

    fn to_json(&self) -> Value {
        let mut metric = json!({
            "name": self.name,
            "type": self.kind,
            "labels": self.labels,
            "help": self.help,
        });
        if let Some(buckets) = &self.buckets {
            metric["buckets"] = json!(buckets);
        }
        metric
    }
}

/// A table of what is neither a setting, an argument, a variable nor a
/// metric.
#[derive(Clone, Debug)]
pub struct Table {
    id: String,
    title: String,
    description: Option<String>,
    guide: Option<String>,
    name_title: String,
    columns: Vec<Value>,
    rows: Vec<Row>,
}

impl Table {
    /// The table whose page has the path `id`, with the title `title`, a
    /// noun phrase in sentence case, and `name_title` as the heading of the
    /// column of the names of its rows.
    pub fn new(
        id: impl Into<String>,
        title: impl Into<String>,
        name_title: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            description: None,
            guide: None,
            name_title: name_title.into(),
            columns: Vec::new(),
            rows: Vec::new(),
        }
    }

    /// Has `description`, in text with code in backticks, say what the
    /// table lists.
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// Has `path` as its guide, as [`Reference::guide`] takes one.
    pub fn guide(mut self, path: impl Into<String>) -> Self {
        self.guide = Some(path.into());
        self
    }

    /// Adds the column `id`, with the title `title`, whose cells are text
    /// with code in backticks.
    pub fn column(self, id: impl Into<String>, title: impl Into<String>) -> Self {
        self.add_column(id.into(), title.into(), false)
    }

    /// Adds the column `id`, with the title `title`, whose cells are code.
    pub fn code_column(self, id: impl Into<String>, title: impl Into<String>) -> Self {
        self.add_column(id.into(), title.into(), true)
    }

    fn add_column(mut self, id: String, title: String, code: bool) -> Self {
        let mut column = json!({"id": id, "title": title});
        if code {
            column["code"] = true.into();
        }
        self.columns.push(column);
        self
    }

    /// Adds `rows` to the rows.
    pub fn rows(mut self, rows: impl IntoIterator<Item = Row>) -> Self {
        self.rows.extend(rows);
        self
    }

    fn to_json(&self) -> Value {
        let id = &self.id;
        let valid = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
        assert!(
            !id.is_empty() && id.chars().all(valid) && !PART_PATHS.contains(&id.as_str()),
            "a table can't have the id {id:?}"
        );
        let columns = self
            .columns
            .iter()
            .filter_map(|column| column["id"].as_str());
        let columns: BTreeSet<&str> = columns.collect();
        let mut names = BTreeSet::new();
        let mut rows = Vec::new();
        for row in &self.rows {
            let name = &row.name;
            assert!(names.insert(name), "table {id} has two rows named {name:?}");
            for column in row.cells.keys() {
                assert!(
                    columns.contains(column.as_str()),
                    "row {name:?} of table {id} has a cell in column {column:?}, \
                     which it doesn't have"
                );
            }
            rows.push(json!({"name": name, "cells": row.cells}));
        }
        let mut table = json!({
            "id": id,
            "title": self.title,
            "name_title": self.name_title,
            "columns": self.columns,
            "rows": rows,
        });
        if let Some(description) = &self.description {
            table["description"] = description.as_str().into();
        }
        if let Some(guide) = &self.guide {
            table["guide"] = guide.as_str().into();
        }
        table
    }
}

/// A row of a table.
#[derive(Clone, Debug)]
pub struct Row {
    name: String,
    cells: Map<String, Value>,
}

impl Row {
    /// The row of `name`, with no cell yet.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            cells: Map::new(),
        }
    }

    /// Has `text` in the column `column`.
    pub fn cell(mut self, column: impl Into<String>, text: impl Into<String>) -> Self {
        self.cells.insert(column.into(), text.into().into());
        self
    }

    /// Has `lines` in the column `column`, shown one to a line.
    pub fn lines<S: Into<String>>(
        mut self,
        column: impl Into<String>,
        lines: impl IntoIterator<Item = S>,
    ) -> Self {
        let lines: Vec<String> = lines.into_iter().map(Into::into).collect();
        self.cells.insert(column.into(), lines.into());
        self
    }
}

/// The command line of `command`, which is built. `above` has the ids of
/// the global arguments of the commands above a subcommand, which it
/// doesn't repeat, and is `None` for the command itself.
fn command_line<'a>(command: &'a Command, above: Option<&BTreeSet<&'a str>>) -> Value {
    let mut line = Map::new();
    line.insert("name".to_owned(), command.get_name().into());
    if let Some(about) = command.get_about().or(command.get_long_about()) {
        line.insert("about".to_owned(), about.to_string().into());
    }
    let shown = |arg: &&Arg| match above {
        _ if arg.is_hide_set() => false,
        None => true,
        Some(above) => !above.contains(arg.get_id().as_str()) && !prints_help_or_version(arg),
    };
    let mut arguments: Vec<&Arg> = command.get_arguments().filter(shown).collect();
    arguments.sort_by_key(|arg| {
        (
            !arg.is_positional(),
            arg.get_index(),
            arg.get_display_order(),
        )
    });
    let arguments: Vec<Value> = arguments.into_iter().map(argument).collect();
    line.insert("arguments".to_owned(), arguments.into());

    let mut globals = above.cloned().unwrap_or_default();
    let own = command.get_arguments().filter(|arg| arg.is_global_set());
    globals.extend(own.map(|arg| arg.get_id().as_str()));
    let added_help = !command.is_disable_help_subcommand_set();
    let mut subcommands: Vec<&Command> = command
        .get_subcommands()
        .filter(|sub| !sub.is_hide_set() && !(added_help && sub.get_name() == "help"))
        .collect();
    subcommands.sort_by_key(|sub| sub.get_display_order());
    if !subcommands.is_empty() {
        let subcommands = subcommands.into_iter();
        let subcommands = subcommands.map(|sub| command_line(sub, Some(&globals)));
        line.insert("subcommands".to_owned(), subcommands.collect());
    }
    line.into()
}

/// Whether `arg` is `--help`, `--version` or another argument that prints
/// the help or the version.
fn prints_help_or_version(arg: &Arg) -> bool {
    matches!(
        arg.get_action(),
        ArgAction::Help | ArgAction::HelpShort | ArgAction::HelpLong | ArgAction::Version
    )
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
    let takes_values = arg.get_action().takes_values();
    if takes_values {
        let name = match arg.get_value_names() {
            Some(names) => names.iter().map(ToString::to_string).collect(),
            None => vec![arg.get_id().as_str().to_uppercase()],
        };
        add("value_name", name.join(" ").into());
    }
    if arg.is_required_set() {
        add("required", true.into());
    }
    if arg.is_global_set() {
        add("global", true.into());
    }
    let defaults: Vec<String> = arg
        .get_default_values()
        .iter()
        .map(|value| value.to_string_lossy().into_owned())
        .collect();
    match defaults.as_slice() {
        _ if !takes_values || arg.is_hide_default_value_set() => {}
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

#[cfg(test)]
mod checks {
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;

    use serde_json::Value;

    use super::{Part, Reference};

    impl Reference {
        /// Asserts that each guide, of a part or of a table, is a page in
        /// `docs`, the folder of the docs, with a heading for its fragment
        /// if it has one, by the anchor that GitHub gives the heading.
        pub fn assert_guides_exist(&self, docs: &Path) {
            let parts = self.guides.values().filter_map(Value::as_str);
            let tables = self
                .tables
                .iter()
                .filter_map(|table| table.guide.as_deref());
            for guide in parts.chain(tables) {
                let (file, fragment) = match guide.split_once('#') {
                    Some((file, fragment)) => (file, Some(fragment)),
                    None => (guide, None),
                };
                let page = fs::read_to_string(docs.join(file))
                    .unwrap_or_else(|err| panic!("reading {file}, the page of {guide}: {err}"));
                if let Some(fragment) = fragment {
                    assert!(
                        anchors(&page).contains(fragment),
                        "{file} has no heading with the anchor of {guide}"
                    );
                }
            }
        }

        /// Asserts that the page of the guide of the configuration in
        /// `docs` has a heading for each setting and for each section of
        /// the configuration, and none for one that it doesn't have.
        pub fn assert_configuration_documented(&self, docs: &Path) {
            let schema = self.configuration.as_ref();
            let schema = schema.expect("the reference has a configuration");
            let (file, page) = self.page(Part::Configuration, docs);
            let (mut settings, mut sections) = (BTreeSet::new(), BTreeSet::new());
            names(schema, "", &mut settings, &mut sections);
            same_names(file, &named_headings(&page, 3), &settings);
            same_names(file, &named_headings(&page, 2), &sections);
        }

        /// Asserts that the page of the guide of the environment in `docs`
        /// names each variable of the environment in code.
        pub fn assert_environment_documented(&self, docs: &Path) {
            let (file, page) = self.page(Part::Environment, docs);
            let missing: Vec<&str> = self
                .environment
                .iter()
                .map(|variable| variable.name.as_str())
                .filter(|name| !page.contains(&format!("`{name}`")))
                .collect();
            assert!(missing.is_empty(), "{file} doesn't name {missing:?}");
        }

        /// The file and the text of the page of the guide of `part` in
        /// `docs`.
        fn page(&self, part: Part, docs: &Path) -> (&str, String) {
            let guide = self.guides.get(part.key()).and_then(Value::as_str);
            let guide =
                guide.unwrap_or_else(|| panic!("the reference has no guide of the {part:?}"));
            let file = guide.split('#').next().unwrap_or(guide);
            let page = fs::read_to_string(docs.join(file))
                .unwrap_or_else(|err| panic!("reading {file}: {err}"));
            (file, page)
        }
    }

    /// Adds to `settings` the names of the settings of `schema`, as in
    /// `server.listen`, and to `sections` those of its sections, as in
    /// `[server]`.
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

    /// The headings of the Markdown of `page`, outside its blocks of code,
    /// each with its level and its text.
    fn headings(page: &str) -> Vec<(usize, &str)> {
        let mut code = false;
        let mut headings = Vec::new();
        for line in page.lines() {
            if line.starts_with("```") || line.starts_with("~~~") {
                code = !code;
                continue;
            }
            let text = line.trim_start_matches('#');
            let level = line.len() - text.len();
            match text.strip_prefix(' ') {
                Some(text) if !code && (1..=6).contains(&level) => {
                    headings.push((level, text.trim()));
                }
                _ => {}
            }
        }
        headings
    }

    /// The names in backticks of the headings of `page` of `level`.
    fn named_headings(page: &str, level: usize) -> BTreeSet<String> {
        headings(page)
            .into_iter()
            .filter(|&(heading_level, _)| heading_level == level)
            .filter_map(|(_, text)| text.strip_prefix('`')?.strip_suffix('`'))
            .map(str::to_owned)
            .collect()
    }

    /// The anchors that GitHub gives the headings of `page`: the text of a
    /// heading in lower case, with a hyphen for each space and without the
    /// characters other than letters, digits, hyphens and underscores, and
    /// `-1`, `-2` and so on after an anchor that a heading before it has.
    fn anchors(page: &str) -> BTreeSet<String> {
        let mut anchors = BTreeSet::new();
        for (_, text) in headings(page) {
            let anchor: String = text
                .to_lowercase()
                .chars()
                .filter(|&c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
                .map(|c| if c == ' ' { '-' } else { c })
                .collect();
            let (mut unique, mut repeats) = (anchor.clone(), 0);
            while anchors.contains(&unique) {
                repeats += 1;
                unique = format!("{anchor}-{repeats}");
            }
            anchors.insert(unique);
        }
        anchors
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

    mod tests {
        use serde_json::json;

        use super::*;

        const PAGE: &str = "# Usage\n\
            \n\
            ## The command line and the environment\n\
            \n\
            ```sh\n\
            # Not a heading\n\
            ```\n\
            \n\
            ## `[server]`\n\
            \n\
            ### `server.listen_address`\n\
            \n\
            ## Examples\n\
            \n\
            ## Examples\n\
            \n\
            #Not a heading either\n";

        #[test]
        fn makes_the_anchors_of_the_headings_as_github_does() {
            let anchors: Vec<String> = anchors(PAGE).into_iter().collect();
            assert_eq!(
                anchors,
                [
                    "examples",
                    "examples-1",
                    "server",
                    "serverlisten_address",
                    "the-command-line-and-the-environment",
                    "usage",
                ]
            );
        }

        #[test]
        fn finds_the_headings_of_the_settings_and_the_sections() {
            assert_eq!(
                named_headings(PAGE, 3),
                BTreeSet::from(["server.listen_address".to_owned()])
            );
            assert_eq!(
                named_headings(PAGE, 2),
                BTreeSet::from(["[server]".to_owned()])
            );
        }

        #[test]
        fn names_the_settings_and_the_sections_of_a_schema() {
            let schema = json!({
                "properties": {
                    "name": {"type": "string"},
                    "server": {
                        "type": "object",
                        "properties": {
                            "listen_address": {"type": "string"},
                            "tls": {"type": "object", "properties": {"key_file": {"type": "string"}}},
                        },
                    },
                },
            });
            let (mut settings, mut sections) = (BTreeSet::new(), BTreeSet::new());
            names(&schema, "", &mut settings, &mut sections);
            let settings: Vec<&str> = settings.iter().map(String::as_str).collect();
            let sections: Vec<&str> = sections.iter().map(String::as_str).collect();
            assert_eq!(
                settings,
                ["name", "server.listen_address", "server.tls.key_file"]
            );
            assert_eq!(sections, ["[server.tls]", "[server]"]);
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::{Arg, ArgAction, Command};
    use serde_json::{Value, json};

    use super::*;

    fn parse(reference: &Reference) -> Value {
        serde_json::from_str(&reference.to_json()).unwrap()
    }

    fn command_line(command: Command) -> Value {
        parse(&Reference::new("tool").command_line(command))["command_line"].take()
    }

    #[test]
    fn has_only_the_parts_that_it_is_given() {
        assert_eq!(
            parse(&Reference::new("tool")),
            json!({"format": FORMAT, "name": "tool"})
        );
        let reference = Reference::new("tool")
            .command_line(Command::new("tool"))
            .table(Table::new("functions", "Script functions", "Function"))
            .guide(Part::CommandLine, "usage.md");
        let reference = parse(&reference);
        let members: Vec<&str> = reference
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            members,
            ["command_line", "format", "guides", "name", "tables"]
        );
    }

    #[test]
    fn writes_the_members_of_each_object_in_the_order_of_their_names() {
        let text = Reference::new("tool")
            .environment([Variable::new("TOOL_HOME", "Where it keeps its state").default("~")])
            .to_json();
        let order = ["\"default\"", "\"help\"", "\"name\": \"TOOL_HOME\""];
        let at: Vec<usize> = order
            .iter()
            .map(|member| text.find(member).unwrap())
            .collect();
        assert!(at.is_sorted(), "{text}");
        assert!(text.find("\"environment\"") < text.find("\"format\""));
        assert!(text.ends_with("}\n"));
    }

    #[test]
    fn writes_the_subcommands_as_a_tree() {
        let command = Command::new("tool")
            .about("Manages a thing")
            .version("1.0")
            .propagate_version(true)
            .arg(
                Arg::new("verbose")
                    .short('v')
                    .long("verbose")
                    .action(ArgAction::Count)
                    .global(true)
                    .help("Logs more"),
            )
            .subcommand(
                Command::new("check")
                    .about("Checks files")
                    .arg(
                        Arg::new("strict")
                            .long("strict")
                            .action(ArgAction::SetTrue)
                            .help("Fails on a warning"),
                    )
                    .arg(
                        Arg::new("files")
                            .required(true)
                            .num_args(1..)
                            .help("The files"),
                    ),
            )
            .subcommand(
                Command::new("key")
                    .about("Manages keys")
                    .arg(
                        Arg::new("store")
                            .long("store")
                            .value_name("DIR")
                            .global(true)
                            .help("Where the keys are"),
                    )
                    .subcommand(
                        Command::new("add")
                            .about("Adds a key")
                            .arg(Arg::new("file").long("file").value_name("FILE")),
                    )
                    .subcommand(Command::new("list").about("Lists the keys")),
            )
            .subcommand(Command::new("debug").hide(true));
        let help = json!({"long": "help", "short": "h", "help": "Print help"});
        let version = json!({"long": "version", "short": "V", "help": "Print version"});
        assert_eq!(
            command_line(command),
            json!({
                "name": "tool",
                "about": "Manages a thing",
                "arguments": [
                    {"long": "verbose", "short": "v", "global": true, "help": "Logs more"},
                    help,
                    version,
                ],
                "subcommands": [
                    {
                        "name": "check",
                        "about": "Checks files",
                        "arguments": [
                            {"value_name": "FILES", "required": true, "help": "The files"},
                            {"long": "strict", "help": "Fails on a warning"},
                        ],
                    },
                    {
                        "name": "key",
                        "about": "Manages keys",
                        "arguments": [
                            {
                                "long": "store",
                                "value_name": "DIR",
                                "global": true,
                                "help": "Where the keys are",
                            },
                        ],
                        "subcommands": [
                            {
                                "name": "add",
                                "about": "Adds a key",
                                "arguments": [{"long": "file", "value_name": "FILE"}],
                            },
                            {"name": "list", "about": "Lists the keys", "arguments": []},
                        ],
                    },
                ],
            })
        );
    }

    #[test]
    fn writes_a_default_value_as_a_string_and_several_as_a_list() {
        let command = Command::new("tool")
            .disable_help_flag(true)
            .arg(Arg::new("mode").long("mode").default_value("fast"))
            .arg(
                Arg::new("zone")
                    .long("zone")
                    .action(ArgAction::Append)
                    .default_values(["a.example", "b.example"]),
            );
        assert_eq!(
            command_line(command)["arguments"],
            json!([
                {"long": "mode", "value_name": "MODE", "default": "fast"},
                {"long": "zone", "value_name": "ZONE", "default": ["a.example", "b.example"]},
            ])
        );
    }

    #[test]
    fn writes_the_environment_the_metrics_and_the_guides() {
        let reference = Reference::new("tool")
            .environment([
                Variable::new("TOOL_LOG", "Which events are logged").default("info"),
                Variable::new("TOOL_TOKEN", "The token of the API"),
            ])
            .metrics([
                Metric::counter("tool_runs_total", "The runs.").labels(["result"]),
                Metric::histogram("tool_run_seconds", "How long a run takes.", [0.5, 1.0]),
            ])
            .guide(Part::Environment, "usage.md#environment")
            .guide(Part::Metrics, "operating.md#metrics");
        let reference = parse(&reference);
        assert_eq!(
            reference["environment"],
            json!([
                {"name": "TOOL_LOG", "help": "Which events are logged", "default": "info"},
                {"name": "TOOL_TOKEN", "help": "The token of the API"},
            ])
        );
        assert_eq!(
            reference["metrics"],
            json!([
                {"name": "tool_runs_total", "type": "counter", "labels": ["result"], "help": "The runs."},
                {
                    "name": "tool_run_seconds",
                    "type": "histogram",
                    "labels": [],
                    "help": "How long a run takes.",
                    "buckets": [0.5, 1.0],
                },
            ])
        );
        assert_eq!(
            reference["guides"],
            json!({"environment": "usage.md#environment", "metrics": "operating.md#metrics"})
        );
    }

    #[test]
    fn writes_a_table() {
        let table = Table::new("functions", "Script functions", "Function")
            .description("What a script can call")
            .guide("scripting.md#functions")
            .code_column("signature", "Signature")
            .column("summary", "Summary")
            .rows([
                Row::new("a")
                    .cell("signature", "a(name, address)")
                    .lines("summary", ["An `A` record.", "Its name is relative."]),
                Row::new("now"),
            ]);
        let reference = parse(&Reference::new("tool").table(table));
        assert_eq!(
            reference["tables"],
            json!([{
                "id": "functions",
                "title": "Script functions",
                "description": "What a script can call",
                "guide": "scripting.md#functions",
                "name_title": "Function",
                "columns": [
                    {"id": "signature", "title": "Signature", "code": true},
                    {"id": "summary", "title": "Summary"},
                ],
                "rows": [
                    {
                        "name": "a",
                        "cells": {
                            "signature": "a(name, address)",
                            "summary": ["An `A` record.", "Its name is relative."],
                        },
                    },
                    {"name": "now", "cells": {}},
                ],
            }])
        );
    }

    #[test]
    #[should_panic(expected = "a table can't have the id \"metrics\"")]
    fn refuses_a_table_with_the_path_of_a_part() {
        Reference::new("tool")
            .table(Table::new("metrics", "Metrics", "Metric"))
            .to_json();
    }

    #[test]
    #[should_panic(expected = "which it doesn't have")]
    fn refuses_a_cell_in_a_column_that_the_table_doesnt_have() {
        let row = Row::new("a").cell("summary", "An `A` record.");
        let table = Table::new("functions", "Script functions", "Function").rows([row]);
        Reference::new("tool").table(table).to_json();
    }
}
