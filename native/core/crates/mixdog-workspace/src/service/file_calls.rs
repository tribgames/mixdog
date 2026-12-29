use super::*;

impl WorkspaceService {
    /// The folders only whose secret subset [`crate::sensitive`] keeps from a paired device: Mixdog's own home and data folders.
    pub(super) fn secret_folders(&self) -> Vec<PathBuf> {
        self.secret_folders.clone()
    }

    /// `stat`'s answer for a path that is not there.
    pub(super) fn not_there(path: &Path) -> WsError {
        crate::nodeerr::io_error(&std::io::Error::from(std::io::ErrorKind::NotFound), "stat", path)
    }

    /// A paired device is never handed a secret file ([`crate::sensitive`]) nor lets one change: the first of `paths` that is one
    /// is answered as a path that is not there. The desktop and an SSH window are not judged.
    pub(super) async fn hide_from_device(&self, req: &CoreRequest, paths: Vec<PathBuf>) -> WsResult<()> {
        if req.ctx.origin != mixdog_protocol::Origin::Relay {
            return Ok(());
        }
        let folders = self.secret_folders();
        run_fallible(self.lanes.interactive, &req.ctx.cancel, move || {
            let scopes = crate::sensitive::scopes(&folders);
            paths.iter().find(|path| crate::sensitive::is_sensitive(path, &scopes)).map_or(Ok(()), |path| Err(Self::not_there(path)))
        })
        .await
    }

    pub(super) async fn handle_project_fs_list_dir(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        let (root, rel) = (self.root(req.ctx.origin, params).await?, s(params, "rel")?.to_owned());
        let items = run_fallible(self.lanes.interactive, &cancel, move || fsops::list_dir(&root, &rel)).await?;
        value(json!(items))
    }

    pub(super) async fn handle_project_fs_read_text(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        // A connection carries at most 512 KiB per answer, a file up to 10 MiB: the reader asks for the text a window at a time
        // (code points, so no character is split) and joins the pieces. The first window reads the file once; `readId` names that
        // read, and the windows after it are served from it (readwindow.rs), so the pieces are one version of the file.
        let max = req.params.get("maxChars").and_then(Value::as_u64).map(|max| max as usize);
        if let (Some(max), Some(id)) = (max, req.params.get("readId").and_then(Value::as_str)) {
            let from = req.params.get("fromChar").and_then(Value::as_u64).unwrap_or(0) as usize;
            return value(self.read_windows.next(&Self::owner(req), id, from, max)?);
        }
        // Taken before any await: a close that comes while the file is read is seen by `begin`.
        let first_window = self.read_windows.first_window(&Self::owner(req));
        let (root, rel) = self.file_target(req, params).await?;
        let authorized = opt_bool(params, "authorized");
        let file =
            run_fallible(
                self.lanes.interactive,
                &cancel,
                move || {
                    if authorized { fsops::read_text_authorized(&root, &rel) } else { fsops::read_text(&root, &rel) }
                },
            )
            .await?;
        let answer = json!(file);
        value(match max {
            Some(max) => self.read_windows.begin(&first_window, answer, max),
            None => answer,
        })
    }

    pub(super) async fn handle_project_fs_stat(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        let (root, rel) = self.file_target(req, params).await?;
        value(json!(run_fallible(self.lanes.interactive, &cancel, move || fsops::stat(&root, &rel)).await?))
    }

    pub(super) async fn handle_project_fs_entry_path(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let value = |v: Value| Ok(Reply::Value(v));
        let (root, rel) = self.file_target(req, params).await?;
        value(json!({ "path": project_entry_path(&root, &rel)?.to_string_lossy() }))
    }

    pub(super) async fn handle_project_fs_browse_dirs(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        let path = s(params, "path")?.to_owned();
        let include_hidden = params.get("includeHidden").and_then(Value::as_bool);
        value(run_fallible(self.lanes.interactive, &cancel, move || crate::browse::browse_dirs(&path, include_hidden)).await?)
    }

