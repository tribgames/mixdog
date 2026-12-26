//! The Excel applications that the chart data of a slide starts, and their cleanup (`$script:PowerPointChartExcelApplications`,
//! `$script:PowerPointChartExcelProcessIds` and `Close-PowerPointChartExcelApplications`, `office-com-host.ps1`).
//!
//! The registry is kept in the order things were added. Registration (`Register-PowerPointChartExcelApplication`) belongs to
//! the slide operations that open the chart data; they fill it through [`ChartExcel::insert_application`].
//!
//! An Excel is quit only when it is known to be the one a chart started (the process of its own window, with that process's
//! start time) and holds no workbook. It is never killed: a user may have opened a file in it.

use crate::com::Obj;
use crate::com::Value;
use crate::com::retry;
use crate::office::Env;
use crate::office::office_document_count;

struct Registered {
    /// `hwnd:<n>`, or `rcw:<n>` of an application without a window handle.
    key: String,
    app: Obj,
    process_id: i32,
    start_ticks: i64,
}

impl Registered {
    fn may_quit(&self, env: &Env<'_>) -> bool {
        self.start_ticks > 0
            && env.platform.process_start_ticks(self.process_id) == self.start_ticks
            && retry::powerpoint(env, "PowerPoint chart Excel workbooks", || office_document_count(&self.app, "xlsx")).is_ok_and(|count| count == 0)
    }
}

/// The tracked chart-data Excel applications, each the host's own.
#[derive(Default)]
pub struct ChartExcel {
    applications: Vec<Registered>,
    own_window: i64,
}

impl ChartExcel {
    pub fn contains_application(&self, key: &str) -> bool {
        self.applications.iter().any(|entry| entry.key == key)
    }

    /// Tracks an application under its key (a key already tracked is left as it is), with the process its own window belongs
    /// to and that process's start time.
    pub fn insert_application(&mut self, key: &str, app: Obj, process_id: i32, start_ticks: i64) {
        if !self.contains_application(key) {
            self.applications.push(Registered { key: key.to_owned(), app, process_id, start_ticks });
        }
    }

    pub fn knows_process(&self, process_id: i32) -> bool {
        self.applications.iter().any(|entry| entry.process_id == process_id)
    }

    /// The process ids of the tracked applications, in the order they were added.
    pub fn process_ids(&self) -> Vec<i32> {
        self.applications.iter().map(|entry| entry.process_id).collect()
    }

    /// The PowerPoint window a chart edit of a background deck opened and hid, 0 for none.
    pub fn own_window(&self) -> i64 {
        self.own_window
    }

    pub fn set_own_window(&mut self, hwnd: i64) {
        self.own_window = hwnd;
    }

    pub fn is_empty(&self) -> bool {
        self.applications.is_empty()
    }

    /// `Close-PowerPointChartExcelApplications`: forgets every tracked application. When `quit`, each one that may be is
    /// told `DisplayAlerts = false` and to quit (through the PowerPoint busy retry); every handle is released. Answers how
    /// many applications were tracked.
    pub fn close(&mut self, quit: bool, env: &Env<'_>) -> usize {
        let records = std::mem::take(self).applications;
        let count = records.len();
        for record in records {
            if quit && record.may_quit(env) {
                let _ = record.app.put("DisplayAlerts", Value::Bool(false));
                let _ = retry::powerpoint(env, "PowerPoint chart Excel host", || record.app.call("Quit", &[]).map(|_| true));
            }
        }
        count
    }
}
