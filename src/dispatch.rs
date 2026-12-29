// Despacho partilhado HTTP/stdio (Bridge v1.7): método -> handler.
// Mesma semântica das rotas — paridade 1:1 com common/bridge-server.mjs
// restringida às capacidades reais desta bridge (sendText).
use crate::error::{BridgeError, BridgeResult};
use crate::normalize::{
    build_conversation, build_message, js_string, now_ms, percent_encode_segment,
    ConversationInput, MessageInput, CAPABILITIES, PROVIDER_ID,
};
use crate::state::App;
use serde_json::{json, Value};
use std::sync::Arc;

const MAX_CACHED_MESSAGES: usize = 100;

fn param_str(params: &Value, key: &str) -> Option<String> {
    params
        .get(key)
        .filter(|v| !v.is_null())
        .and_then(|v| js_string(Some(v)))
}

fn require_session(app: &App) -> BridgeResult<()> {
    if app.inner.lock().unwrap().cookie.is_empty() {
        return Err(BridgeError::new(
            "Instagram não ligado — importa o cookie de sessão na extensão",
            409,
        ));
    }
    Ok(())
}

fn load_messages(app: &Arc<App>, external_id: &str) -> BridgeResult<Vec<Value>> {
    require_session(app)?;
    if let Some(msgs) = app
        .inner
        .lock()
        .unwrap()
        .messages_by_thread
        .get(external_id)
    {
        return Ok(msgs.clone());
    }
    app.fetch_thread_items(external_id, false)
}

fn parse_message_limit(raw: &Value) -> BridgeResult<i64> {
    let invalid = || BridgeError::bad_request("limit inválido");
    let n: i64 = match raw {
        Value::Number(num) => {
            let f = num.as_f64().ok_or_else(invalid)?;
            if !f.is_finite() || f.fract() != 0.0 {
                return Err(invalid());
            }
            f as i64
        }
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() || !t.chars().all(|c| c.is_ascii_digit()) {
                return Err(invalid());
            }
            t.parse::<i64>().map_err(|_| invalid())?
        }
        _ => return Err(invalid()),
    };
    if n <= 0 {
        return Err(invalid());
    }
    Ok(n.min(200))
}

/// list é Message[] ascendente. Sem limit nem before devolve a lista intacta
/// (comportamento legado, array nu). Caso contrário devolve uma página.
fn paginate_messages(list: Vec<Value>, params: &Value) -> BridgeResult<Value> {
    let has_limit = params.get("limit").map(|v| !v.is_null()).unwrap_or(false);
    let has_before = params.get("before").map(|v| !v.is_null()).unwrap_or(false);
    if !has_limit && !has_before {
        return Ok(Value::Array(list));
    }
    let limit = match params.get("limit").filter(|v| !v.is_null()) {
        Some(raw) => parse_message_limit(raw)?,
        None => 50,
    };
    let mut end = list.len();
    if let Some(before) = params.get("before").and_then(|v| v.as_str()) {
        if !before.is_empty() {
            match list
                .iter()
                .position(|m| m.get("id").and_then(|i| i.as_str()) == Some(before))
            {
                Some(idx) => end = idx,
                None => return Err(BridgeError::new("cursor inválido", 410)),
            }
        }
    }
    let start = (end as i64 - limit).max(0) as usize;
    let messages: Vec<Value> = list[start..end].to_vec();
    let has_more = start > 0;
    let mut out = serde_json::Map::new();
    out.insert("messages".into(), Value::Array(messages.clone()));
    out.insert("hasMore".into(), json!(has_more));
    if has_more {
        if let Some(first) = messages.first() {
            if let Some(id) = first.get("id").cloned() {
                out.insert("nextCursor".into(), id);
            }
        }
    }
    out.insert("total".into(), json!(list.len()));
    Ok(Value::Object(out))
}

fn conversations(app: &Arc<App>) -> BridgeResult<Value> {
    if app.inner.lock().unwrap().cookie.is_empty() {
        return Ok(json!([]));
    }
    app.sync_now()?;
    let now = now_ms();
    let mut list: Vec<Value> = Vec::new();
    {
        let g = app.inner.lock().unwrap();
        for (external_id, t) in g.threads.iter() {
            list.push(build_conversation(
                &ConversationInput {
                    external_id: external_id.clone(),
                    title: t.title.clone(),
                    unread: t.unread,
                    ts: if t.ts != 0 { t.ts } else { 0 },
                    preview: t.preview.clone(),
                },
                now,
            ));
        }
    }
    list.sort_by(|a, b| {
        b.get("sortKey")
            .and_then(|v| v.as_i64())
            .unwrap_or(0)
            .cmp(&a.get("sortKey").and_then(|v| v.as_i64()).unwrap_or(0))
    });
    Ok(Value::Array(list))
}

fn write_cookie_file(app: &App, value: &str) -> BridgeResult<()> {
    let dir = &app.config.session_dir;
    std::fs::create_dir_all(dir)?;
    // Escrita atómica: tmp no mesmo dir + rename (desvio deliberado e
    // mais seguro face ao writeFileSync direto do Node).
    let tmp = dir.join("cookie.txt.tmp");
    std::fs::write(&tmp, value)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, app.config.cookie_file())?;
    Ok(())
}

