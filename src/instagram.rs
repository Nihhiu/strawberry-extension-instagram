// Cliente da API web direct_v2 do Instagram — isolado de propósito:
// se a API mudar, troca-se só aqui (como o igFetch do server.mjs).
use crate::error::{BridgeError, BridgeResult};
use crate::normalize::{normalize_item, normalize_thread, now_ms, percent_encode_segment};
use crate::state::{remember_users, App};
use serde_json::{json, Value};
use std::sync::Arc;

const APP_ID: &str = "936619652392008";
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) StrawberryBridge/0.1";
const SESSION_EXPIRED: &str =
    "Instagram rejeitou a sessão ({status}) — cookie expirado ou checkpoint pendente; importa um cookie novo do browser";

fn csrf_of(cookie_header: &str) -> String {
    // /(?:^|;\s*)csrftoken=([^;]+)/
    let mut rest = cookie_header;
    loop {
        match rest.find("csrftoken=") {
            Some(idx) => {
                let before_ok = idx == 0 || {
                    let prev = rest[..idx].trim_end();
                    prev.ends_with(';')
                };
                if before_ok {
                    let value = &rest[idx + "csrftoken=".len()..];
                    let end = value.find(';').unwrap_or(value.len());
                    return value[..end].to_string();
                }
                rest = &rest[idx + 1..];
            }
            None => return String::new(),
        }
    }
}

impl App {
    fn cookie_header(&self) -> String {
        let cookie = self.inner.lock().unwrap().cookie.clone();
        if cookie.contains('=') {
            cookie
        } else {
            format!("sessionid={cookie}")
        }
    }

