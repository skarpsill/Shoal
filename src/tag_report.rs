//! Human-readable and machine-readable reports for [`crate::tag_repair`].
//!
//! This module is independent of egui and IO. The GUI uses the grouping /
//! summary helpers, while the headless CLI can use the diff, table and JSON
//! formatters.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::tag_repair::{Confidence, FieldChange, FileScan, RepairPlan, ScanStatus, ScanSummary};

/// Options for human-readable text report rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiffOptions {
    pub relative_paths: bool,
    pub show_unchanged: bool,
    pub color: bool,
    pub width: usize,
}

impl Default for DiffOptions {
    fn default() -> Self {
        Self {
            relative_paths: false,
            show_unchanged: false,
            color: false,
            width: 0,
        }
    }
}

/// Group scan items by their relative directory, preserving path order.
pub fn group_by_directory(items: &[FileScan]) -> Vec<(PathBuf, Vec<&FileScan>)> {
    let mut groups: BTreeMap<PathBuf, Vec<&FileScan>> = BTreeMap::new();
    for item in items {
        groups.entry(item.directory.clone()).or_default().push(item);
    }
    groups.into_iter().collect()
}

/// Stable report name for a scan status.
pub fn status_report_name(status: ScanStatus) -> &'static str {
    status.as_str()
}

/// Stable report name for a confidence value.
pub fn confidence_report_name(confidence: Confidence) -> &'static str {
    confidence.as_str()
}

/// Human-readable field name including language/description qualifiers.
pub fn field_display_name(change: &FieldChange) -> String {
    let mut label = change.field.clone();
    let mut qualifiers = Vec::new();
    if let Some(language) = &change.language {
        qualifiers.push(language.clone());
    }
    if !change.description.is_empty() {
        qualifiers.push(change.description.clone());
    }
    if !qualifiers.is_empty() {
        label.push_str(&format!(" [{}]", qualifiers.join(", ")));
    }
    label
}

/// First `field: before → after` summary for compact file lists.
pub fn first_change_summary(item: &FileScan) -> String {
    let Some(change) = item.changes.first() else {
        return String::new();
    };
    format!(
        "{}: {} → {}",
        field_display_name(change),
        change.before,
        change.after
    )
}

/// Path shown in a report. With `relative_paths`, both root and relative path
/// remain visible so files can never be confused by a short basename alone.
pub fn display_path(item: &FileScan, relative_paths: bool) -> String {
    if relative_paths {
        if item.relative_path.as_os_str().is_empty() {
            item.root.display().to_string()
        } else {
            format!("{} / {}", item.root.display(), item.relative_path.display())
        }
    } else {
        item.absolute_path.display().to_string()
    }
}

/// Pretty versioned JSON report for a scan plan.
pub fn format_json(plan: &RepairPlan) -> Result<String, serde_json::Error> {
    plan.to_json()
}

/// Multi-line human-readable diff grouped by directory.
pub fn format_diff(plan: &RepairPlan, options: &DiffOptions) -> String {
    let mut out = String::new();
    for (directory, items) in group_by_directory(&plan.items) {
        let full_directory = items
            .first()
            .map(|item| {
                if item.directory.as_os_str().is_empty() {
                    item.root.display().to_string()
                } else {
                    item.root.join(&item.directory).display().to_string()
                }
            })
            .unwrap_or_else(|| directory.display().to_string());
        append_wrapped(
            &mut out,
            &format!("== {full_directory} =="),
            options.width,
            "",
            &ansi(
                options.color,
                "\x1b[1;36m",
                &format!("== {full_directory} =="),
            ),
        );
        for item in items {
            if item.status == ScanStatus::Unchanged && !options.show_unchanged {
                continue;
            }
            let path = display_path(item, options.relative_paths);
            let status = status_report_name(item.status);
            let colored_path = ansi(options.color, status_color(item.status), &path);
            append_wrapped(
                &mut out,
                &format!("[{status}] {path}"),
                options.width,
                "  ",
                &format!("[{status}] {colored_path}"),
            );
            let tag = item.tag.as_deref().unwrap_or("—");
            let detected = item.detected_encoding.as_deref().unwrap_or("—");
            let confidence = confidence_report_name(item.confidence);
            append_wrapped(
                &mut out,
                &format!(
                    "  tag: {tag} | detected: {detected} | confidence: {confidence} | status: {status}"
                ),
                options.width,
                "    ",
                &format!(
                    "  tag: {tag} | detected: {detected} | confidence: {confidence} | status: {status}"
                ),
            );
            for change in &item.changes {
                let label = field_display_name(change);
                let plain = format!("  {label}: {} → {}", change.before, change.after);
                let colored = format!(
                    "  {label}: {} → {}",
                    ansi(options.color, "\x1b[31m", &change.before),
                    ansi(options.color, "\x1b[32m", &change.after)
                );
                append_wrapped(&mut out, &plain, options.width, "      ", &colored);
            }
            if let Some(reason) = &item.reason {
                append_wrapped(
                    &mut out,
                    &format!("  reason: {reason}"),
                    options.width,
                    "    ",
                    &format!("  reason: {reason}"),
                );
            }
            if let Some(error) = &item.error {
                append_wrapped(
                    &mut out,
                    &format!("  error: {error}"),
                    options.width,
                    "    ",
                    &format!("  error: {error}"),
                );
            }
            for warning in &item.warnings {
                append_wrapped(
                    &mut out,
                    &format!("  warning: {warning}"),
                    options.width,
                    "    ",
                    &format!("  warning: {warning}"),
                );
            }
            out.push('\n');
        }
    }
    out
}