    /// `projectFs/previewFile` with `page`: an HTML page as a paired phone builds it, its text (`visualize_pane::project_page`) or,
    /// with `page.assets`, many of the files it names (`visualize_pane::project_assets`), each held to what a range read of it is.
    async fn preview_page(&self, req: &CoreRequest, page: &Value) -> WsResult<Value> {
        let params = &req.params;
        let Some(assets) = page.get("assets") else {
            let (root, rel) = self.file_target(req, params).await?;
            let shown = s(params, "rel")?.to_owned();
            let ask = crate::visualize_pane::PageAsk {
                known: page.get("known").and_then(Value::as_str).map(str::to_owned),
                first: page.get("first").and_then(Value::as_u64),
                ranges: serde_json::from_value(page["ranges"].clone()).map_err(|_| WsError::invalid("ranges is invalid."))?,
                large: page.get("large") == Some(&Value::Bool(true)),
            };
            return self.page_turns.run(&req.ctx.cancel, ask, move |ask| crate::visualize_pane::project_page(&root, &rel, &shown, ask)).await;
        };
        let room = page.get("room").and_then(Value::as_u64).ok_or_else(|| WsError::invalid("room is invalid."))?;
        let asks = assets
            .as_array()
            .filter(|asks| asks.len() <= crate::visualize_pane::ASSETS_MAX)
            .ok_or_else(|| WsError::invalid("assets is invalid."))?
            .iter()
            .map(|ask| {
                Ok(crate::visualize_pane::AssetAsk {
                    rel: s(ask, "rel")?.replace('\\', "/"),
                    most: ask.get("most").and_then(Value::as_u64).unwrap_or(0),
                    known: ask.get("known").and_then(Value::as_str).map(str::to_owned),
                })
            })
            .collect::<WsResult<Vec<_>>>()?;
        if params.get("accessToken").is_some() {
            // A one-file grant is redeemed for each of them, which refuses every file but its own.
            let mut granted = std::collections::HashMap::new();
            for ask in &asks {
                let mut given = params.clone();
                given["rel"] = json!(ask.rel);
                granted.insert(ask.rel.clone(), self.file_target(req, &given).await.map_err(|error| error.message));
            }
            return run_fallible(self.lanes.interactive, &req.ctx.cancel, move || {
                Ok(crate::visualize_pane::project_assets(&asks, room, |ask| granted[&ask.rel].clone().map_err(WsError::plain)))
            })
            .await;
        }
        let root = self.root(req.ctx.origin, params).await?;
        let folders = (req.ctx.origin == mixdog_protocol::Origin::Relay).then(|| self.secret_folders());
        run_fallible(self.lanes.interactive, &req.ctx.cancel, move || {
            let scopes = folders.as_deref().map(crate::sensitive::scopes);
            Ok(crate::visualize_pane::project_assets(&asks, room, |ask| {
                let path = root.join(&ask.rel);
                if scopes.as_ref().is_some_and(|scopes| crate::sensitive::is_sensitive(&path, scopes)) {
                    return Err(Self::not_there(&path));
                }
                Ok((root.clone(), ask.rel.clone()))
            }))
        })
        .await
    }

