//! Jobs screen: persistent approval inbox first, then every other job with
//! live progress, rate-window labels, and output actions (`specs/07-ui.md`).

use std::cmp::Reverse;

use rune::{El, ScrollSpec, Tx, col, el, icon, row, text};
use rune_kit::glyphs;
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Dialog, Divider, Field, Kit, TextInput,
};
use tuneport_core::{ApprovalReason, DownloadJob, Initiator, JobState};

use crate::state::{AppState, OpError, Toast, confined_output_path};
use crate::theme;

use super::{PAGE_PAD_X, PAGE_PAD_Y, eyebrow, initiator_badge, primary_button, secondary_button};

pub fn view(state: &AppState, k: &Kit, layer: &mut Vec<El>) -> El {
    if state.reject_dialog.is_some() {
        reject_dialog(state, k, layer);
    }

    let pending = state.pending_jobs();
    let header = col()
        .key("jobs-header")
        .w_full()
        .child(eyebrow("Queue & Approvals", k))
        .child(
            text("Download queue")
                .key("jobs-heading")
                .font(theme::display())
                .color(k.c.text_base)
                .mt(10.0),
        )
        .child(
            text(jobs_subtitle(state))
                .key("jobs-subtitle")
                .font(theme::body_lg())
                .color(k.c.text_muted)
                .wrap()
                .mt(6.0),
        );

    let body: El = if state.jobs.is_empty() {
        jobs_empty_state(k)
    } else {
        let mut sections = col().key("jobs-sections").w_full().gap(20.0);
        if !pending.is_empty() {
            sections = sections.child(approval_inbox(&pending, k));
        }
        let queue_count = state.jobs.len() - pending.len();
        if queue_count > 0 {
            sections = sections.child(queue_section(state, k));
        }
        col()
            .key("jobs-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(sections)
    };

    let mut page = col()
        .key("jobs")
        .w_full()
        .h_full()
        .px(PAGE_PAD_X)
        .py(PAGE_PAD_Y)
        .child(header);
    if let Some(status) = &state.executor_status
        && status.rate_limited
    {
        page = page.child(rate_banner(
            status.starts_in_window,
            status.hourly_download_cap,
            k,
        ));
    }
    page.child(body.mt(18.0))
}

fn jobs_subtitle(state: &AppState) -> String {
    if state.jobs.is_empty() {
        return "Nothing has been queued yet — every approved download shows up here.".to_owned();
    }
    let mut pending = 0usize;
    let mut active = 0usize;
    let mut queued = 0usize;
    let mut completed = 0usize;
    let mut failed = 0usize;
    let mut rejected = 0usize;
    for job in &state.jobs {
        match job.state {
            JobState::PendingApproval => pending += 1,
            JobState::Queued => queued += 1,
            JobState::Active => active += 1,
            JobState::Completed { .. } => completed += 1,
            JobState::Failed { .. } => failed += 1,
            JobState::Rejected { .. } => rejected += 1,
        }
    }
    let mut parts = Vec::new();
    if active > 0 {
        parts.push(format!("{active} downloading"));
    }
    if queued > 0 {
        parts.push(format!("{queued} queued"));
    }
    if completed > 0 {
        parts.push(format!("{completed} completed"));
    }
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    if rejected > 0 {
        parts.push(format!("{rejected} rejected"));
    }
    let tail = if parts.is_empty() {
        String::new()
    } else {
        format!(" · {}", parts.join(" · "))
    };
    if pending > 0 {
        format!("{pending} waiting for your approval{tail}")
    } else {
        format!("Everything in the download queue{tail}")
    }
}

fn rate_banner(starts: u64, cap: u32, k: &Kit) -> El {
    let c = &k.c;
    row()
        .key("rate-banner")
        .w_full()
        .mt(14.0)
        .gap(10.0)
        .center_y()
        .px(14.0)
        .py(9.0)
        .radius(k.radius.md)
        .fill(c.warning.bg)
        .border(1.0, c.warning.border)
        .child(
            icon(&glyphs::WARNING, 14.0)
                .color(c.warning.fg)
                .a11y_hidden(),
        )
        .child(
            text(format!(
                "Rate cap reached — {starts} of {cap} starts used in the last hour."
            ))
            .key("rate-banner-text")
            .font(k.ty.ui_medium)
            .color(c.warning.fg),
        )
        .child(el().key("rate-banner-spacer").grow(1.0))
        .child(
            text("Queued jobs wait for the window.")
                .key("rate-banner-note")
                .font(k.ty.small)
                .color(c.text_muted),
        )
}

fn jobs_empty_state(k: &Kit) -> El {
    let c = &k.c;
    col()
        .key("jobs-empty")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .justify_center()
        .child(
            row()
                .key("jobs-empty-row")
                .gap(28.0)
                .center_y()
                .child(
                    col()
                        .key("jobs-empty-glyph")
                        .size(104.0, 104.0)
                        .center()
                        .radius(k.radius.lg)
                        .fill(c.layer_02)
                        .border(1.0, c.border_muted)
                        .child(mini_queue(k)),
                )
                .child(
                    col()
                        .key("jobs-empty-copy")
                        .gap(6.0)
                        .max_w(420.0)
                        .child(
                            text("The queue is quiet.")
                                .key("jobs-empty-title")
                                .font(theme::title())
                                .color(c.text_base),
                        )
                        .child(
                            text("Queue a match or let an agent propose one — every download shows up here the moment it exists, before it starts.")
                                .key("jobs-empty-body")
                                .font(theme::body_lg())
                                .color(c.text_muted)
                                .wrap(),
                        ),
                ),
        )
}

fn mini_queue(k: &Kit) -> El {
    let c = &k.c;
    let line = |width: f32, accent: bool| {
        row()
            .gap(7.0)
            .center_y()
            .child(el().size(5.0, 5.0).radius(2.5).fill(if accent {
                c.bg_accent
            } else {
                c.border_strong
            }))
            .child(el().w(width).h(3.0).radius(1.5).fill(if accent {
                c.text_muted
            } else {
                c.border_strong
            }))
    };
    col()
        .key("mini-queue")
        .gap(7.0)
        .a11y_hidden()
        .child(line(28.0, true))
        .child(line(36.0, false))
        .child(line(20.0, false))
}

fn approval_inbox(pending: &[&DownloadJob], k: &Kit) -> El {
    let c = &k.c;
    let mut list = col()
        .key("approval-inbox")
        .w_full()
        .radius(k.radius.md)
        .fill(c.layer_02)
        .border(1.0, c.border_muted)
        .clip_rounded(k.radius.md);
    for (index, job) in pending.iter().enumerate() {
        if index > 0 {
            list = list.child(Divider::horizontal().build(k));
        }
        list = list.child(approval_row(job, index, k));
    }
    col()
        .key("approval-section")
        .w_full()
        .gap(10.0)
        .child(
            row()
                .key("approval-header")
                .w_full()
                .justify_between()
                .center_y()
                .child(
                    row()
                        .key("approval-header-left")
                        .gap(10.0)
                        .center_y()
                        .child(
                            el().key("approval-rule")
                                .w(18.0)
                                .h(2.0)
                                .radius(1.0)
                                .fill(c.bg_accent),
                        )
                        .child(
                            text("APPROVAL INBOX")
                                .key("approval-label")
                                .font(theme::eyebrow())
                                .color(c.text_muted),
                        ),
                )
                .child(
                    Badge::new(format!("{} waiting", pending.len()))
                        .variant(BadgeVariant::Accent)
                        .mono()
                        .build(k)
                        .key("approval-count"),
                ),
        )
        .child(list)
}

fn approval_row(job: &DownloadJob, index: usize, k: &Kit) -> El {
    let c = &k.c;
    let approve_id = job.id.clone();
    let job_for_dialog = job.clone();
    let reason = approval_reason_label(job.approval_reason);

    let mut copy = col()
        .key("approval-copy")
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(
            row()
                .key("approval-meta")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text(format!("{} — {}", job.artist_name, job.track_name))
                        .key("approval-title")
                        .font(k.ty.ui_medium)
                        .color(c.text_base)
                        .grow(1.0)
                        .min_w(0.0)
                        .truncate(),
                )
                .child(initiator_badge(job.requested_by, k))
                .child(
                    Badge::new(reason)
                        .variant(BadgeVariant::Warning)
                        .build(k)
                        .key("approval-reason"),
                ),
        );
    if let Some(note) = &job.note {
        copy = copy.child(
            row()
                .key("approval-note-row")
                .w_full()
                .gap(8.0)
                .items_start()
                .child(
                    el().key("approval-note-rule")
                        .w(2.0)
                        .h(16.0)
                        .radius(1.0)
                        .fill(c.bg_accent.alpha(0.45)),
                )
                .child(
                    text(note.clone())
                        .key("approval-note")
                        .font(k.ty.small)
                        .color(c.text_muted)
                        .grow(1.0)
                        .min_w(0.0)
                        .wrap(),
                ),
        );
    }

    row()
        .key(format!("approval-{index}"))
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(16.0)
        .center_y()
        .child(copy)
        .child(
            row()
                .key("approval-actions")
                .gap(8.0)
                .shrink()
                .center_y()
                .child(
                    secondary_button("Reject", k)
                        .on_press(move |state: &mut AppState, _tx: &mut Tx| {
                            state.open_reject_dialog(&job_for_dialog)
                        })
                        .build(k)
                        .key(format!("reject-approval-{index}")),
                )
                .child(
                    primary_button("Approve", k)
                        .control_size(ControlSize::Small)
                        .on_press(move |state: &mut AppState, _tx: &mut Tx| {
                            state.approve_job(&approve_id)
                        })
                        .build(k)
                        .key(format!("approve-approval-{index}")),
                ),
        )
}

