use super::*;

impl WorkspaceService {
    pub(super) async fn handle_fs_watch(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let cancel = req.ctx.cancel.clone();
        let id = s(params, "watchId")?.to_owned();
        // Any absolute path, as Node's `folderWatch` (`absoluteLocalPath`, then `fs.watch` of that resolved string,
        // desktop-operations.ts:185-213): the watch is of the path as resolved, not of its real path, so a junction
        // watched under two names is two watches that each report under their own name, and a failure is `fs.watch`'s own
        // (`ENOENT: no such file or directory, watch '<path>'`). Every touch of the file system is on the lane below.
        let Some(given) = params.get("path").and_then(Value::as_str) else { return Err(WsError::invalid("path must be a string.")) };
        let path = crate::pathguard::absolute_local_path(given)?;
        let recursive = opt_bool(params, "recursive");
        let key = WatchKey { owner: Self::owner(req), id: id.clone() };
        if self.watches.lock().expect("watches").contains_key(&key) {
            return Err(WsError::invalid("Watch id is already in use."));
        }
        let watcher_id = format!("fs:{}", self.next_watch_id.fetch_add(1, Ordering::Relaxed));
        let publisher = Arc::new(Publisher::create_ordered(self.search_feeds(), &format!("fs:{id}"), json!({})));
        // Unique watcher id per registration so routing is armed before `watcher.watch` without colliding with or
        // disturbing another connection's or an existing watch that uses the same client watchId.
        self.router.fs.lock().expect("fs watches").insert(watcher_id.clone(), WatchRoute { watch_id: id, publisher: publisher.clone() });
        {
            let mut watches = self.watches.lock().expect("watches");
            if watches.contains_key(&key) {
                drop(watches);
                self.router.fs.lock().expect("fs watches").remove(&watcher_id);
                publisher.close();
                return Err(WsError::invalid("Watch id is already in use."));
            }
            watches.insert(key.clone(), Owned { watcher_id: watcher_id.clone(), path: path.clone(), publisher: publisher.clone() });
        }
        let (watcher, watches, key_check, reg_id, watch_path) = (self.watcher.clone(), self.watches.clone(), key.clone(), watcher_id.clone(), path.clone());
        let attached = run_fallible(self.lanes.interactive, &cancel, move || {
            watcher.watch_if(&reg_id, &watch_path, recursive, || watches.lock().expect("watches").get(&key_check).is_some_and(|w| w.watcher_id == reg_id))
        })
        .await;
        let opened = match attached {
            Ok(opened) => opened,
            Err(error) => {
                self.release_watch(&key, &watcher_id);
                publisher.close();
                return Err(error);
            }
        };
        let still_owned = self.watches.lock().expect("watches").get(&key).is_some_and(|w| w.watcher_id == watcher_id);
        if !opened || !still_owned {
            // `fs/unwatch`, `connection_closed` or `project/delete` released this slot while `watcher.watch` was in flight.
            self.router.fs.lock().expect("fs watches").remove(&watcher_id);
            publisher.close();
            if opened {
                let (watcher, reg_id) = (self.watcher.clone(), watcher_id.clone());
                let job = move |_: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>| crate::lanes::counted(move || watcher.unwatch(&reg_id))();
                match mixdog_rt::LaneToken::submit(self.lanes.interactive, &CancellationToken::new(), job) {
                    Ok(cleanup) => {
                        let _ = cleanup.await;
                    }
                    Err(_) => self.watcher.unwatch(&watcher_id),
                }
            }
            return Err(WsError::new(Reason::Cancelled, "The watch was closed before it started."));
        }
        Ok(Reply::Subscribe(Subscribe { result: json!({}), feed: publisher.source(), window: Window::Fixed, resume_from: None }))
    }

    pub(super) async fn handle_fs_unwatch(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let value = |v: Value| Ok(Reply::Value(v));
        let id = s(params, "watchId")?;
        let key = WatchKey { owner: Self::owner(req), id: id.to_owned() };
        let watcher_id = self.watches.lock().expect("watches").get(&key).map(|w| w.watcher_id.clone());
        if let Some(watcher_id) = watcher_id {
            // Ending the OS watch closes its handle, which a path that does not answer can hold: on the lane, not here. The job is
            // admitted before the watch's record goes, with a token no cancel reaches, so the OS watch never outlives its record:
            // a lane that refuses it leaves the watch whole, and a request cancelled meanwhile does not drop it.
            let (watcher, reg_id) = (self.watcher.clone(), watcher_id.clone());
            let job = move |_: &mixdog_rt::InLane<mixdog_rt::InteractiveIo>| crate::lanes::counted(move || watcher.unwatch(&reg_id))();
            let cleanup = mixdog_rt::LaneToken::submit(self.lanes.interactive, &CancellationToken::new(), job)?;
            self.release_watch(&key, &watcher_id);
            let _ = cleanup.await;
        }
        value(json!({}))
    }

    pub(super) async fn handle_search_start(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let id = s(params, "sessionId")?.to_owned();
        let roots = params
            .get("roots")
            .and_then(Value::as_array)
            .filter(|r| !r.is_empty() && r.len() <= 16)
            .ok_or_else(|| WsError::invalid("roots is invalid."))?
            .iter()
            .map(|r| r.as_str().unwrap_or_default())
            .collect::<Vec<_>>();
        let mut resolved = Vec::new();
        for root in roots {
            resolved.push(self.catalog.resolve(root).await?);
        }
        let roots = resolved;
        let config = SessionConfig {
            roots,
            limit: params.get("limit").and_then(Value::as_u64).map(|n| n as usize),
            include_ignored: opt_bool(params, "includeIgnored"),
            include_directories: opt_bool(params, "includeDirectories"),
            consumer: params.get("consumer").and_then(Value::as_str).map(str::to_owned),
            scan_cap: None,
            beyond_budget: None,
        };
        let publisher = self.search.start_owned(&id, Some(Self::owner(req).to_string()), config)?;
        Ok(Reply::Subscribe(Subscribe { result: json!({}), feed: publisher.source(), window: Window::Fixed, resume_from: None }))
    }

    pub(super) async fn handle_search_update(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let value = |v: Value| Ok(Reply::Value(v));
        self.search.update(s(params, "sessionId")?, s(params, "query")?.to_owned(), Self::held_lone(req, "/query"))?;
        value(json!({}))
    }

    pub(super) async fn handle_search_stop(self: &Arc<Self>, req: &CoreRequest) -> WsResult<Reply> {
        let params = &req.params;
        let value = |v: Value| Ok(Reply::Value(v));
        let id = s(params, "sessionId")?;
        self.search.stop(id);
        value(json!({}))
    }
}