fn auth_cookie(app: &Arc<App>, params: &Value) -> BridgeResult<Value> {
    let value = param_str(params, "value").unwrap_or_default();
    let value = value.trim().to_string();
    if value.is_empty() {
        return Err(BridgeError::bad_request("cookie vazio"));
    }
    {
        let mut g = app.inner.lock().unwrap();
        g.cookie = value.clone();
    }
    write_cookie_file(app, &value)?;
    match app.ig_fetch("/api/v1/direct_v2/inbox/?limit=1", "GET", None) {
        Ok(_) => {
            let mut g = app.inner.lock().unwrap();
            g.auth_state = "logged_in".to_string();
            g.auth_detail =
                "sessão por cookie (pode expirar; reimporta se a Meta der checkpoint)".to_string();
            drop(g);
            Ok(app.auth_status())
        }
        Err(e) => {
            let mut g = app.inner.lock().unwrap();
            g.auth_state = "error".to_string();
            g.auth_detail = e.message.clone();
            Err(e)
        }
    }
}

fn auth_logout(app: &App) -> BridgeResult<Value> {
    {
        let mut g = app.inner.lock().unwrap();
        g.cookie = String::new();
        g.auth_state = "logged_out".to_string();
        g.auth_detail = "sessão terminada nesta bridge".to_string();
        g.threads.clear();
        g.messages_by_thread.clear();
        g.first_sync_done = false;
    }
    // Desvio deliberado face ao rmSync recursivo da pasta de sessão do
    // Node: apaga só cookie.txt (documentado no README).
    let _ = std::fs::remove_file(app.config.cookie_file());
    Ok(json!({ "ok": true }))
}

fn send(app: &Arc<App>, params: &Value) -> BridgeResult<Value> {
    require_session(app)?;
    if params
        .get("attachments")
        .and_then(|a| a.as_array())
        .map(|a| !a.is_empty())
        .unwrap_or(false)
    {
        return Err(BridgeError::not_implemented(
            "envio de mídia ainda não suportado nesta bridge (501)",
        ));
    }
    let conversation_id = param_str(params, "conversationId").unwrap_or_default();
    let external_id = match conversation_id.find(':') {
        Some(idx) => conversation_id[idx + 1..].to_string(),
        None => conversation_id.clone(),
    };
    let text = param_str(params, "text").unwrap_or_default();
    let path = format!(
        "/api/v1/direct_v2/threads/{}/items/",
        percent_encode_segment(&external_id)
    );
    let data = app.ig_fetch(&path, "POST", Some(("text", &text)))?;
    let item_id = data
        .get("id")
        .filter(|v| !v.is_null())
        .and_then(|v| js_string(Some(v)))
        .or_else(|| {
            data.get("item")
                .and_then(|i| i.get("id"))
                .filter(|v| !v.is_null())
                .and_then(|v| js_string(Some(v)))
        })
        .unwrap_or_else(|| format!("out-{}", now_ms()));
    let (self_name,) = {
        let g = app.inner.lock().unwrap();
        (g.self_name.clone(),)
    };
    let reply_to = params.get("replyTo").filter(|v| !v.is_null()).cloned();
    let ts = now_ms();
    let message = build_message(&MessageInput {
        id: format!("{external_id}:{item_id}"),
        conversation_id: format!("{PROVIDER_ID}:{external_id}"),
        side: "out".to_string(),
        author_name: if self_name.is_empty() {
            "Eu".to_string()
        } else {
            self_name
        },
        text: text.clone(),
        ts,
        status: "delivered".to_string(),
        reply_to,
        attachments: None,
    });
    {
        let mut g = app.inner.lock().unwrap();
        let list = g.messages_by_thread.entry(external_id.clone()).or_default();
        list.push(message.clone());
        let excess = list.len().saturating_sub(MAX_CACHED_MESSAGES);
        if excess > 0 {
            list.drain(..excess);
        }
        if let Some(info) = g.threads.get_mut(&external_id) {
            info.ts = ts;
            info.preview = text.clone();
        }
    }
    Ok(message)
}

