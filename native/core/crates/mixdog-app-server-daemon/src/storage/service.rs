//! `storage/*`: the page's methods over [`House`], which is there once the core serves.

use std::sync::Arc;
use std::sync::OnceLock;

use async_trait::async_trait;
use mixdog_app_protocol::v2::storage::StorageCancelStorageCleanParams;
use mixdog_app_protocol::v2::storage::StorageCleanCancelled;
use mixdog_app_protocol::v2::storage::StorageCleanRun;
use mixdog_app_protocol::v2::storage::StorageCleanStarted;
use mixdog_app_protocol::v2::storage::StorageCleanState;
use mixdog_app_protocol::v2::storage::StorageCleanStorageParams;
use mixdog_app_protocol::v2::storage::StorageGetStorageSummaryParams;
use mixdog_app_protocol::v2::storage::StorageItems;
use mixdog_app_protocol::v2::storage::StorageKindUsage;
use mixdog_app_protocol::v2::storage::StorageListStorageItemsParams;
use mixdog_app_protocol::v2::storage::StoragePreviewStorageCleanParams;
use mixdog_app_protocol::v2::storage::StorageSummary;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::Reply;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::service::Admit;
use mixdog_core_api::service::DomainService;
use mixdog_core_base::support::OpScopes;
use mixdog_core_base::support::decode;
use mixdog_core_base::support::failed;
use mixdog_core_base::support::wrong_method;
use serde::Serialize;
use serde_json::Value;

use super::house::DOMAIN;
use super::house::House;
use super::house::KINDS;

pub struct StorageService {
    house: Arc<OnceLock<Arc<House>>>,
    ops: OpScopes,
}

fn told(value: impl Serialize) -> Result<Value, CoreError> {
    serde_json::to_value(value).map_err(|error| failed(DOMAIN, error.to_string()))
}

impl StorageService {
    pub fn new(house: Arc<OnceLock<Arc<House>>>, ops: OpScopes) -> Self {
        Self { house, ops }
    }

    fn house(&self) -> Result<&Arc<House>, CoreError> {
        self.house.get().ok_or_else(|| failed(DOMAIN, "Mixdog is still starting. Try again in a moment."))
    }

    async fn clean(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let params: StorageCleanStorageParams = decode(req)?;
        let run = req.op.as_ref().map_or_else(|| uuid::Uuid::new_v4().to_string(), |op| op.as_str().to_owned());
        told(self.house()?.clean(run, params.input.ids, params.input.kind, params.input.confirmed.unwrap_or_default())?)
    }

    async fn cancel(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let params: StorageCancelStorageCleanParams = decode(req)?;
        told(StorageCleanCancelled { cancelled: self.house()?.cancel(&params.run_id) })
    }

    /// The answer of a repeated [`Self::clean`] whose first was too long to keep. A run has the id of the op that started it.
    fn clean_again(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let (left, run) = self.house()?.last_run().ok_or_else(|| failed(DOMAIN, "The cleanup is not on record any more."))?;
        told(StorageCleanStarted { started: req.op.as_ref().is_some_and(|op| op.as_str() == run.run_id), run, left })
    }

    fn cancel_again(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let params: StorageCancelStorageCleanParams = decode(req)?;
        let ends = |run: &StorageCleanRun| matches!(run.state, StorageCleanState::Stopping | StorageCleanState::Cancelled);
        told(StorageCleanCancelled { cancelled: self.house()?.last_run().is_some_and(|(_, run)| run.run_id == params.run_id && ends(&run)) })
    }
}

/// Before the core serves, nothing is known.
fn unmeasured() -> StorageSummary {
    let kinds = KINDS.into_iter().map(|kind| StorageKindUsage { kind, bytes: 0, measuring: true, cleanable: false }).collect();
    StorageSummary { total_bytes: 0, kinds, safe_bytes: 0, safe_count: 0, measuring: true, measured_at: None, clean: None }
}

#[async_trait]
impl DomainService for StorageService {
    fn methods(&self) -> &'static [&'static str] {
        &["storage/getStorageSummary", "storage/listStorageItems", "storage/previewStorageClean", "storage/cleanStorage", "storage/cancelStorageClean"]
    }

    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        match req.method.as_str() {
            "storage/getStorageSummary" => {
                decode::<StorageGetStorageSummaryParams>(&req)?;
                let Some(house) = self.house.get() else { return told(unmeasured()).map(Reply::Value) };
                house.refresh();
                told(house.summary()).map(Reply::Value)
            }
            "storage/listStorageItems" => {
                let params: StorageListStorageItemsParams = decode(&req)?;
                let Some(house) = self.house.get() else { return told(StorageItems { measuring: true, ..StorageItems::default() }).map(Reply::Value) };
                house.refresh();
                told(house.items(&params.query).await?).map(Reply::Value)
            }
            "storage/previewStorageClean" => {
                let params: StoragePreviewStorageCleanParams = decode(&req)?;
                told(self.house()?.preview(&params.input.ids).await?).map(Reply::Value)
            }
            "storage/cleanStorage" => self.ops.run(&req, None, || self.clean(&req), || async { self.clean_again(&req) }).await,
            "storage/cancelStorageClean" => self.ops.run(&req, None, || self.cancel(&req), || async { self.cancel_again(&req) }).await,
            other => Err(wrong_method(DOMAIN, other)),
        }
    }

    fn notify(&self, _: Method, _: Value, _: ConnectionId) -> Admit {
        Admit::Accepted
    }
}
