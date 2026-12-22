//! What shelter's reference describes: the configuration file, the
//! environment that shelter reads, its metrics and the pages of `doc/`
//! that explain them. `main.rs` adds the command line, and
//! [`crate::reference`] writes the reference.

use crate::config;
use crate::metrics::{BUCKETS, FAMILIES, Kind};
use crate::reference::{Metric, Part, Reference, Variable};

/// The section of `doc/configuration.md` on the command line and the
/// environment.
const COMMAND_LINE: &str = "configuration.md#the-command-line-and-the-environment";

/// shelter's reference, without the command line, which the arguments in
/// `main.rs` add.
pub fn reference() -> Reference {
    let log = Variable::new(
        "RUST_LOG",
        "Which events are logged: a level, such as `debug`, or a level for each module, \
         as in `info,shelter::server=warn`",
    )
    .default("info");
    let journal = Variable::new(
        "JOURNAL_STREAM",
        "Set by systemd to the stream that takes the output of a service to the journal. \
         When standard error is that stream, shelter gives each line of its log the \
         priority of its event, and a line of text has no time and no level of its own",
    );
    let metrics = FAMILIES.iter().map(|family| {
        let metric = match family.kind {
            Kind::Counter => Metric::counter(family.name, family.help),
            Kind::Gauge => Metric::gauge(family.name, family.help),
            Kind::Histogram => Metric::histogram(family.name, family.help, BUCKETS),
        };
        metric.labels(family.labels.iter().copied())
    });
    Reference::new("shelter")
        .configuration(config::schema().into())
        .environment([log, journal])
        .metrics(metrics)
        .guide(Part::Configuration, "configuration.md")
        .guide(Part::CommandLine, COMMAND_LINE)
        .guide(Part::Environment, COMMAND_LINE)
        .guide(Part::Metrics, "monitoring.md#metrics")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    use super::*;

    fn docs() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("doc")
    }

    #[test]
    fn has_a_section_of_the_configuration_documentation_for_each_setting() {
        reference().assert_configuration_documented(&docs());
    }

    #[test]
    fn names_each_variable_of_the_environment_in_the_documentation() {
        reference().assert_environment_documented(&docs());
    }

    #[test]
    fn has_the_page_and_the_heading_of_each_guide() {
        reference().assert_guides_exist(&docs());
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
        let missing: Vec<_> = metrics.difference(&listed).collect();
        let stale: Vec<_> = listed.difference(&metrics).collect();
        assert!(
            missing.is_empty() && stale.is_empty(),
            "doc/design.md §10.2 leaves out {missing:?}, and names {stale:?}, \
             which the code doesn't have"
        );
    }
}