    pub(super) async fn handle_project_fs_preview_file(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        if let Some(page) = params.get("page").filter(|page| !page.is_null()) {
            return value(self.preview_page(req, page).await?);
        }
        let fit: Option<crate::fitted::FitAsk> = match params.get("fit").filter(|fit| !fit.is_null()) {
            Some(fit) => Some(serde_json::from_value(fit.clone()).map_err(|_| WsError::invalid("fit is invalid."))?),
            None => None,
        };
        let (root, rel) = self.file_target(req, params).await?;
        let fit = fit.filter(|_| crate::preview::file_preview_type(Path::new(&rel)).is_some_and(|(kind, _)| kind == "image"));
        let turn = if fit.is_some() { self.picture_turns.turn(&cancel).await? } else { None };
        // A paired device's image, audio or video also gets a lease the relay media lane streams (Node's
        // `authorizedMediaFile`); a pdf, a call of a window and a connection that is no paired device get none and
        // read ranges.
        let lease = (req.ctx.origin == mixdog_protocol::Origin::Relay)
            .then(|| {
                self.phone_grants_for(req).ok().map(|(_, credential, _)| {
                    let authority = self.preview_authority(req, &root, &rel, &credential);
                    (self.project_leases.clone(), credential, authority)
                })
            })
            .flatten();
        value(
            run_fallible(self.lanes.interactive, &cancel, move || {
                let _turn = turn;
                let mint = lease.map(|(leases, device, (grant, authorize))| {
                    move |file: LeaseOf<'_>| leases.mint_with_authority(file, &device, grant.clone(), authorize.clone())
                });
                crate::preview::preview_file(&root, &rel, fit.as_ref(), mint.as_ref().map(|mint| mint as Mint<'_>))
            })
            .await?,
        )
    }

    pub(super) async fn handle_project_fs_preview_range(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        let (root, rel) = self.file_target(req, params).await?;
        let offset = params.get("offset").and_then(Value::as_u64).ok_or_else(|| WsError::invalid("offset is invalid."))?;
        let length = params
            .get("length")
            .and_then(Value::as_u64)
            .filter(|n| (1..=crate::preview::RANGE_MAX).contains(n))
            .ok_or_else(|| WsError::invalid("length is invalid."))?;
        value(run_fallible(self.lanes.interactive, &cancel, move || crate::preview::preview_range(&root, &rel, offset, length)).await?)
    }

    pub(super) async fn handle_project_fs_read_local(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        let mut path = s(params, "path")?.to_owned();
        if req.ctx.origin == mixdog_protocol::Origin::Relay {
            // A paired device reads a file of a registered project or one it holds a grant for, never any path of this PC.
            let absolute = crate::pathguard::absolute_local_path(&path)?.to_string_lossy().into_owned();
            path = self.relay_backup(req, absolute).await?;
        }
        if params.get("paged").and_then(Value::as_bool) == Some(true) {
            // The checks of the whole read, then the file held open as a transfer of this connection to page through.
            let (owner, t) = (Self::owner(req), self.transfers.clone());
            return value(
                run_fallible(self.lanes.interactive, &cancel, move || {
                    let (file, name, _) = fsops::local_file(&path)?;
                    let opened = t.begin_local_read(&owner, &file.to_string_lossy())?;
                    Ok(json!({ "name": name, "size": opened.size, "mimeType": opened.mime_type, "transferId": opened.transfer_id, "version": opened.version }))
                })
                .await?,
            );
        }
        value(json!(run_fallible(self.lanes.interactive, &cancel, move || fsops::read_local(&path)).await?))
    }

    pub(super) async fn handle_project_fs_stat_local(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        let paths: Vec<String> = params
            .get("paths")
            .and_then(Value::as_array)
            .ok_or_else(|| WsError::invalid("paths is invalid."))?
            .iter()
            .filter_map(|p| p.as_str().map(str::to_owned))
            .collect();
        let folders = (req.ctx.origin == mixdog_protocol::Origin::Relay).then(|| self.secret_folders());
        let entries = run_fallible(self.lanes.interactive, &cancel, move || {
            let scopes = folders.as_deref().map(crate::sensitive::scopes);
            let hidden = |path: &str| {
                let scopes = scopes.as_ref()?;
                crate::pathguard::absolute_local_path(path).ok().filter(|absolute| crate::sensitive::is_sensitive(absolute, scopes))
            };
            Ok(paths
                .iter()
                .map(|p| match hidden(p) {
                    Some(absolute) => json!({ "error": Self::not_there(&absolute).message }),
                    None => fsops::stat_local(p).map(|e| json!(e)).unwrap_or_else(|e| json!({ "error": e.message })),
                })
                .collect::<Vec<_>>())
        })
        .await?;
        value(json!(entries))
    }

    pub(super) async fn handle_project_fs_write_text(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        let (root, rel) = self.file_target(req, params).await?;
        let (content, expected) = (s(params, "content")?.to_owned(), s(params, "expectedContent")?.to_owned());
        let encoding = params.get("encoding").and_then(Value::as_str).map(fsops::parse_encoding).transpose()?;
        let lone = (Self::held_lone(req, "/content"), Self::held_lone(req, "/expectedContent"));
        let _claim = self.paths.acquire(Self::claim_keys(&root, &[&rel])?).await;
        let fs = self.fs.clone();
        let (note_root, note_rel) = (root.clone(), rel.clone());
        let mtime = run_fallible(self.lanes.durability, &cancel, move || fs.write_text(&root, &rel, &content, &expected, encoding, lone)).await?;
        self.note_written(&note_root, &[&note_rel]);
        value(json!({ "mtimeMs": mtime }))
    }

    pub(super) async fn handle_project_fs_write_text_batch(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        let root = self.root(req.ctx.origin, params).await?;
        let files = Self::batch_files(req, params)?;
        self.hide_from_device(req, files.iter().map(|f| root.join(&f.rel_path)).collect()).await?;
        let rels: Vec<&str> = files.iter().map(|f| f.rel_path.as_str()).collect();
        let _claim = self.paths.acquire(Self::claim_keys(&root, &rels)?).await;
        let fs = self.fs.clone();
        let (note_root, note_rels) = (root.clone(), files.iter().map(|f| f.rel_path.clone()).collect::<Vec<_>>());
        run_fallible(self.lanes.durability, &cancel, move || fs.write_batch(&root, &files, true)).await?;
        self.note_written(&note_root, &note_rels);
        value(json!({}))
    }

    pub(super) async fn handle_project_fs_create(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        let root = self.root(req.ctx.origin, params).await?;
        let (dir, name, directory) = (s(params, "relDir")?.to_owned(), s(params, "name")?.to_owned(), opt_bool(params, "directory"));
        // Node names the segments invalid before it joins and claims the path.
        fsops::entry_segments(&name)?;
        let target = PathBuf::from(&dir).join(name.replace('\\', "/"));
        self.hide_from_device(req, vec![root.join(&target)]).await?;
        let _claim = self.paths.acquire(Self::claim_keys(&root, &[&target.to_string_lossy()])?).await;
        let note_root = root.clone();
        run_fallible(self.lanes.durability, &cancel, move || fsops::create_entry(&root, &dir, &name, directory)).await?;
        self.note_written(&note_root, &[&target.to_string_lossy()]);
        value(json!({}))
    }

    pub(super) async fn handle_project_fs_rename(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        let root = self.root(req.ctx.origin, params).await?;
        let (rel, new_name) = (s(params, "rel")?.to_owned(), s(params, "newName")?.to_owned());
        let destination = fsops::rename_destination_rel(&rel, &new_name)?;
        self.hide_from_device(req, vec![root.join(&rel), root.join(&destination)]).await?;
        let _claim = self.paths.acquire(Self::claim_keys(&root, &[&rel, &destination])?).await;
        let (note_root, note_rel) = (root.clone(), rel.clone());
        run_fallible(self.lanes.durability, &cancel, move || fsops::rename_entry(&root, &rel, &new_name)).await?;
        self.note_written(&note_root, &[&note_rel, &destination]);
        value(json!({}))
    }

    pub(super) async fn handle_project_fs_move_or_copy(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        let root = self.root(req.ctx.origin, params).await?;
        let (rel, target) = (s(params, "rel")?.to_owned(), s(params, "targetDirRel")?.to_owned());
        let leaf = |rel: &str| rel.rsplit('/').next().unwrap_or_default().to_owned();
        self.hide_from_device(req, vec![root.join(&rel), root.join(&target).join(leaf(&rel))]).await?;
        let _claim = self.paths.acquire(Self::claim_keys(&root, &[&rel, &target])?).await;
        let note_root = root.clone();
        if req.method.as_str() == "projectFs/move" {
            let (from, to) = (rel.clone(), format!("{}/{}", target, leaf(&rel)));
            run_fallible(self.lanes.durability, &cancel, move || fsops::move_entry(&root, &rel, &target)).await?;
            self.note_written(&note_root, &[&from, &to]);
            value(json!({}))
        } else {
            let dir = target.clone();
            let name = run_fallible(self.lanes.durability, &cancel, move || fsops::copy_entry(&root, &rel, &target)).await?;
            self.note_written(&note_root, &[&format!("{dir}/{name}")]);
            value(json!({ "name": name }))
        }
    }

    pub(super) async fn handle_project_fs_trash(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        let root = self.root(req.ctx.origin, params).await?;
        let rel = s(params, "rel")?;
        let target = project_entry_path(&root, rel)?;
        if target == crate::pathguard::lexical(&root) {
            return Err(WsError::invalid("Cannot trash the project root."));
        }
        self.hide_from_device(req, vec![target.clone()]).await?;
        let _claim = self.paths.acquire(Self::claim_keys(&root, &[rel])?).await;
        let moved = target.clone();
        run_fallible(self.lanes.durability, &cancel, move || trash::delete(&moved).map_err(|e| WsError::new(Reason::Io, e.to_string()))).await?;
        self.note_written(&root, &[rel]);
        value(json!({}))
    }

    pub(super) async fn handle_project_fs_search_text(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        let root = self.root(req.ctx.origin, params).await?;
        let query = text_query(params.get("options").unwrap_or(&Value::Null), Self::held_lone(req, "/options/query"))?;
        let token = cancel.clone();
        let folders = (req.ctx.origin == mixdog_protocol::Origin::Relay).then(|| self.secret_folders());
        let found = run_fallible(self.lanes.maintenance, &cancel, move || {
            let mut found = crate::textsearch::search(&root, &query, &|| token.is_cancelled())?;
            if let Some(folders) = folders {
                let scopes = crate::sensitive::scopes(&folders);
                let (secret, open): (Vec<_>, Vec<_>) =
                    found.files.into_iter().partition(|file| crate::sensitive::is_sensitive(&root.join(&file.rel_path), &scopes));
                found.match_count -= secret.iter().map(|file| file.matches.len()).sum::<usize>();
                found.files = open;
            }
            Ok(found)
        })
        .await?;
        value(json!(found))
    }

    pub(super) async fn handle_project_fs_replace_text(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        let root = self.root(req.ctx.origin, params).await?;
        let options = params.get("options").unwrap_or(&Value::Null);
        let query = text_query(options, Self::held_lone(req, "/options/query"))?;
        let replacement = s(params, "replacement")?.to_owned();
        // Every planned write holds the replacement; one that held a lone surrogate is refused (Node: project-files.ts:744).
        let content_lone = Self::held_lone(req, "/replacement");
        // An empty list names no file, as in Node: every matching file is replaced.
        let rel_paths: Option<Vec<String>> = params
            .get("relPaths")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|p| p.as_str().map(str::to_owned)).collect::<Vec<_>>())
            .filter(|paths| !paths.is_empty());
        let token = cancel.clone();
        let plan_root = root.clone();
        let folders = (req.ctx.origin == mixdog_protocol::Origin::Relay).then(|| self.secret_folders());
        let plan = run_fallible(self.lanes.maintenance, &cancel, move || {
            let stop = || token.is_cancelled();
            // A paired device's replace names its files: the ones asked for, else every match, without the secret ones.
            let rel_paths = match folders {
                None => rel_paths,
                Some(folders) => {
                    let scopes = crate::sensitive::scopes(&folders);
                    let named = match rel_paths {
                        Some(paths) => paths,
                        None => crate::textsearch::search(&plan_root, &query, &stop)?.files.into_iter().map(|file| file.rel_path).collect(),
                    };
                    let open: Vec<String> = named.into_iter().filter(|rel| !crate::sensitive::is_sensitive(&plan_root.join(rel), &scopes)).collect();
                    if open.is_empty() {
                        return Ok(None);
                    }
                    Some(open)
                }
            };
            crate::textsearch::plan_replace(&plan_root, &query, &replacement, rel_paths.as_deref(), &stop).map(Some)
        })
        .await?;
        let Some(plan) = plan.filter(|plan| !plan.writes.is_empty()) else {
            return value(json!({ "filesChanged": 0, "replacements": 0, "paths": [] }));
        };
        let files: Vec<BatchFile> = plan
            .writes
            .iter()
            .map(|w| BatchFile {
                rel_path: w.rel_path.clone(),
                content: w.content.clone(),
                expected_content: w.expected_content.clone(),
                content_lone,
                expected_lone: false,
            })
            .collect();
        let rels: Vec<&str> = files.iter().map(|f| f.rel_path.as_str()).collect();
        let _claim = self.paths.acquire(Self::claim_keys(&root, &rels)?).await;
        let paths: Vec<String> = files.iter().map(|f| f.rel_path.clone()).collect();
        let fs = self.fs.clone();
        let note_root = root.clone();
        run_fallible(self.lanes.durability, &cancel, move || fs.write_batch(&root, &files, true)).await?;
        self.note_written(&note_root, &paths);
        value(json!({ "filesChanged": paths.len(), "replacements": plan.replacements, "paths": paths }))
    }

