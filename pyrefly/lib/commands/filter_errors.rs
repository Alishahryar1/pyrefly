/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */

use std::fs;
use std::io::BufWriter;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;

use anstream::stdout;
use anyhow::Context;
use anyhow::bail;
use clap::ArgGroup;
use clap::Parser;
use clap::ValueEnum;
use pyrefly_config::config::BaselineFormat;
use pyrefly_config::config::BaselineMatchingMode;
use pyrefly_config::error_kind::Severity;
use pyrefly_util::thread_pool::ThreadCount;

use crate::commands::check::CheckResult;
use crate::commands::check::FullCheckArgs;
use crate::commands::config_finder::ConfigConfigurerWrapper;
use crate::commands::util::CommandExitStatus;
use crate::error::baseline::BaselineProcessor;
use crate::error::baseline::prepare_baseline_rows;
use crate::error::error::ErrorRenderer;
use crate::error::error::ReportedError;
use crate::error::legacy::BaselineErrors;
use crate::error::legacy::LegacyErrors;

/// Arguments for filtering the diagnostics in a saved check report.
#[derive(Debug, Clone, Parser)]
#[command(group(ArgGroup::new("against").required(true)))]
pub struct FilterErrorsArgs {
    /// JSON report to filter, written by `pyrefly check --output-format json`.
    report: PathBuf,

    /// Run a check in the current checkout and remove its errors from the report.
    /// To pass custom check flags, run `pyrefly check` separately and use `--against-errors`.
    #[arg(long, group = "against")]
    against_current_check: bool,

    /// Remove errors that this Pyrefly baseline file covers, without running a check.
    #[arg(long, group = "against", value_name = "FILE")]
    against_baseline: Option<PathBuf>,

    /// Remove errors in this other JSON check report, without running a check.
    #[arg(long, group = "against", value_name = "REPORT")]
    against_errors: Option<PathBuf>,

    /// Matching mode for two saved check reports. Defaults to column.
    #[arg(long, value_enum, conflicts_with_all = ["against_current_check", "against_baseline"])]
    matching_mode: Option<BaselineMatchingMode>,

    /// Output format for the remaining errors.
    #[arg(long, value_enum, default_value = "min-text")]
    output_format: FilterOutputFormat,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum FilterOutputFormat {
    #[value(alias = "full-text")]
    MinText,
    Json,
    OmitErrors,
}

impl FilterErrorsArgs {
    pub(crate) async fn run(
        self,
        version: &str,
        wrapper: Option<ConfigConfigurerWrapper>,
        thread_count: ThreadCount,
    ) -> anyhow::Result<(CommandExitStatus, Option<CheckResult>)> {
        if self.against_current_check {
            let check = FullCheckArgs::for_error_filter(self.report, self.output_format)?;
            return check.run(version, wrapper, thread_count).await;
        }
        Ok((self.filter_saved_report()?, None))
    }

