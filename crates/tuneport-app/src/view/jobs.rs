//! Jobs screen scaffold. M6a renders the pending-approval inbox read-only from
//! real core jobs (initiator, proposal note, gate reason); M6b adds the full
//! job list per state, approve/reject actions, live progress, and file reveal.

use rune::{El, col, el, row, text};
use rune_kit::{Badge, BadgeVariant, Kit};
use tuneport_core::{ApprovalReason, DownloadJob, Initiator};

use crate::state::AppState;
use crate::theme;

pub fn view(state: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let pending: Vec<&DownloadJob> = state
        .jobs
        .iter()
        .filter(|job| matches!(&job.state, tuneport_core::JobState::PendingApproval))
        .collect();

    let heading = if pending.is_empty() {
        "No jobs yet".to_owned()
    } else {
        format!("{} waiting for your approval", pending.len())
    };
    let subtitle = if pending.is_empty() {
        "Queued downloads show up here the moment they exist."
    } else {
        "Agent-proposed downloads wait here until a person reviews them."
    };

    let mut body = col().w_full().gap(0.0);
    if !pending.is_empty() {
        let mut list = col().key("approval-list").w_full().gap(8.0).mt(24.0);
        for job in pending {
            list = list.child(approval_card(job, k));
        }
        body = body.child(list);
    }

    col()
        .key("jobs")
        .w_full()
        .h_full()
        .px(48.0)
        .py(40.0)
        .items_center()
        .child(
            col()
                .key("jobs-content")
                .w_full()
                .max_w(820.0)
                .child(
                    row()
                        .key("jobs-eyebrow")
                        .gap(10.0)
                        .center_y()
                        .child(
                            el().key("jobs-rule")
                                .w(22.0)
                                .h(2.0)
                                .radius(1.0)
                                .fill(c.bg_accent),
                        )
                        .child(
                            text("APPROVAL INBOX")
                                .font(theme::eyebrow())
                                .color(c.text_muted),
                        ),
                )
                .child(
                    text(heading)
                        .key("jobs-heading")
                        .font(theme::display())
                        .color(c.text_base)
                        .wrap()
                        .mt(14.0),
                )
                .child(
                    text(subtitle)
                        .key("jobs-subtitle")
                        .font(theme::body_lg())
                        .color(c.text_muted)
                        .wrap()
                        .mt(8.0),
                )
                .child(body),
        )
}

fn approval_card(job: &DownloadJob, k: &Kit) -> El {
    let c = &k.c;
    let initiator = match job.requested_by {
        Initiator::Human => "Human",
        Initiator::Agent => "Agent",
    };
    let reason = match job.approval_reason {
        Some(ApprovalReason::BatchOverLimit) => "Batch over limit",
        Some(ApprovalReason::ConfidenceBelowFloor) => "Below confidence floor",
        None => "Needs review",
    };

    let mut details = col()
        .key("job-details")
        .grow(1.0)
        .min_w(0.0)
        .gap(3.0)
        .child(
            text(format!("{} — {}", job.artist_name, job.track_name))
                .key("job-title")
                .font(k.ty.ui_medium)
                .color(c.text_base)
                .truncate(),
        );
    if let Some(note) = &job.note {
        details = details.child(
            text(note.clone())
                .key("job-note")
                .font(k.ty.small)
                .color(c.text_muted)
                .wrap(),
        );
    }

    row()
        .key(format!("job-{}", job.id))
        .w_full()
        .gap(16.0)
        .py(12.0)
        .px(14.0)
        .radius(k.radius.md)
        .fill(c.layer_02)
        .border(1.0, c.border_muted)
        .child(details)
        .child(
            col()
                .key("job-meta")
                .gap(6.0)
                .items_end()
                .child(
                    Badge::new(initiator)
                        .variant(BadgeVariant::Neutral)
                        .build(k)
                        .key("job-initiator"),
                )
                .child(
                    Badge::new(reason)
                        .variant(BadgeVariant::Warning)
                        .build(k)
                        .key("job-reason"),
                ),
        )
}