    pub(super) async fn handle_project_fs_recovery(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        let root = self.recovery_root(req.ctx.origin, params).await?;
        let action = Action::parse(s(params, "action")?, params.get("id").and_then(Value::as_str), params.get("revision").and_then(Value::as_str))?;
        let (mutating, store_use) = match action {
            Action::List | Action::Inspect { .. } => (false, RecoveryUse::Inspect),
            Action::Restore { .. } => (true, RecoveryUse::Restore),
            Action::Discard { .. } => (true, RecoveryUse::Discard),
        };
        let _claim = if mutating { Some(self.paths.acquire(vec![root.clone()]).await) } else { None };
        let this2 = self.clone();
        let lane_root = root.clone();
        let (durability, interactive) = (self.lanes.durability, self.lanes.interactive);
        let task_cancel = cancel.clone();
        let run: std::pin::Pin<Box<dyn std::future::Future<Output = WsResult<Value>> + Send>> = Box::pin(async move {
            let job = move || this2.fs.recovery.execute(&lane_root, action);
            let response = if mutating { run_fallible(durability, &task_cancel, job).await? } else { run_fallible(interactive, &task_cancel, job).await? };
            Ok(json!(response))
        });
        let response = match self.managed.get() {
            Some(managed) => managed.recovery_store(&root, &self.fs.recovery.store_path(&root), store_use, run).await?,
            None => run.await?,
        };
        if mutating {
            // A restore or discard may touch any file of the project.
            self.note_anything();
        }
        value(response)
    }