    fn filter_saved_report(self) -> anyhow::Result<CommandExitStatus> {
        let relative_to = std::env::current_dir().context("cannot identify current directory")?;
        let report = read_report(&self.report)?;
        let processor = if let Some(path) = &self.against_baseline {
            let content = read_file(path)?;
            let baseline: BaselineErrors = serde_json::from_str(&content)
                .with_context(|| format!("`{}` is not a valid baseline file", path.display()))?;
            // Older baselines have no matching mode. A nonempty check report also
            // has no mode, but has complete diagnostic rows rather than baseline rows.
            if baseline.matching_mode.is_none()
                && !baseline.errors.is_empty()
                && serde_json::from_str::<LegacyErrors>(&content).is_ok()
            {
                bail!(
                    "`{}` is a check report; use --against-errors",
                    path.display()
                );
            }
            let mode = baseline.matching_mode.unwrap_or_default();
            BaselineProcessor::from_baseline_errors(baseline, &relative_to, mode)
                .with_context(|| format!("while reading baseline `{}`", path.display()))?
        } else if let Some(path) = &self.against_errors {
            BaselineProcessor::from_legacy_errors(
                read_report(path)?.errors,
                &relative_to,
                self.matching_mode.unwrap_or_default(),
            )
            .with_context(|| format!("while preparing the errors in `{}`", path.display()))?
        } else {
            bail!("expected --against-baseline or --against-errors");
        };
        let report = filter_report(report, &processor, &relative_to)?;
        let has_errors = report
            .errors
            .iter()
            .any(|error| error.severity() == Severity::Error);
        write_report(&report, self.output_format)?;
        Ok(if has_errors {
            CommandExitStatus::UserError
        } else {
            CommandExitStatus::Success
        })
    }
}

fn read_file(path: &Path) -> anyhow::Result<String> {
    fs::read_to_string(path).with_context(|| format!("while reading `{}`", path.display()))
}

fn read_report(path: &Path) -> anyhow::Result<LegacyErrors> {
    serde_json::from_str(&read_file(path)?)
        .with_context(|| format!("`{}` is not valid JSON error output", path.display()))
}

fn filter_report(
    report: LegacyErrors,
    processor: &BaselineProcessor,
    relative_to: &Path,
) -> anyhow::Result<LegacyErrors> {
    let errors = report
        .errors
        .into_iter()
        .filter(|error| !error.is_baselined())
        .collect();
    Ok(LegacyErrors {
        errors: processor.filter_legacy_errors(errors, relative_to)?,
    })
}

/// Print the errors in the saved report at `path` that the current check does not have,
/// and return how many there are.
pub(crate) fn write_live_comparison(
    path: &Path,
    current: &[impl ReportedError + Copy],
    relative_to: &Path,
    matching_mode: BaselineMatchingMode,
    min_severity: Severity,
    output_format: FilterOutputFormat,
) -> anyhow::Result<usize> {
    let report = read_report(path)?;
    let mut rows: Vec<_> = current
        .iter()
        .filter(|e| e.severity() >= min_severity)
        .copied()
        .collect();
    prepare_baseline_rows(&mut rows, matching_mode);
    let processor = BaselineProcessor::from_baseline_errors(
        BaselineErrors::from_errors(relative_to, min_severity, &rows)
            .with_format(matching_mode, BaselineFormat::Full),
        relative_to,
        matching_mode,
    )?;
    let mut report = filter_report(report, &processor, relative_to)?;
    report
        .errors
        .retain(|error| error.severity() >= min_severity);
    write_report(&report, output_format)?;
    Ok(report.errors.len())
}

fn write_report(report: &LegacyErrors, output_format: FilterOutputFormat) -> anyhow::Result<()> {
    let color_choice = stdout().current_choice();
    let mut writer = BufWriter::new(stdout().lock());
    match output_format {
        FilterOutputFormat::Json => serde_json::to_writer_pretty(&mut writer, report)?,
        // A saved report has no source snippets, so text is always one line per error.
        FilterOutputFormat::MinText => {
            let mut renderer = ErrorRenderer::new(&mut writer, color_choice);
            for error in &report.errors {
                renderer.write_legacy(error)?;
            }
        }
        FilterOutputFormat::OmitErrors => {}
    }
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use clap::error::ErrorKind;

    use crate::commands::check::FullCheckArgs;
    use crate::commands::filter_errors::FilterErrorsArgs;

    #[test]
    fn check_does_not_accept_the_old_filter_flag() {
        let result = FullCheckArgs::try_parse_from(["check", "--only-introduced-in=head.json"]);
        assert_eq!(result.unwrap_err().kind(), ErrorKind::UnknownArgument);
    }

    #[test]
    fn requires_exactly_one_comparison_source() {
        let missing = FilterErrorsArgs::try_parse_from(["filter-errors", "head.json"]);
        assert_eq!(
            missing.unwrap_err().kind(),
            ErrorKind::MissingRequiredArgument
        );

        let sources = [
            "--against-current-check",
            "--against-baseline=base.baseline.json",
            "--against-errors=base.json",
        ];
        for (i, first) in sources.iter().enumerate() {
            for second in &sources[i + 1..] {
                let multiple =
                    FilterErrorsArgs::try_parse_from(["filter-errors", "head.json", first, second]);
                assert_eq!(multiple.unwrap_err().kind(), ErrorKind::ArgumentConflict);
            }
        }
    }

    #[test]
    fn does_not_accept_output_formats_that_need_source_code() {
        let result = FilterErrorsArgs::try_parse_from([
            "filter-errors",
            "head.json",
            "--against-current-check",
            "--output-format=sarif",
        ]);
        assert_eq!(result.unwrap_err().kind(), ErrorKind::InvalidValue);
    }

    #[test]
    fn matching_mode_requires_saved_errors() {
        for source in [
            "--against-current-check",
            "--against-baseline=base.baseline.json",
        ] {
            let result = FilterErrorsArgs::try_parse_from([
                "filter-errors",
                "head.json",
                source,
                "--matching-mode=column-ordered",
            ]);
            assert_eq!(result.unwrap_err().kind(), ErrorKind::ArgumentConflict);
        }
    }
}
