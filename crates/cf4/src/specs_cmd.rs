//! Native Specs CLI/MCP command and reply rendering seam (`[NS-02]`, `[NS-04]` — Stream B seam).
//!
//! `render.rs` delegates `BoardReply::NativeSpecs`, `BoardReply::NativeSpec`, and
//! `BoardReply::NativeSpecExport` here, giving Stream B an isolated module for CLI/MCP Native
//! Specs commands and formatting without merge conflicts in `render.rs` or Stream A files.

use std::fmt::Write as _;

use cf_proto::{NativeSpecSummary, NativeSpecView, SpecExportBundle};

/// Renders a list of Native Spec summaries for plain-text CLI/MCP output.
pub fn render_specs_list(specs: &[NativeSpecSummary]) -> String {
    if specs.is_empty() {
        return "No specs in this project.\n".to_owned();
    }
    let mut out = String::new();
    for spec in specs {
        let _ = writeln!(
            out,
            "{}  [{} · {}]  {}  ({}/{} criteria, {}/{} tasks)",
            spec.slug,
            spec.status.word(),
            spec.priority.word(),
            spec.title,
            spec.progress.criteria_accepted,
            spec.progress.criteria_total,
            spec.progress.tasks_finished,
            spec.progress.tasks_total,
        );
    }
    out
}

/// Renders one Native Spec detail view for plain-text CLI/MCP output.
pub fn render_spec_view(spec: &NativeSpecView) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{} — {} [{} · {}]", spec.slug, spec.title, spec.status.word(), spec.priority.word());
    if !spec.objective.trim().is_empty() {
        let _ = writeln!(out, "Objective: {}", spec.objective.trim());
    }
    if !spec.criteria.is_empty() {
        let _ = writeln!(out, "Criteria:");
        for c in &spec.criteria {
            let mark = if c.accepted && !c.needs_recheck { "x" } else { " " };
            let recheck = if c.needs_recheck { " [recheck]" } else { "" };
            let _ = writeln!(out, "  [{mark}] ({}) {}{recheck}", c.seq, c.text);
        }
    }
    if !spec.blind_projected {
        if !spec.linked_tasks.is_empty() {
            let _ = writeln!(out, "Linked tasks: {}", spec.linked_tasks.len());
        }
        if !spec.linked_memory.is_empty() {
            let _ = writeln!(out, "Linked memory: {}", spec.linked_memory.len());
        }
    }
    out
}

/// Renders a portable Native Spec export bundle summary for plain-text CLI/MCP output.
pub fn render_spec_export(bundle: &SpecExportBundle) -> String {
    let mut out = format!(
        "Exported {} spec(s) from {} ({} file(s)).\n",
        bundle.spec_count,
        bundle.project_slug,
        bundle.files.len()
    );
    for file in &bundle.files {
        let _ = writeln!(out, "  {}", file.path);
    }
    for warning in &bundle.warnings {
        let _ = writeln!(out, "Warning: {warning}");
    }
    out
}

#[cfg(test)]
mod tests {
    use cf_proto::{
        BrowserAction, BrowserDiagnosticKind, BrowserTarget, NativeSpecPriority, NativeSpecStatus, SpecCriterionView,
        SpecExportFile, SpecProgressView,
    };

    use super::*;

    #[test]
    fn renders_native_spec_replies_and_gates_capabilities() {
        assert_eq!(render_specs_list(&[]), "No specs in this project.\n");
        let view = NativeSpecView {
            slug: "native-specs".into(),
            title: "Native Specs".into(),
            status: NativeSpecStatus::Active,
            priority: NativeSpecPriority::High,
            objective: "Host-stored specs".into(),
            body_md: String::new(),
            milestones: Vec::new(),
            criteria: vec![SpecCriterionView {
                seq: 1,
                text: "Isolated per project".into(),
                accepted: true,
                accepted_by: Some("chief".into()),
                accepted_at_ms: Some(10),
                needs_recheck: false,
                updated_at_ms: 10,
            }],
            linked_tasks: Vec::new(),
            linked_memory: Vec::new(),
            progress: SpecProgressView { criteria_total: 1, criteria_accepted: 1, ..SpecProgressView::default() },
            created_at_ms: 1,
            updated_at_ms: 10,
            blind_projected: false,
        };
        let rendered = render_spec_view(&view);
        assert!(rendered.contains("native-specs — Native Specs [active · high]"));
        assert!(rendered.contains("[x] (1) Isolated per project"));

        let exported = render_spec_export(&SpecExportBundle {
            project_slug: "demo".into(),
            exported_at_ms: 10,
            spec_count: 1,
            files: vec![SpecExportFile { path: "native-specs/SPEC.md".into(), content: "# Native Specs".into() }],
            warnings: Vec::new(),
        });
        assert!(exported.contains("Exported 1 spec(s) from demo (1 file(s))."));

        let spec_needs = crate::needs_of(&cf_proto::BoardCall::NativeSpecList { status: None });
        assert_eq!(spec_needs.len(), 1);
        assert_eq!(spec_needs[0].capability, cf_proto::NATIVE_SPECS_CAPABILITY);

        let browser_needs = crate::needs_of(&cf_proto::BoardCall::BrowserRun {
            target: BrowserTarget::Isolated,
            action: BrowserAction::Inspect,
        });
        assert_eq!(browser_needs.len(), 1);
        assert_eq!(browser_needs[0].capability, cf_proto::BROWSER_USE_CAPABILITY);

        let diag_needs = crate::needs_of(&cf_proto::BoardCall::BrowserDiagnose {
            target: BrowserTarget::Isolated,
            kind: BrowserDiagnosticKind::InternalTraceMetrics,
            url: None,
        });
        assert_eq!(diag_needs.len(), 1);
        assert_eq!(diag_needs[0].capability, cf_proto::BROWSER_USE_CAPABILITY);
    }
}
