//! `relay_files`: the document service's question "may this paired phone name this file" answered by the workspace, which
//! holds the registered projects (its catalog) and the phone's one-file grants (its grant store).

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_workspace::service::WorkspaceService;

pub struct WorkspaceRelayFiles(pub Arc<WorkspaceService>);

#[async_trait]
impl mixdog_exthost::RelayFiles for WorkspaceRelayFiles {
    async fn admit(&self, req: &CoreRequest, root: &str, rel: &str) -> Result<(String, String), CoreError> {
        let target = self.0.relay_file(req, root, rel).await?;
        Ok((target.root.to_string_lossy().into_owned(), target.rel))
    }

    async fn private_copy(&self, req: &CoreRequest, root: &str, rel: &str) -> Result<mixdog_exthost::PrivateCopy, CoreError> {
        let copy = self.0.relay_private_copy(req, root.to_owned(), rel.to_owned()).await?;
        Ok(mixdog_exthost::PrivateCopy { root: copy.root.to_string_lossy().into_owned(), rel: copy.rel.clone(), guard: Box::new(copy) })
    }
}

/// A paired phone's reads of a visualize pane's files: the tabs decide what is servable, the workspace checks containment and
/// reads (`mixdog_workspace::visualize_pane`).
pub struct WorkspacePaneFiles(pub Arc<WorkspaceService>);

fn scope_of(scope: mixdog_exthost::PaneScope) -> mixdog_workspace::visualize_pane::PaneScope {
    mixdog_workspace::visualize_pane::PaneScope {
        root: scope.root,
        panes: scope
            .panes
            .into_iter()
            .map(|pane| mixdog_workspace::visualize_pane::TabPane {
                kind: pane.kind,
                path: pane.path,
                root: pane.root,
                inline: pane.inline,
                version: pane.version,
            })
            .collect(),
    }
}

#[async_trait]
impl mixdog_exthost::PaneFiles for WorkspacePaneFiles {
    async fn range(&self, req: &CoreRequest, scope: mixdog_exthost::PaneScope, rel: String, offset: u64, length: u64) -> Result<serde_json::Value, CoreError> {
        self.0.visualize_pane_range(req, scope_of(scope), rel, offset, length).await
    }

    async fn file(
        &self,
        req: &CoreRequest,
        scope: mixdog_exthost::PaneScope,
        index: usize,
        fit: Option<mixdog_exthost::FitAsk>,
        shown: mixdog_exthost::PaneShown,
    ) -> Result<serde_json::Value, CoreError> {
        let shown = mixdog_workspace::media_lease::PaneHold { pane: shown.pane, shown: shown.shown };
        let fit = fit.map(|fit| mixdog_workspace::fitted::FitAsk { width: fit.width, height: fit.height, known: fit.known });
        self.0.visualize_pane_file(req, scope_of(scope), index, fit, shown).await
    }

    async fn page(
        &self,
        req: &CoreRequest,
        scope: mixdog_exthost::PaneScope,
        index: usize,
        ask: mixdog_exthost::PageAsk,
    ) -> Result<serde_json::Value, CoreError> {
        let ask = mixdog_workspace::visualize_pane::PageAsk { known: ask.known, first: ask.first, ranges: ask.ranges, large: ask.large };
        self.0.visualize_pane_page(req, scope_of(scope), index, ask).await
    }

    async fn assets(
        &self,
        req: &CoreRequest,
        scope: mixdog_exthost::PaneScope,
        asks: Vec<mixdog_exthost::AssetAsk>,
        room: u64,
        shown: mixdog_exthost::PaneShown,
    ) -> Result<serde_json::Value, CoreError> {
        let asks = asks.into_iter().map(|ask| mixdog_workspace::visualize_pane::AssetAsk { rel: ask.rel, most: ask.most, known: ask.known }).collect();
        let shown = mixdog_workspace::media_lease::PaneHold { pane: shown.pane, shown: shown.shown };
        self.0.visualize_pane_assets(req, scope_of(scope), asks, room, shown).await
    }
}