/// Compact tabular rows for scripts and terminal previews.
pub fn format_table(plan: &RepairPlan, options: &DiffOptions) -> String {
    let mut out = String::from("status | encoding | path | field | before | after\n");
    for item in &plan.items {
        if item.status == ScanStatus::Unchanged && !options.show_unchanged {
            continue;
        }
        let status = status_report_name(item.status);
        let encoding = item.detected_encoding.as_deref().unwrap_or("—");
        let path = display_path(item, options.relative_paths);
        if item.changes.is_empty() {
            let detail = item
                .reason
                .as_deref()
                .or(item.error.as_deref())
                .unwrap_or("");
            out.push_str(&format!(
                "{status} | {encoding} | {path} | {detail} |  | \n"
            ));
            continue;
        }
        for change in &item.changes {
            out.push_str(&format!(
                "{status} | {encoding} | {path} | {} | {} | {}\n",
                field_display_name(change),
                single_line(&change.before),
                single_line(&change.after)
            ));
        }
    }
    out
}

/// One-line summary counters (also serialisable in the JSON shape).
pub fn summary_line(summary: &ScanSummary) -> String {
    format!(
        "scanned={} candidates={} unchanged={} needs_review={} skipped={} errors={} applied={}",
        summary.scanned,
        summary.candidates,
        summary.unchanged,
        summary.needs_review,
        summary.skipped,
        summary.errors,
        summary.applied
    )
}

fn single_line(value: &str) -> String {
    value
        .chars()
        .map(|ch| match ch {
            '\n' => ' ',
            '\r' => ' ',
            other => other,
        })
        .collect()
}

fn ansi(enabled: bool, code: &str, value: &str) -> String {
    if enabled {
        format!("{code}{value}\x1b[0m")
    } else {
        value.to_string()
    }
}

fn status_color(status: ScanStatus) -> &'static str {
    match status {
        ScanStatus::Candidate => "\x1b[33m",
        ScanStatus::NeedsReview => "\x1b[36m",
        ScanStatus::Error => "\x1b[31m",
        ScanStatus::Skipped => "\x1b[90m",
        ScanStatus::Unchanged => "\x1b[32m",
    }
}

