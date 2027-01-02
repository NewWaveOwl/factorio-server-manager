use super::*;
use crate::dashboard::{access::Context, now};
use axum::extract::Path as Param;
use std::time::SystemTime;

pub(super) async fn builtin(Param(code): Param<String>) -> Result<Json<Value>> {
    Ok(Json(crate::dashboard::locales::public(&code)?))
}

pub(super) async fn upload(
    State(site): State<Site>,
    ConnectInfo(remote): ConnectInfo<SocketAddr>,
    Param(id): Param<String>,
    headers: HeaderMap,
    Json(data): Json<Value>,
) -> Result<Response> {
    act(
        State(site),
        ConnectInfo(remote),
        Param((id, "locale".into())),
        headers,
        Json(data),
    )
    .await
}

pub(super) async fn servers(
    State(site): State<Site>,
    ConnectInfo(remote): ConnectInfo<SocketAddr>,
) -> Json<Value> {
    let peer = site.peer(remote);
    let store = site.shared.store.lock().await;
    let servers: Vec<_> = store
        .order
        .iter()
        .enumerate()
        .filter_map(|(index, id)| {
            let server = store.instances.get(id)?;
            let label = format!("Server {}", index + 1);
            let profile = &server.profile;
            if site.viewer_only() {
                if !viewer::allowed(server, &peer) {
                    return None;
                }
                let listeners = site.shared.listeners;
                let trusted = listeners
                    .trusted_link(id)
                    .filter(|_| viewer::offers_http_admin(server, &site.shared));
                return Some(json!({"id":id,"label":label,
                    "trusted_link":trusted,"admin_link":listeners.admin_link(id)}));
            }
            if !profile.policy.allows(&peer) {
                return None;
            }
            let viewer = !peer.http_admin
                && (peer.local()
                    || profile.policy.mode == "everyone"
                    || profile.policy.shares_viewer());
            Some(
                json!({"id":id,"label":label,"setup":peer.local()&&profile.setup.is_some(),
                "viewer_password":profile.policy.viewer.is_some(),"viewer":viewer,
                "two_factor":profile.policy.two_factor}),
            )
        })
        .collect();
    let mode = match &site.shared.host {
        Some(host) if host.activated => "production",
        Some(_) => "rehearsal",
        None => "preview",
    };
    Json(json!({"schema":1,"servers":servers,"local":peer.local(),"mode":mode}))
}

// A legacy Go import can have administrators and no owner account.
fn portal_allowed(profile: &crate::dashboard::access::Profile, role: &str, peer: &Peer) -> bool {
    peer.local()
        && (role == "owner"
            || (role == "admin" && !profile.accounts.values().any(|a| a.role == "owner")))
}

impl Shared {
    pub(super) async fn snapshot(
        &self,
        id: &str,
        server: &super::super::catalog::Instance,
        peer: &Peer,
        actor: super::super::access::Actor,
    ) -> Value {
        let mut snapshot = json!({"schema":1,"instance":id,"server":server.summary,
            "session_id":actor.session_id,"role":actor.role,"user":actor.name,"status":self.status(id).await,
            "languages":server.profile.languages(),"network":server.profile.policy.adapter});
        if let Some(host) = self.host.as_ref().and_then(|h| h.find(id)) {
            host.project(
                &mut snapshot,
                matches!(actor.role.as_str(), "admin" | "owner"),
            );
            if host.primary && portal_allowed(&server.profile, &actor.role, peer) {
                snapshot["portal_allowed"] = true.into();
            }
            if host.activated && server.profile.policy.shares_viewer() {
                snapshot["viewer_link"] = json!(self.listeners.viewer_link(id));
            }
        }
        if peer.local() && !server.icons.ids.is_empty() {
            snapshot["icons"] = json!(server.icons.ids);
        }
        if peer.local() && matches!(actor.role.as_str(), "admin" | "owner") {
            snapshot["interfaces"] = crate::dashboard::network::interfaces();
        }
        snapshot
    }

    pub(super) async fn limit(&self, peer: &Peer, action: &str) -> Result<()> {
        let (group, max) = match action {
            "request" => ("submit", 6),
            "verify" => ("verify", 15),
            "login" | "setup" | "view" => ("signin", 30),
            "locale" | "member" | "decide" | "password" | "policy" => ("reauth", 25),
            _ => ("reads", 240),
        };
        let mut rates = self.rates.lock().await;
        let minute = now() / 60;
        rates.retain(|_, v| v.0 == minute);
        let entry = rates
            .entry((peer.source, group.into()))
            .or_insert((minute, 0));
        if entry.1 >= max {
            return Err(Error(429, "Too many attempts. Try again next minute"));
        }
        entry.1 += 1;
        Ok(())
    }