pub fn dispatch(app: &Arc<App>, method: &str, params: &Value) -> BridgeResult<Value> {
    let params = if params.is_null() {
        &Value::Object(Default::default())
    } else {
        params
    };
    match method {
        "health" => Ok(json!({ "ok": true })),
        "capabilities" => Ok(json!({
            "capabilities": CAPABILITIES,
            "protocol": "bridge/1.7",
            "features": ["messages.page"],
        })),
        "conversations" => conversations(app),
        "messages" => {
            let conversation_id = param_str(params, "conversationId").unwrap_or_default();
            let list = load_messages(app, &conversation_id)?;
            paginate_messages(list, params)
        }
        "send" => send(app, params),
        "edit" => Err(BridgeError::not_implemented(
            "o Instagram web não expõe edição de DM nesta API",
        )),
        "react" => Err(BridgeError::not_implemented(
            "reações não suportadas nesta bridge (501)",
        )),
        "typing" => Err(BridgeError::not_implemented(
            "typing não implementado nesta bridge",
        )),
        "read" => Err(BridgeError::not_implemented(
            "read não implementado nesta bridge",
        )),
        "delete" => Err(BridgeError::not_implemented(
            "delete não implementado nesta bridge",
        )),
        "search" => Err(BridgeError::not_implemented(
            "search não implementado nesta bridge",
        )),
        "hide" => Err(BridgeError::not_found("hide não implementado nesta bridge")),
        "getMedia" => Err(BridgeError::not_found("media não suportado nesta bridge")),
        "getMediaFile" => Err(BridgeError::not_found("media não encontrada")),
        "authStatus" => Ok(app.auth_status()),
        "authQr" => Err(BridgeError::bad_request(
            "o Instagram liga-se por cookie, não por QR",
        )),
        "authCookie" => auth_cookie(app, params),
        "authLogout" => auth_logout(app),
        "setupInstall" | "setupCancel" => Err(BridgeError::not_implemented(
            "setup não suportado nesta bridge",
        )),
        _ => Err(BridgeError::not_found(format!(
            "método desconhecido: {method}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msgs(n: usize) -> Vec<Value> {
        (0..n).map(|i| json!({ "id": format!("t:m{i}") })).collect()
    }

    #[test]
    fn paginacao_legada_e_pagina() {
        let all = paginate_messages(msgs(3), &json!({})).unwrap();
        assert!(all.is_array());
        let page = paginate_messages(msgs(120), &json!({ "limit": 50 })).unwrap();
        // ASC: última página de 50 = m70..m119
        assert_eq!(page["messages"].as_array().unwrap().len(), 50);
        assert_eq!(page["messages"][0]["id"], "t:m70");
        assert_eq!(page["hasMore"], true);
        assert_eq!(page["nextCursor"], "t:m70");
        assert_eq!(page["total"], 120);
    }

    #[test]
    fn paginacao_cursor_e_erros() {
        let page = paginate_messages(msgs(10), &json!({ "before": "t:m3" })).unwrap();
        assert_eq!(page["messages"].as_array().unwrap().len(), 3);
        assert_eq!(page["hasMore"], false);
        assert!(paginate_messages(msgs(3), &json!({ "before": "t:zzz" })).is_err());
        let err = paginate_messages(msgs(3), &json!({ "limit": 0 })).unwrap_err();
        assert_eq!(err.status, 400);
        let err = paginate_messages(msgs(3), &json!({ "limit": "abc" })).unwrap_err();
        assert_eq!(err.status, 400);
        // limit acima do máximo é cortado para 200, não erro
        let page = paginate_messages(msgs(250), &json!({ "limit": 9999 })).unwrap();
        assert_eq!(page["messages"].as_array().unwrap().len(), 200);
    }

    #[test]
    fn rotas_501_e_404_honestas() {
        let cfg = crate::config::Config {
            port: 0,
            api_base: "http://127.0.0.1:1".into(),
            session_dir: std::env::temp_dir(),
            poll_ms: 0,
            stdio: false,
            bridge_token: None,
        };
        let app = App::new(cfg);
        assert_eq!(dispatch(&app, "edit", &json!({})).unwrap_err().status, 501);
        assert_eq!(dispatch(&app, "react", &json!({})).unwrap_err().status, 501);
        assert_eq!(
            dispatch(&app, "typing", &json!({})).unwrap_err().status,
            501
        );
        assert_eq!(
            dispatch(&app, "search", &json!({})).unwrap_err().status,
            501
        );
        assert_eq!(dispatch(&app, "hide", &json!({})).unwrap_err().status, 404);
        assert_eq!(
            dispatch(&app, "getMedia", &json!({})).unwrap_err().status,
            404
        );
        assert_eq!(
            dispatch(&app, "getMediaFile", &json!({}))
                .unwrap_err()
                .status,
            404
        );
        assert_eq!(
            dispatch(&app, "setupInstall", &json!({}))
                .unwrap_err()
                .status,
            501
        );
        assert_eq!(
            dispatch(&app, "authQr", &json!({})).unwrap_err().status,
            400
        );
        assert_eq!(
            dispatch(&app, "metodoX", &json!({})).unwrap_err().status,
            404
        );
        assert_eq!(
            dispatch(&app, "health", &json!({})).unwrap(),
            json!({ "ok": true })
        );
        let caps = dispatch(&app, "capabilities", &json!({})).unwrap();
        assert_eq!(caps["capabilities"], json!(["sendText"]));
        assert_eq!(caps["protocol"], "bridge/1.7");
        // sem cookie: conversations=[] e messages=409
        assert_eq!(
            dispatch(&app, "conversations", &json!({})).unwrap(),
            json!([])
        );
        assert_eq!(
            dispatch(&app, "messages", &json!({ "conversationId": "t1" }))
                .unwrap_err()
                .status,
            409
        );
    }
}