fn approval_reason_label(reason: Option<ApprovalReason>) -> &'static str {
    match reason {
        Some(ApprovalReason::BatchOverLimit) => "Batch over limit",
        Some(ApprovalReason::ConfidenceBelowFloor) => "Below confidence floor",
        None => "Needs review",
    }
}

fn queue_rank(state: &JobState) -> u8 {
    match state {
        JobState::Active => 0,
        JobState::Queued => 1,
        JobState::Failed { .. } => 2,
        JobState::Rejected { .. } => 3,
        JobState::Completed { .. } => 4,
        JobState::PendingApproval => 5,
    }
}

fn queue_section(state: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let mut ordered: Vec<(usize, &DownloadJob)> = state
        .jobs
        .iter()
        .enumerate()
        .filter(|(_, job)| !matches!(job.state, JobState::PendingApproval))
        .collect();
    ordered.sort_by_key(|(index, job)| (queue_rank(&job.state), Reverse(*index)));

    let mut list = col()
        .key("queue-list")
        .w_full()
        .radius(k.radius.md)
        .fill(c.layer_02)
        .border(1.0, c.border_muted)
        .clip_rounded(k.radius.md);
    for (position, (_, job)) in ordered.iter().enumerate() {
        if position > 0 {
            list = list.child(Divider::horizontal().build(k));
        }
        list = list.child(queue_row(job, state, k));
    }

    col()
        .key("queue-section")
        .w_full()
        .gap(10.0)
        .child(
            row()
                .key("queue-header")
                .w_full()
                .justify_between()
                .center_y()
                .child(
                    row()
                        .key("queue-header-left")
                        .gap(10.0)
                        .center_y()
                        .child(
                            el().key("queue-rule")
                                .w(18.0)
                                .h(2.0)
                                .radius(1.0)
                                .fill(c.border_strong),
                        )
                        .child(
                            text("DOWNLOAD QUEUE")
                                .key("queue-label")
                                .font(theme::eyebrow())
                                .color(c.text_muted),
                        ),
                )
                .child(
                    text(format!("{} jobs", ordered.len()))
                        .key("queue-count")
                        .font(theme::mono_small())
                        .color(c.text_muted),
                ),
        )
        .child(list)
}