    pub(super) async fn status(&self, id: &str) -> Value {
        let mut status = self
            .feeds
            .lock()
            .await
            .entry(id.to_owned())
            .or_default()
            .status(self.feed.as_deref(), id, now());
        let sampled = SystemTime::now();
        // The runtime can replace the entire preview status, including when stale.
        // Stamp the final HTTP or WebSocket status with the report's sample time.
        self.reports.attach(id, sampled, &mut status);
        if let Some(current) = self.host.as_ref().and_then(|h| h.status_for(id)) {
            status = current;
        }
        status["sampled_ms"] = json!(
            sampled
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
        );
        status
    }
}

pub(super) async fn act(
    State(site): State<Site>,
    ConnectInfo(remote): ConnectInfo<SocketAddr>,
    Param((id, action)): Param<(String, String)>,
    headers: HeaderMap,
    Json(data): Json<Value>,
) -> Result<Response> {
    if !matches!(
        action.as_str(),
        "login"
            | "setup"
            | "view"
            | "logout"
            | "snapshot"
            | "admin"
            | "world"
            | "portal"
            | "pack"
            | "control"
            | "locale"
            | "language"
            | "diagnostics"
            | "password"
            | "member"
            | "request"
            | "track"
            | "verify"
            | "decide"
            | "policy"
    ) {
        return Err(Error(404, "Unknown action"));
    }
    // A disconnected client must not interrupt publication after a SQLite commit.
    tokio::spawn(async move { perform(site, remote, id, action, headers, data).await })
        .await
        .map_err(|_| Error::INTERNAL)?
}

