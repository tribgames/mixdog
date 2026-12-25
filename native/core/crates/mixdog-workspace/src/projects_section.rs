//! The `projects` app section: the registered projects in list order, pushed at start and after every registry change, only
//! when it differs from the last value pushed. A list that fails is not pushed: the section keeps the last good value.

use std::sync::Arc;

use mixdog_core_api::state::StatePublisher;
use mixdog_core_base::state::change_of;
use mixdog_protocol::SectionName;
use mixdog_rt::TaskClass;
use serde_json::Value;
use serde_json::json;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::catalog::Catalog;
use crate::catalog::display_name;

/// Without the last use: a project opened again keeps its value unless the order changed.
async fn listing(catalog: &Catalog) -> Option<Value> {
    let rows = catalog.list().await.ok()?;
    Some(rows.iter().map(|row| json!({ "name": display_name(row), "path": row.path, "alias": row.alias })).collect())
}

/// Starts the task that keeps the section pushed. `changed` is the notifier given to [`Catalog::tell`].
pub fn spawn(catalog: Arc<Catalog>, changed: Arc<Notify>, publisher: Arc<dyn StatePublisher>, cancel: CancellationToken) {
    mixdog_rt::spawn("projects-section", TaskClass::Work, async move {
        let mut last: Option<Value> = None;
        loop {
            if let Some(list) = listing(&catalog).await
                && last.as_ref() != Some(&list)
            {
                publisher.publish(SectionName::Projects, None, change_of(&list));
                last = Some(list);
            }
            tokio::select! {
                () = cancel.cancelled() => return,
                () = changed.notified() => {}
            }
        }
    });
}