fn queue_row(job: &DownloadJob, state: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let initiator = match job.requested_by {
        Initiator::Human => "Human",
        Initiator::Agent => "Agent",
    };
    let label = format!("{} — {}", job.artist_name, job.track_name);
    let waiting = state.waiting_for_rate_window(&job.id);

    let meta: El = match &job.state {
        JobState::Queued if waiting => {
            let (starts, cap) = state
                .executor_status
                .as_ref()
                .map(|status| (status.starts_in_window, status.hourly_download_cap))
                .unwrap_or((0, 0));
            text(format!(
                "Waiting for rate window · {starts} of {cap} starts used this hour"
            ))
            .key("job-meta")
            .font(k.ty.small)
            .color(c.warning.fg)
            .truncate()
        }
        JobState::Queued => text(format!("{initiator} · queued, waiting for a free slot"))
            .key("job-meta")
            .font(k.ty.small)
            .color(c.text_muted)
            .truncate(),
        JobState::Active => {
            let fraction = f32::from(job.progress.min(100)) / 100.0;
            row()
                .key("job-progress")
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    text(initiator)
                        .key("job-initiator")
                        .font(theme::mono_small())
                        .color(c.text_muted),
                )
                .child(
                    row()
                        .key("progress-track")
                        .grow(1.0)
                        .h(4.0)
                        .radius(2.0)
                        .fill(c.border_muted)
                        .clip_rounded(2.0)
                        .child(
                            el().key("progress-fill")
                                .h_full()
                                .radius(2.0)
                                .fill(c.bg_accent)
                                .w_frac(fraction),
                        ),
                )
                .child(
                    text(format!("{}%", job.progress))
                        .key("job-percent")
                        .font(theme::mono_small())
                        .color(c.text_base)
                        .w(34.0),
                )
        }
        JobState::Completed { .. } => text(format!("{initiator} · {}", job.filename))
            .key("job-meta")
            .font(theme::mono_small())
            .color(c.text_muted)
            .truncate(),
        JobState::Failed { reason } => text(format!("{initiator} · {reason}"))
            .key("job-meta")
            .font(k.ty.small)
            .color(c.danger.fg)
            .truncate(),
        JobState::Rejected { reason } => text(format!("{initiator} · Rejected: {reason}"))
            .key("job-meta")
            .font(k.ty.small)
            .color(c.text_muted)
            .truncate(),
        JobState::PendingApproval => text(format!("{initiator} · waiting for approval"))
            .key("job-meta")
            .font(k.ty.small)
            .color(c.text_muted),
    };

    let status: El = match &job.state {
        JobState::Queued if waiting => Badge::new("Waiting for rate window")
            .variant(BadgeVariant::Warning)
            .a11y_label("Waiting for rate window")
            .build(k)
            .key("job-status"),
        JobState::Queued => Badge::new("Queued")
            .variant(BadgeVariant::Neutral)
            .build(k)
            .key("job-status"),
        JobState::Active => Badge::new("Downloading")
            .variant(BadgeVariant::Neutral)
            .colors(
                c.bg_accent.alpha(0.14),
                c.text_accent,
                Some(c.bg_accent.alpha(0.38)),
            )
            .build(k)
            .key("job-status"),
        JobState::Completed { .. } => {
            let job_for_open = job.clone();
            let open = Button::new("Open file")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Small)
                .on_press(move |state: &mut AppState, tx: &mut Tx| {
                    open_output(state, &job_for_open, tx)
                })
                .build(k)
                .key(format!("open-output-{}", job.id));
            row()
                .key("job-completed-actions")
                .gap(8.0)
                .shrink()
                .center_y()
                .child(
                    Badge::new("Completed")
                        .variant(BadgeVariant::Success)
                        .build(k)
                        .key("job-status"),
                )
                .child(open)
        }
        JobState::Failed { .. } => Badge::new("Failed")
            .variant(BadgeVariant::Danger)
            .build(k)
            .key("job-status"),
        JobState::Rejected { .. } => Badge::new("Rejected")
            .variant(BadgeVariant::Neutral)
            .build(k)
            .key("job-status"),
        JobState::PendingApproval => Badge::new("Pending approval")
            .variant(BadgeVariant::Warning)
            .build(k)
            .key("job-status"),
    };

    row()
        .key(format!("job-{}", job.id))
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(14.0)
        .center_y()
        .child(
            col()
                .key("job-copy")
                .grow(1.0)
                .min_w(0.0)
                .gap(3.0)
                .child(
                    text(label)
                        .key("job-title")
                        .font(k.ty.ui_medium)
                        .color(c.text_base)
                        .truncate(),
                )
                .child(meta),
        )
        .child(status)
}

