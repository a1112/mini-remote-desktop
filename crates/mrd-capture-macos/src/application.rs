use super::{
    display_scale, is_user_window, pixel_dimensions_for_scale, shareable_content_for_windows,
};
use core_graphics::display::CGDisplay;
use mrd_pipeline_core::PipelineError;
use screencapturekit::prelude::{SCContentFilter, SCShareableContent};
use std::{
    collections::BTreeMap,
    mem::{size_of, MaybeUninit},
};

#[derive(Debug)]
pub struct MacosApplicationCaptureTarget {
    pub display_id: u32,
    pub pid: i32,
    pub started_us: u64,
    pub name: String,
    pub bundle_identifier: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Application {
    pub display_id: u32,
    pid: i32,
    started_us: u64,
}

fn process_start(pid: i32) -> Option<u64> {
    if pid <= 0 {
        return None;
    }
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let len = size_of::<libc::proc_bsdinfo>() as i32;
    // libproc writes this fixed-size structure for a live, accessible process.
    let size = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            len,
        )
    };
    if size != len {
        return None;
    }
    let info = unsafe { info.assume_init() };
    if info.pbi_pid != pid as u32 || info.pbi_status == libc::SZOMB {
        return None;
    }
    info.pbi_start_tvsec
        .checked_mul(1_000_000)?
        .checked_add(info.pbi_start_tvusec)
}

impl Application {
    pub fn new(display_id: u32, pid: i32, started_us: u64) -> Result<Self, PipelineError> {
        let app = Self {
            display_id,
            pid,
            started_us,
        };
        app.ensure_running()?;
        Ok(app)
    }

    pub fn ensure_running(self) -> Result<(), PipelineError> {
        if self.display_id == 0
            || !CGDisplay::new(self.display_id).is_active()
            || process_start(self.pid) != Some(self.started_us)
        {
            return Err(PipelineError::message(
                "selected application instance or display is no longer available",
            ));
        }
        Ok(())
    }

    pub fn filter(self, content: &SCShareableContent) -> Result<SCContentFilter, PipelineError> {
        let display = content
            .displays()
            .into_iter()
            .find(|d| d.display_id() == self.display_id)
            .ok_or_else(|| PipelineError::message("selected application display is unavailable"))?;
        let app = content
            .applications()
            .into_iter()
            .find(|a| a.process_id() == self.pid)
            .ok_or_else(|| PipelineError::message("selected application is no longer shareable"))?;
        self.ensure_running()?;
        Ok(SCContentFilter::create()
            .with_display(&display)
            .with_including_applications(&[&app], &[])
            .build())
    }
}

// List each running application once per display on which it has a shareable window.
pub fn enumerate_application_capture_targets(
) -> Result<Vec<MacosApplicationCaptureTarget>, PipelineError> {
    let content = shareable_content_for_windows()?;
    let displays = content.displays();
    let mut targets = BTreeMap::new();
    for window in content.windows().into_iter().filter(is_user_window) {
        let Some(app) = window.owning_application() else {
            continue;
        };
        let pid = app.process_id();
        let frame = window.frame();
        for display in &displays {
            let rect = display.frame();
            if frame.x >= rect.max_x()
                || frame.max_x() <= rect.x
                || frame.y >= rect.max_y()
                || frame.max_y() <= rect.y
            {
                continue;
            }
            let std::collections::btree_map::Entry::Vacant(entry) =
                targets.entry((display.display_id(), pid))
            else {
                continue;
            };
            let Some(started_us) = process_start(pid) else {
                continue;
            };
            let (width, height) =
                pixel_dimensions_for_scale(rect.width, rect.height, display_scale(display));
            entry.insert(MacosApplicationCaptureTarget {
                display_id: display.display_id(),
                pid,
                started_us,
                name: app.application_name(),
                bundle_identifier: app.bundle_identifier(),
                width,
                height,
            });
        }
    }
    let mut sources: Vec<_> = targets.into_values().collect();
    sources.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| (a.display_id, a.pid).cmp(&(b.display_id, b.pid)))
    });
    Ok(sources)
}
