use super::*;
use ::sync::sync_activity::{DavStep, Progress};
use ::sync::sync_worker::Transfer;
use gpui_kit::component::{
    Sizable,
    spinner::Spinner,
    stepper::{Stepper, StepperItem},
};

pub(super) fn spinner(p: Palette) -> Spinner {
    Spinner::new().xsmall().color(p.accent.into())
}

pub(crate) struct DavTransferProgress {
    pub(super) direction: Transfer,
    pub(super) result: Option<bool>,
    progress: Option<Progress>,
}

impl DavTransferProgress {
    pub(super) fn new(direction: Transfer) -> Self {
        Self {
            direction,
            result: None,
            progress: None,
        }
    }

    fn step(&self) -> usize {
        if self.result == Some(true) {
            return 6;
        }
        match self
            .progress
            .map_or(DavStep::Connect, |progress| progress.dav_step)
        {
            DavStep::Connect => 0,
            DavStep::VerifyFolder => 1,
            DavStep::ScanLocal | DavStep::ScanCloud => 2,
            DavStep::UploadAssets | DavStep::ReadBatch => 3,
            DavStep::Publish | DavStep::DownloadAssets => 4,
            DavStep::SaveProgress
            | DavStep::ApplyBatch
            | DavStep::RetryAssets
            | DavStep::ImportMarks
            | DavStep::RepairReceipts
            | DavStep::CompactLogs
            | DavStep::Finalize => 5,
        }
    }

    fn stage_key(&self) -> &'static str {
        match self
            .progress
            .map_or(DavStep::Connect, |progress| progress.dav_step)
        {
            DavStep::Connect => "rope.transfer.connect",
            DavStep::VerifyFolder => "rope.transfer.verify",
            DavStep::ScanLocal => "rope.transfer.scan_local",
            DavStep::ScanCloud => "rope.transfer.scan_cloud",
            DavStep::UploadAssets => "rope.transfer.upload_assets",
            DavStep::Publish => "rope.transfer.publish",
            DavStep::ReadBatch => "rope.transfer.read_batch",
            DavStep::DownloadAssets => "rope.transfer.download_assets",
            DavStep::SaveProgress => "rope.transfer.save",
            DavStep::ApplyBatch => "rope.transfer.apply",
            DavStep::RetryAssets => "rope.transfer.retry_assets",
            DavStep::ImportMarks => "rope.transfer.import_marks",
            DavStep::RepairReceipts => "rope.transfer.repair_receipts",
            DavStep::CompactLogs => "rope.transfer.compact_logs",
            DavStep::Finalize => "rope.transfer.finalize",
        }
    }

    pub(super) fn paper(
        &self,
        vertical: bool,
        lang: Lang,
        p: Palette,
        reduced_motion: bool,
    ) -> Div {
        let push = self.direction == Transfer::Push;
        let step = self.step();
        let labels = [
            "rope.transfer.connect",
            "rope.transfer.check_step",
            "rope.transfer.scan_step",
            if push {
                "rope.transfer.files_step"
            } else {
                "rope.transfer.logs_step"
            },
            if push {
                "rope.transfer.logs_step"
            } else {
                "rope.transfer.files_step"
            },
            if push {
                "rope.transfer.save_step"
            } else {
                "rope.transfer.apply_step"
            },
            "rope.transfer.done",
        ];
        let stage = match self.result {
            Some(false) => format!(
                "{} · {}",
                t(lang, "rope.transfer.incomplete"),
                t(lang, self.stage_key())
            ),
            Some(true) => t(lang, "rope.transfer.done").to_owned(),
            None => t(lang, self.stage_key()).to_owned(),
        };
        let detail = self.progress.and_then(|progress| {
            if self.result.is_none()
                && let Some((done, total)) = progress.chunks
            {
                return Some(
                    t(
                        lang,
                        "settings.sync.current_object_done_total_chunks_verified",
                    )
                    .replace("{done}", &done.to_string())
                    .replace("{total}", &total.to_string()),
                );
            }
            let count = if push {
                progress.sent
            } else {
                progress.received
            };
            (count > 0)
                .then(|| t(lang, "rope.transfer.batches").replace("{count}", &count.to_string()))
        });
        div()
            .absolute()
            .top_full()
            .mt(px(4.))
            .w(px(276.))
            .when(vertical, |paper| paper.right_0())
            .when(!vertical, |paper| paper.left_0())
            .rounded(rs(8.))
            .border_1()
            .border_color(p.rope)
            .bg(p.card)
            .shadow_md()
            .px(px(8.))
            .py(px(5.))
            .text_color(p.ink)
            .child(
                Stepper::new("rope-dav-stepper")
                    .xsmall()
                    .disabled(true)
                    .text_center(true)
                    .selected_index(step)
                    .items(labels.map(|key| {
                        StepperItem::new().child(div().text_size(px(9.)).child(t(lang, key)))
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_size(px(10.))
                    .text_color(if self.result == Some(false) {
                        p.accent
                    } else {
                        p.ink_soft
                    })
                    .children((self.result.is_none() && !reduced_motion).then(|| spinner(p)))
                    .child(stage),
            )
            .children(
                detail.map(|text| div().text_size(px(10.)).text_color(p.ink_soft).child(text)),
            )
    }
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn failed_transfer_does_not_advance_stepper_to_done() {
    let mut state = DavTransferProgress::new(Transfer::Pull);
    assert_eq!(state.step(), 0);
    state.progress = Some(Progress {
        transport: Transport::Dav,
        phase: sync_activity::Phase::Pull,
        sent: 0,
        received: 1,
        chunks: None,
        dav_step: DavStep::ReadBatch,
    });
    assert_eq!(state.step(), 3);
    state.result = Some(false);
    assert_eq!(state.step(), 3);
    state.result = Some(true);
    assert_eq!(state.step(), 6);
}

impl LineView {
    pub(super) fn sample_dav_transfer_progress(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                if !view
                    .update(cx, |view, cx| {
                        let Some(state) = view
                            .dav_transfer_progress
                            .as_mut()
                            .filter(|state| state.result.is_none())
                        else {
                            return false;
                        };
                        if let Some(progress) = sync_activity::manual_dav_progress()
                            && state.progress != Some(progress)
                        {
                            state.progress = Some(progress);
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        })
        .detach();
    }
}