fn open_output(state: &mut AppState, job: &DownloadJob, tx: &mut Tx) {
    match confined_output_path(&state.config.music_dir, job) {
        Ok(path) => {
            if let Err(error) = tx.open_path(&path) {
                let error = OpError::new("Could not open output", error.to_string());
                state.toast = Some(Toast::error(&error));
            }
        }
        Err(error) => {
            state.toast = Some(Toast::error(&error));
        }
    }
}

fn reject_dialog(state: &AppState, k: &Kit, layer: &mut Vec<El>) {
    let Some(dialog) = &state.reject_dialog else {
        return;
    };
    let c = &k.c;
    let track_label = dialog.track_label.clone();
    let error = dialog.error.clone();
    let has_error = error.is_some();

    let reason_field = TextInput::new(&state.reject_reason)
        .label("Rejection reason")
        .placeholder("e.g. Live version — not the studio track")
        .width(None)
        .invalid(has_error)
        .on_edit(|state: &mut AppState| &mut state.reject_reason)
        .on_submit(|state: &mut AppState, _tx: &mut Tx| state.confirm_reject())
        .build(k)
        .key("reject-reason");

    let mut body = col()
        .key("reject-body")
        .w_full()
        .gap(12.0)
        .child(
            text(format!("Reject “{track_label}”?"))
                .key("reject-track")
                .font(k.ty.ui_medium)
                .color(c.text_base)
                .wrap(),
        )
        .child(
            text("This proposal won't be queued. Your reason is kept in the audit log.")
                .key("reject-explainer")
                .font(k.ty.small)
                .color(c.text_muted)
                .wrap(),
        )
        .child(
            Field::new()
                .label("Reason")
                .control(reason_field)
                .error_opt(error.as_deref())
                .build(k),
        );
    body = body.child(
        row()
            .key("reject-actions")
            .w_full()
            .gap(8.0)
            .justify_end()
            .mt(4.0)
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Small)
                    .on_press(|state: &mut AppState, _tx: &mut Tx| state.cancel_reject_dialog())
                    .build(k)
                    .key("reject-cancel"),
            )
            .child(
                Button::new("Reject download")
                    .variant(ButtonVariant::Danger)
                    .control_size(ControlSize::Small)
                    .on_press(|state: &mut AppState, _tx: &mut Tx| state.confirm_reject())
                    .build(k)
                    .key("reject-confirm"),
            ),
    );

    Dialog::new("reject-dialog", "Reject download")
        .width(440.0)
        .fit()
        .open(true)
        .on_close(|state: &mut AppState| state.cancel_reject_dialog())
        .child(body)
        .build(k, layer);
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuneport_core::{ProposedItem, Queue, QueueConfig, Store};

    fn sample_job(id: &str, state: JobState) -> DownloadJob {
        let item = ProposedItem {
            video_id: "jNQXAC9IVRw".into(),
            track_name: "Song".into(),
            artist_name: "Artist".into(),
            all_artists: vec!["Artist".into()],
            use_artist_in_filename: true,
            confidence: Some(90),
        };
        DownloadJob {
            id: id.into(),
            video_id: item.video_id,
            track_name: item.track_name,
            artist_name: item.artist_name,
            all_artists: item.all_artists,
            use_artist_in_filename: true,
            filename: "Artist - Song.mp3".into(),
            requested_by: Initiator::Human,
            note: None,
            approval_reason: None,
            state,
            progress: 0,
            created_at: "2026-12-19T00:00:00.000Z".into(),
            updated_at: "2026-12-19T00:00:01.000Z".into(),
        }
    }

    #[test]
    fn queue_rows_sort_live_work_before_terminal_history() {
        let mut state = AppState::new();
        state.jobs = vec![
            sample_job(
                "completed",
                JobState::Completed {
                    output_path: "music/Artist - Song.mp3".into(),
                },
            ),
            sample_job(
                "rejected",
                JobState::Rejected {
                    reason: "no".into(),
                },
            ),
            sample_job("active", JobState::Active),
            sample_job("queued", JobState::Queued),
        ];
        let mut ordered: Vec<(usize, &DownloadJob)> = state
            .jobs
            .iter()
            .enumerate()
            .filter(|(_, job)| !matches!(job.state, JobState::PendingApproval))
            .collect();
        ordered.sort_by_key(|(index, job)| (queue_rank(&job.state), Reverse(*index)));
        let ids: Vec<&str> = ordered.iter().map(|(_, job)| job.id.as_str()).collect();
        assert_eq!(ids, vec!["active", "queued", "rejected", "completed"]);
    }

    #[test]
    fn approved_jobs_leave_the_inbox_and_become_queue_rows() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = Store::open(dir.path().join("jobs.db")).expect("store");
        let queue = Queue::open(store, QueueConfig::with_music_dir(dir.path().join("music")))
            .expect("queue");
        let item = ProposedItem {
            video_id: "RateLim0001".into(),
            track_name: "Low Tide".into(),
            artist_name: "Mira Vale".into(),
            all_artists: vec!["Mira Vale".into()],
            use_artist_in_filename: true,
            confidence: Some(30),
        };
        let outcomes = queue
            .propose(vec![item], Initiator::Human, None)
            .expect("propose");
        let job_id = match &outcomes[0] {
            tuneport_core::ProposalOutcome::PendingApproval { job_id, .. } => job_id.clone(),
            other => panic!("expected pending approval, got {other:?}"),
        };
        let mut state = AppState::new();
        state.jobs = queue.list(tuneport_core::JobFilter::All).expect("list");
        assert_eq!(state.pending_approvals(), 1);
        queue.approve(&job_id).expect("approve");
        state.jobs = queue.list(tuneport_core::JobFilter::All).expect("list");
        assert_eq!(state.pending_approvals(), 0);
        assert!(matches!(state.jobs[0].state, JobState::Queued));
    }

    #[test]
    fn confirmation_messages_keep_operation_context_for_open_errors() {
        let job = sample_job("queued-only", JobState::Queued);
        let error = confined_output_path(std::path::Path::new("music"), &job)
            .expect_err("queued job cannot open output");
        let toast = Toast::error(&error);
        assert_eq!(toast.title, "Could not open output");
        assert!(toast.detail.unwrap().contains("not completed"));
    }
}