async fn perform(
    site: Site,
    remote: SocketAddr,
    id: String,
    action: String,
    headers: HeaderMap,
    data: Value,
) -> Result<Response> {
    let peer = site.peer(remote);
    let shared = &site.shared;
    shared.limit(&peer, &action).await?;
    let mut store = shared.store.lock().await;
    let server = store
        .instances
        .get(&id)
        .filter(|s| s.profile.policy.allows(&peer))
        .ok_or(Error::DENIED)?;
    let session = session(&headers, &peer);
    let mut ctx = Context {
        id: &id,
        key: &store.key,
        session: &session,
        peer: &peer,
        now: now(),
        data: &data,
        cookie: None,
        listeners: shared.listeners,
    };
    let actor = server.profile.actor(&ctx);
    if action == "language" {
        actor?;
        return Ok(Json(server.profile.language(ctx.text("code"))?).into_response());
    }
    if matches!(action.as_str(), "control" | "world" | "pack" | "portal") {
        let actor = actor?;
        // Remote admission already checked this instance's transport, adapter and CIDR.
        // Sharing grants visibility only. Every operation still needs a live admin session.
        if !matches!(actor.role.as_str(), "owner" | "admin")
            || actor.session_id != ctx.text("session_id")
        {
            return Err(Error::DENIED);
        }
        let host = shared
            .host
            .as_ref()
            .and_then(|game| game.find(&id))
            .ok_or(Error::DENIED)?;
        let operation = ctx.text("operation").to_owned();
        if action == "world" && matches!(operation.as_str(), "review-server" | "delete-server") {
            if actor.role != "owner" || host.primary || server.summary.child_port.is_none() {
                return Err(Error::DENIED);
            }
            let primary = shared.host.as_ref().ok_or(Error::DENIED)?;
            let result = primary.retire(store, host, &actor.name, data).await?;
            return Ok(Json(result).into_response());
        }
        if action == "portal" {
            if !host.primary || !portal_allowed(&server.profile, &actor.role, &peer) {
                return Err(Error::DENIED);
            }
            drop(store);
            return Ok(Json(host.portal(data).await?).into_response());
        }
        if action == "pack" {
            // Read-only plans are independent of the running engine's job slot.
            drop(store);
            let value = tokio::task::spawn_blocking(move || host.plan_content(&data))
                .await
                .map_err(|_| Error::INTERNAL)??;
            return Ok(Json(value).into_response());
        }
        if action == "world" {
            if operation == "cancel_preview" {
                return Ok(Json(host.cancel_preview(
                    &actor.session_id,
                    ctx.text("revision"),
                    ctx.text("render_id"),
                )?)
                .into_response());
            }
            if operation == "discovery_result" {
                drop(store);
                let value = host.discovery_result(
                    &actor.session_id,
                    data["job"].as_str().unwrap_or_default(),
                )?;
                return Ok(Json(value).into_response());
            }
            use crate::dashboard::host::Job;
            if !matches!(
                operation.as_str(),
                "discover"
                    | "preview"
                    | "validate"
                    | "create"
                    | "switch"
                    | "export"
                    | "regenerate"
                    | "disable-mods"
                    | "restore-mods"
                    | "delete-saves"
                    | "delete-backups"
            ) {
                return Err(Error::DENIED);
            }
            let ticket = host.reserve_world(&operation, ctx.text("revision"))?;
            let profile = server.profile.clone();
            store
                .save(
                    &id,
                    profile,
                    &actor.name,
                    "world",
                    202,
                    json!({"operation":operation}),
                )
                .await?;
            if operation == "preview" && data["scenario"].as_str().is_none_or(str::is_empty) {
                let response = host.start_preview(ticket, actor.session_id, data)?;
                drop(store);
                return Ok(Json(response.await.map_err(|_| Error::INTERNAL)??).into_response());
            }
            drop(store);
            if operation == "discover" && data["background"] == true {
                let job = host.start_discovery(ticket, actor.session_id, data);
                return Ok((StatusCode::ACCEPTED, Json(json!({"job":job}))).into_response());
            }
            let worker = host.clone();
            // A disconnected request must not release the slot while Factorio is still working.
            let (job, ticket) = tokio::task::spawn_blocking(move || {
                let job = match operation.as_str() {
                    "delete-saves" => Job::Done(worker.delete_archives("saves", &data)?),
                    "delete-backups" => Job::Done(worker.delete_archives("backups", &data)?),
                    "disable-mods" => Job::Done(worker.disable_mods(&data)?),
                    "restore-mods" => Job::Done(worker.restore_mods(&data)?),
                    _ => worker.world_job(&data)?,
                };
                Ok::<_, Error>((job, ticket))
            })
            .await
            .map_err(|_| Error::INTERNAL)??;
            let value = match job {
                Job::Done(value) => value,
                Job::Register(child) => {
                    let mut db = shared.store.lock().await;
                    host.register_child(&mut db, child).await?
                }
            };
            drop(ticket);
            return Ok(Json(value).into_response());
        }
        let ticket = host.reserve(&operation, ctx.text("revision"))?;
        let profile = server.profile.clone();
        store
            .save(
                &id,
                profile,
                &actor.name,
                "control",
                202,
                json!({"operation":operation}),
            )
            .await?;
        ticket.dispatch();
        return Ok((StatusCode::ACCEPTED, Json(json!({"accepted":true}))).into_response());
    }
    if action == "diagnostics" {
        if !matches!(actor?.role.as_str(), "owner" | "admin") {
            return Err(Error::DENIED);
        }
        let status = shared.status(&id).await;
        let report = crate::dashboard::release::diagnostics(&mut store.db, &id, &status).await?;
        return Ok(Json(report).into_response());
    }
    if action == "snapshot" {
        let actor = actor?;
        let snapshot = shared.snapshot(&id, server, &peer, actor).await;
        return Ok(Json(snapshot).into_response());
    }
    let actor = actor.map(|actor| actor.name).unwrap_or_default();
    let mut next = server.profile.clone();
    // The manager serializes decisions and the audit commit. Expensive password
    // checking leaves the async runtime free to service unrelated connections.
    let result = tokio::task::block_in_place(|| next.act(&mut ctx, &action));
    let detail = if action == "member" && ctx.text("operation") == "remove" {
        server.profile.audit_detail(&ctx, &action)
    } else {
        next.audit_detail(&ctx, &action)
    };
    let cookie = ctx.cookie;
    let status = result.as_ref().map_or_else(|e| e.0, |_| 200);
    // Failed verification attempts and terminal request states must also persist.
    store
        .save(&id, next, &actor, &action, status, detail)
        .await?;
    if matches!(
        action.as_str(),
        "logout" | "policy" | "member" | "password" | "login" | "view"
    ) {
        shared
            .changed
            .send_modify(|counter| *counter = counter.wrapping_add(1));
    }
    let mut response = Json(result?).into_response();
    if let Some(cookie) = cookie {
        let age = if cookie.is_empty() { 0 } else { 3600 };
        let secure = if peer.local() || peer.http_admin {
            ""
        } else {
            "; Secure"
        };
        let (name, base) = if peer.http_admin {
            ("refactored_vpn", "/admin")
        } else {
            ("refactored", "")
        };
        let cookie = format!(
            "{name}={cookie}; Path={base}/api/v1/{id}/; Max-Age={age}; HttpOnly; SameSite=Strict{secure}"
        );
        response.headers_mut().insert(
            header::SET_COOKIE,
            cookie.parse().map_err(|_| Error::INTERNAL)?,
        );
    }
    Ok(response)
}

// The caller selects only an index in this instance's private thumbnail cache.
pub(super) async fn icon(
    State(site): State<Site>,
    ConnectInfo(remote): ConnectInfo<SocketAddr>,
    Param((id, index)): Param<(String, usize)>,
    headers: HeaderMap,
) -> Result<Response> {
    let peer = site.peer(remote);
    if !peer.local() {
        return Err(Error::DENIED);
    }
    let store = site.shared.store.lock().await;
    let server = store
        .instances
        .get(&id)
        .filter(|s| s.profile.policy.allows(&peer))
        .ok_or(Error::DENIED)?;
    server.profile.actor(&Context {
        id: &id,
        key: &store.key,
        session: &session(&headers, &peer),
        peer: &peer,
        now: now(),
        data: &Value::Null,
        cookie: None,
        listeners: site.shared.listeners,
    })?;
    let bytes = server
        .icons
        .image(index)
        .ok_or(Error(404, "Unknown icon"))?;
    Ok(([(header::CONTENT_TYPE, "image/png")], bytes).into_response())
}