    pub fn ig_fetch(
        &self,
        path: &str,
        method: &str,
        form: Option<(&str, &str)>,
    ) -> BridgeResult<Value> {
        let cookie_header = self.cookie_header();
        let url = format!("{}{}", self.config.api_base, path);
        let mut req = self
            .client
            .request(
                reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::GET),
                &url,
            )
            .header("Cookie", &cookie_header)
            .header("X-IG-App-ID", APP_ID)
            .header("User-Agent", USER_AGENT);
        if method != "GET" {
            req = req.header("X-CSRFToken", csrf_of(&cookie_header));
        }
        if let Some((k, v)) = form {
            req = req.form(&[(k, v)]);
        }
        let res = req
            .send()
            .map_err(|e| BridgeError::bad_gateway(format!("Instagram API: {e}")))?;
        let status = res.status().as_u16();
        let text = res.text().unwrap_or_default();
        let parsed: Value = if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or(Value::Null)
        };
        if !(200..300).contains(&status) {
            if status == 401 || status == 403 {
                return Err(BridgeError::bad_gateway(
                    SESSION_EXPIRED.replace("{status}", &status.to_string()),
                ));
            }
            let snippet: String = text.chars().take(160).collect();
            return Err(BridgeError::bad_gateway(format!(
                "Instagram API {status}: {snippet}"
            )));
        }
        Ok(parsed)
    }

    fn sync_begin(&self) -> bool {
        let mut g = self.inner.lock().unwrap();
        if g.cookie.is_empty() || g.syncing {
            return false;
        }
        g.syncing = true;
        true
    }

    fn sync_end(&self) {
        self.inner.lock().unwrap().syncing = false;
    }

    pub fn sync_now(self: &Arc<Self>) -> BridgeResult<()> {
        if !self.sync_begin() {
            return Ok(());
        }
        let result = self.sync_inner();
        self.sync_end();
        result
    }

    fn sync_inner(self: &Arc<Self>) -> BridgeResult<()> {
        let data = self.ig_fetch("/api/v1/direct_v2/inbox/?limit=20", "GET", None)?;
        let now = now_ms();
        let mut to_fetch: Vec<String> = Vec::new();
        {
            let mut g = self.inner.lock().unwrap();
            if let Some(v) = data.get("viewer_id").filter(|v| !v.is_null()) {
                g.my_user_id = crate::normalize::js_string(Some(v));
            }
            if let Some(viewer) = data.get("viewer") {
                let name = viewer
                    .get("full_name")
                    .filter(|v| !v.is_null())
                    .and_then(|v| crate::normalize::js_string(Some(v)))
                    .or_else(|| {
                        viewer
                            .get("username")
                            .filter(|v| !v.is_null())
                            .and_then(|v| crate::normalize::js_string(Some(v)))
                    });
                if let Some(name) = name {
                    let name = name.trim().to_string();
                    if !name.is_empty() {
                        g.self_name = name;
                    }
                }
            }
            let empty = Vec::new();
            let list = data
                .get("inbox")
                .and_then(|i| i.get("threads"))
                .and_then(|t| t.as_array())
                .unwrap_or(&empty);
            for thread in list {
                let Some(norm) = normalize_thread(thread, now) else {
                    continue;
                };
                remember_users(&mut g.thread_users, &norm.external_id, thread.get("users"));
                let prev_ts = g.threads.get(&norm.external_id).map(|t| t.ts);
                let prev_ts = prev_ts.unwrap_or(0);
                let unread = if prev_ts == norm.ts {
                    g.threads
                        .get(&norm.external_id)
                        .map(|t| t.unread)
                        .unwrap_or(norm.unread)
                } else {
                    norm.unread
                };
                g.threads.insert(
                    norm.external_id.clone(),
                    crate::state::ThreadInfo {
                        title: norm.title,
                        unread,
                        ts: norm.ts,
                        preview: norm.preview.clone(),
                    },
                );
                if norm.ts > prev_ts && g.first_sync_done && !norm.preview.is_empty() {
                    let known = g
                        .messages_by_thread
                        .get(&norm.external_id)
                        .map(|msgs| {
                            msgs.iter().any(|m| {
                                m.get("text").and_then(|t| t.as_str())
                                    == Some(norm.preview.as_str())
                            })
                        })
                        .unwrap_or(false);
                    if !known {
                        to_fetch.push(norm.external_id.clone());
                    }
                }
            }
        }
        let mut first_err: Option<BridgeError> = None;
        for thread_id in to_fetch {
            if let Err(e) = self.fetch_thread_items(&thread_id, true) {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
        self.inner.lock().unwrap().first_sync_done = true;
        match first_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    pub fn fetch_thread_items(
        self: &Arc<Self>,
        thread_id: &str,
        broadcast_new: bool,
    ) -> BridgeResult<Vec<Value>> {
        let path = format!(
            "/api/v1/direct_v2/threads/{}/?limit=30",
            percent_encode_segment(thread_id)
        );
        let data = self.ig_fetch(&path, "GET", None)?;
        let thread_obj = data.get("thread").cloned().unwrap_or(Value::Null);
        let (title, my_user_id, self_name, users_for_thread) = {
            let mut g = self.inner.lock().unwrap();
            remember_users(&mut g.thread_users, thread_id, thread_obj.get("users"));
            if let Some(v) = thread_obj.get("viewer_id").filter(|v| !v.is_null()) {
                g.my_user_id = crate::normalize::js_string(Some(v));
            }
            let title = g
                .threads
                .get(thread_id)
                .map(|t| t.title.clone())
                .unwrap_or_else(|| "Instagram".to_string());
            (
                title,
                g.my_user_id.clone(),
                g.self_name.clone(),
                g.thread_users.get(thread_id).cloned().unwrap_or_default(),
            )
        };
        let empty = Vec::new();
        let items = thread_obj
            .get("items")
            .and_then(|i| i.as_array())
            .unwrap_or(&empty);
        let now = now_ms();
        let mut normalized: Vec<Value> = Vec::new();
        for item in items.iter().rev() {
            let uid = item
                .get("user_id")
                .and_then(|v| crate::normalize::js_string(Some(v)))
                .unwrap_or_default();
            let user_name = users_for_thread.get(&uid).cloned().unwrap_or_default();
            if let Some(m) = normalize_item(
                item,
                thread_id,
                my_user_id.as_deref(),
                &title,
                &self_name,
                &user_name,
                now,
            ) {
                normalized.push(m);
            }
        }
        let result = {
            let mut g = self.inner.lock().unwrap();
            let existing = g
                .messages_by_thread
                .entry(thread_id.to_string())
                .or_default();
            let existing_ids: std::collections::HashSet<String> = existing
                .iter()
                .filter_map(|m| m.get("id").and_then(|i| i.as_str()).map(|s| s.to_string()))
                .collect();
            let mut fresh: Vec<Value> = Vec::new();
            for m in normalized {
                let id = m
                    .get("id")
                    .and_then(|i| i.as_str())
                    .unwrap_or("")
                    .to_string();
                if !existing_ids.contains(&id) {
                    existing.push(m.clone());
                    fresh.push(m);
                }
            }
            let excess = existing.len().saturating_sub(100);
            if excess > 0 {
                existing.drain(..excess);
            }
            let out = existing.clone();
            drop(g);
            if broadcast_new {
                for m in fresh {
                    if m.get("side").and_then(|s| s.as_str()) == Some("in") {
                        self.broadcast(json!({
                            "type": "message.created",
                            "conversationId": m.get("conversationId").cloned().unwrap_or(Value::Null),
                            "message": m,
                        }));
                    }
                }
            }
            out
        };
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::csrf_of;

    #[test]
    fn csrf_extracao() {
        assert_eq!(csrf_of("sessionid=x; csrftoken=abc123"), "abc123");
        assert_eq!(csrf_of("csrftoken=tok; sessionid=x"), "tok");
        assert_eq!(csrf_of("sessionid=x"), "");
        assert_eq!(csrf_of("xcsrftoken=no; csrftoken=yes"), "yes");
    }
}