fn append_wrapped(out: &mut String, plain: &str, width: usize, indent: &str, rendered: &str) {
    if width == 0 || plain.chars().count() <= width {
        out.push_str(rendered);
        out.push('\n');
        return;
    }
    // Preserve the full text; only insert visual line breaks. Colored output
    // is emitted plain when wrapping to avoid breaking ANSI sequences.
    let mut line = String::new();
    let mut count = 0usize;
    for ch in plain.chars() {
        if count >= width && ch == ' ' {
            out.push_str(&line);
            out.push('\n');
            line.clear();
            line.push_str(indent);
            count = indent.chars().count();
            continue;
        }
        line.push(ch);
        count += 1;
        if count >= width {
            out.push_str(&line);
            out.push('\n');
            line.clear();
            line.push_str(indent);
            count = indent.chars().count();
        }
    }
    if line.chars().count() > indent.chars().count() {
        out.push_str(&line);
        out.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tag_repair::{FileScan, RepairPlan, ScanSummary};
    use crate::tagging::TagFormat;

    fn item(dir: &str, name: &str, status: ScanStatus, changes: Vec<FieldChange>) -> FileScan {
        let root = PathBuf::from("/music");
        let relative = PathBuf::from(dir).join(name);
        FileScan {
            root: root.clone(),
            absolute_path: root.join(&relative),
            relative_path: relative,
            directory: PathBuf::from(dir),
            format: TagFormat::Mp3,
            tag: Some("ID3v2.3".into()),
            detected_encoding: Some("windows-1251".into()),
            confidence: Confidence::High,
            status,
            changes,
            warnings: Vec::new(),
            reason: None,
            error: None,
            file_stamp: None,
        }
    }

    #[test]
    fn diff_groups_by_directory_and_keeps_full_paths_and_changes() {
        let plan = RepairPlan {
            roots: vec![PathBuf::from("/music")],
            summary: ScanSummary::default(),
            cancelled: false,
            items: vec![
                item(
                    "Кино/Группа крови",
                    "01.mp3",
                    ScanStatus::Candidate,
                    vec![FieldChange {
                        field: "title".into(),
                        before: "Ãðóïïà êðîâè".into(),
                        after: "Группа крови".into(),
                        language: None,
                        description: String::new(),
                    }],
                ),
                item("Unknown", "02.mp3", ScanStatus::NeedsReview, Vec::new()),
            ],
        };
        let diff = format_diff(&plan, &DiffOptions::default());
        assert!(diff.contains(&format!(
            "== {} ==",
            plan.items[0].root.join(&plan.items[0].directory).display()
        )));
        assert!(diff.contains(&plan.items[0].absolute_path.display().to_string()));
        assert!(diff.contains("title: Ãðóïïà êðîâè → Группа крови"));
        assert!(diff.contains(&plan.items[1].absolute_path.display().to_string()));
        assert!(!diff.contains("\x1b["));
        let colored = format_diff(
            &plan,
            &DiffOptions {
                color: true,
                ..DiffOptions::default()
            },
        );
        assert!(colored.contains("\x1b["));
    }

    #[test]
    fn long_values_wrap_without_losing_text_and_table_is_single_line() {
        let long_before = "очень-длинное-значение-".repeat(20);
        let long_after = "исправленное-значение-".repeat(20);
        let plan = RepairPlan {
            roots: vec![PathBuf::from("/music")],
            summary: ScanSummary::default(),
            cancelled: false,
            items: vec![item(
                "dir with a long name",
                "track.mp3",
                ScanStatus::Candidate,
                vec![FieldChange {
                    field: "title".into(),
                    before: long_before.clone(),
                    after: long_after.clone(),
                    language: None,
                    description: String::new(),
                }],
            )],
        };
        let diff = format_diff(
            &plan,
            &DiffOptions {
                width: 48,
                ..DiffOptions::default()
            },
        );
        assert!(diff.contains("title:"));
        let compact: String = diff.lines().map(str::trim).collect::<Vec<_>>().join("");
        assert!(compact.contains(&long_before));
        assert!(compact.contains(&long_after));
        let table = format_table(&plan, &DiffOptions::default());
        for line in table.lines() {
            assert_eq!(line.matches(" | ").count(), 5, "{line}");
        }
        assert!(table.contains(&plan.items[0].absolute_path.display().to_string()));
    }

    #[test]
    fn json_report_keeps_paths_and_changes() {
        let plan = RepairPlan {
            roots: vec![PathBuf::from("/music")],
            summary: ScanSummary::default(),
            cancelled: false,
            items: vec![item(
                "Альбом",
                "01.mp3",
                ScanStatus::Candidate,
                vec![FieldChange {
                    field: "artist".into(),
                    before: "Êèíî".into(),
                    after: "Кино".into(),
                    language: None,
                    description: String::new(),
                }],
            )],
        };
        let json = format_json(&plan).unwrap();
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(value["roots"][0], "/music");
        assert_eq!(
            value["items"][0]["relative_path"],
            PathBuf::from("Альбом").join("01.mp3").to_str().unwrap()
        );
        assert_eq!(value["items"][0]["directory"], "Альбом");
        assert_eq!(value["items"][0]["changes"][0]["field"], "artist");
    }
}
