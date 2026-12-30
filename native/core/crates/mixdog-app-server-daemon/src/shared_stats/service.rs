//! `stats/*` over the [`House`].

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_app_protocol::v2::stats::CreditedPeople;
use mixdog_app_protocol::v2::stats::SharedStats;
use mixdog_app_protocol::v2::stats::SharedStatsQuery;
use mixdog_app_protocol::v2::stats::StatsGetCreditedPeopleParams;
use mixdog_app_protocol::v2::stats::StatsGetSharedStatsParams;
use mixdog_app_protocol::v2::stats::StatsLookInParams;
use mixdog_app_protocol::v2::stats::StatsNextReport;
use mixdog_app_protocol::v2::stats::StatsPreviewStatsReportParams;
use mixdog_app_protocol::v2::stats::StatsReportPreview;
use mixdog_app_protocol::v2::stats::StatsSetStatsSharingParams;
use mixdog_app_protocol::v2::stats::StatsSharing;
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
use mixdog_core_config::config::Config;
use mixdog_protocol::ConfigWriteMode;
use mixdog_protocol::config::keys::DESKTOP_STATS_ASKED;
use serde::Serialize;
use serde_json::Value;

use super::DOMAIN;
use super::house::Figures;
use super::house::House;
use super::house::Standing;
use super::people::People;
use super::published::Page;

pub struct StatsService {
    house: Arc<House>,
    people: People,
    config: Config,
    ops: OpScopes,
}

fn told(value: impl Serialize) -> Result<Value, CoreError> {
    serde_json::to_value(value).map_err(|error| failed(DOMAIN, error.to_string()))
}

impl StatsService {
    pub fn new(house: Arc<House>, people: People, config: Config, ops: OpScopes) -> Self {
        Self { house, people, config, ops }
    }

    fn sharing(&self, standing: Standing) -> StatsSharing {
        let joined = standing.since.is_some();
        let asked = joined || self.config.get(DESKTOP_STATS_ASKED) == Some(Value::Bool(true));
        StatsSharing { offered: standing.offered, joined, asked, since: standing.since, awaits: standing.awaits }
    }

    async fn standing(&self) -> Result<StatsSharing, CoreError> {
        self.house.standing().await.map(|standing| self.sharing(standing)).map_err(|error| failed(DOMAIN, error))
    }

    async fn shared(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let params: StatsGetSharedStatsParams = decode(req)?;
        let sharing = self.standing().await?;
        let refused = |path: &str, expected: &str| CoreError::InvalidParams { path: path.into(), expected: expected.into() };
        let SharedStatsQuery { period, day, held } = params.input;
        let page = match (period, day) {
            (_, Some(day)) => Some(Page::day(&day).ok_or_else(|| refused("input.day", "YYYY-MM-DD"))?),
            (Some(period), None) => Some(Page::of_period(period).ok_or_else(|| refused("input.period", "1, 7 or 30"))?),
            (None, None) => None,
        };
        let figures = match page {
            Some(page) => self.house.figures(&page, held).await.map_err(|error| failed(DOMAIN, error))?,
            None => Figures::default(),
        };
        told(SharedStats { sharing, figures: figures.figures, checked_at: figures.checked_at, unreachable: figures.unreachable })
    }

    async fn set(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let params: StatsSetStatsSharingParams = decode(req)?;
        let standing = self.house.set_sharing(params.enabled).await.map_err(|error| failed(DOMAIN, error))?;
        // The choice is made by now: a mark that was not kept must not tell otherwise.
        if let Err(error) = self.config.write(DESKTOP_STATS_ASKED, true.into(), ConfigWriteMode::Replace).await {
            tracing::warn!("shared statistics: that the person was asked is not written down: {error}");
        }
        told(self.sharing(standing))
    }

    async fn preview(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        decode::<StatsPreviewStatsReportParams>(req)?;
        let next = self.house.preview().await.map_err(|error| failed(DOMAIN, error))?;
        told(StatsReportPreview { next: next.map(|next| StatsNextReport { day: next.day, body: next.body, closed: next.closed }) })
    }
}

#[async_trait]
impl DomainService for StatsService {
    fn methods(&self) -> &'static [&'static str] {
        &["stats/getCreditedPeople", "stats/getSharedStats", "stats/lookIn", "stats/previewStatsReport", "stats/setStatsSharing"]
    }

    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        match req.method.as_str() {
            "stats/getCreditedPeople" => {
                decode::<StatsGetCreditedPeopleParams>(&req)?;
                told(CreditedPeople { people: self.people.names().await }).map(Reply::Value)
            }
            "stats/getSharedStats" => self.shared(&req).await.map(Reply::Value),
            "stats/lookIn" => {
                decode::<StatsLookInParams>(&req)?;
                self.house.look_in();
                Ok(Reply::Value(Value::Null))
            }
            "stats/previewStatsReport" => self.preview(&req).await.map(Reply::Value),
            "stats/setStatsSharing" => self.ops.run(&req, None, || self.set(&req), || async { told(self.standing().await?) }).await,
            other => Err(wrong_method(DOMAIN, other)),
        }
    }

    fn notify(&self, _: Method, _: Value, _: ConnectionId) -> Admit {
        Admit::Accepted
    }
}