    pub(super) async fn handle_project_fs_backup_read(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        let (backups, source) = (self.backups.clone(), self.relay_backup(req, s(params, "sourcePath")?.to_owned()).await?);
        value(run_fallible(self.lanes.interactive, &cancel, move || backups.read(&source)).await?)
    }

    pub(super) async fn handle_project_fs_backup_write(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        let (backups, source) = (self.backups.clone(), self.relay_backup(req, s(params, "sourcePath")?.to_owned()).await?);
        let (content, expected) = (s(params, "content")?.to_owned(), s(params, "expectedContent")?.to_owned());
        let _claim = self.paths.acquire(vec![self.backups.path_of(&source)?]).await;
        value(run_fallible(self.lanes.durability, &cancel, move || backups.write(&source, &content, &expected)).await?)
    }

    pub(super) async fn handle_project_fs_backup_delete(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        let (backups, source) = (self.backups.clone(), self.relay_backup(req, s(params, "sourcePath")?.to_owned()).await?);
        let _claim = self.paths.acquire(vec![self.backups.path_of(&source)?]).await;
        run_fallible(self.lanes.durability, &cancel, move || backups.delete(&source)).await?;
        value(json!({}))
    }

    pub(super) async fn handle_project_fs_workspace_file_read(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        let file = PathBuf::from(s(params, "workspaceFile")?);
        value(run_fallible(self.lanes.interactive, &cancel, move || crate::editorcfg::read_workspace_file(&file)).await?)
    }

    pub(super) async fn handle_project_fs_workspace_file_write(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        let file = PathBuf::from(s(params, "workspaceFile")?);
        let folders = params.get("folders").cloned().unwrap_or(Value::Null);
        let _claim = self.paths.acquire(vec![file.clone()]).await;
        value(run_fallible(self.lanes.durability, &cancel, move || crate::editorcfg::write_workspace_file(&file, &folders)).await?)
    }

    pub(super) async fn handle_project_fs_read_editor_settings(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let value = |v: Value| Ok(Reply::Value(v));
        let root = self.root(req.ctx.origin, params).await?;
        let rel = s(params, "rel")?.to_owned();
        let workspace = params.get("workspaceFile").and_then(Value::as_str).map(PathBuf::from);
        let user_data = self.user_data.clone();
        let markdown_view = self.user_markdown_view.get().and_then(|read| read());
        value(
            run_fallible(self.lanes.interactive, &cancel, move || {
                crate::editorcfg::read_editor_settings(&user_data, &root, &rel, workspace.as_deref(), markdown_view)
            })
            .await?,
        )
    }
}
