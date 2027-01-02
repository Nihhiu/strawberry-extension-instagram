// Cliente do cliente web atual do Instagram — isolado de propósito:
// se a API mudar, troca-se só aqui.
//
// NOTA (2026): o REST /api/v1/direct_v2 do www morreu — devolve a página
// de login (404 HTML) mesmo com sessão válida. O cliente web passou a
// usar Relay GraphQL (PolarisDirectInboxQuery & cia.), que é o que este
// módulo fala. Protocolo reimplementado em Rust a partir do formato
// público das operações web (sem copiar código de terceiros).
use crate::error::{BridgeError, BridgeResult};
use crate::normalize::{
    build_message, format_attachment_meta, initials_of, js_string, now_ms, ts_ms, MessageInput,
};
use crate::state::{remember_users, App};
use serde_json::{json, Value};
use std::sync::Arc;

const APP_ID: &str = "936619743392459";
const ASBD_ID: &str = "359341";
const QPL_FLOW: &str = "354954279";
// UA de browser real: UA não-browser leva a Meta a responder a página de
// login (404 HTML) mesmo com cookie válido.
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/155.0.0.0 Safari/537.36";
const SESSION_EXPIRED: &str =
    "Instagram rejeitou a sessão ({status}) — cookie expirado ou checkpoint pendente; importa um cookie novo do browser";

const DOC_INBOX: &str = "27909866362025854";
const DOC_THREAD_DETAIL: &str = "29619996517588618";
const DOC_TEXT_SEND: &str = "26911679871773184";
const DOC_MARK_READ: &str = "27399783383056109";
const DOC_PROBE: &str = "28374543635529813";

/// A Meta responde à página de login (HTML) quando não reconhece a sessão
/// — tipicamente 404, não 401. Detetar pelo corpo evita despejar HTML cru.
fn looks_like_login_page(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with('<')
        && (text.contains("not-logged-in")
            || text.contains("<!DOCTYPE")
            || text.contains("<html"))
}

fn session_expired(status: u16) -> BridgeError {
    BridgeError::bad_gateway(SESSION_EXPIRED.replace("{status}", &status.to_string()))
}

/// `sessionid` presente e não-vazio no header colado (fronteira como no
/// `csrf_of`: início ou `;` antes do nome).
pub fn has_session_cookie(cookie_header: &str) -> bool {
    let mut rest = cookie_header;
    loop {
        match rest.find("sessionid=") {
            Some(idx) => {
                let before_ok = idx == 0 || rest[..idx].trim_end().ends_with(';');
                if before_ok {
                    let value = &rest[idx + "sessionid=".len()..];
                    let end = value.find(';').unwrap_or(value.len());
                    if !value[..end].trim().is_empty() {
                        return true;
                    }
                }
                rest = &rest[idx + 1..];
            }
            None => return false,
        }
    }
}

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

/// Meta jazoest = "2" + soma dos char codes de fb_dtsg.
fn jazoest_of(fb_dtsg: &str) -> String {
    let sum: u32 = fb_dtsg.encode_utf16().map(u32::from).sum();
    format!("2{sum}")
}

fn base36(mut n: u64) -> String {
    if n == 0 {
        return "0".to_string();
    }
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    while n > 0 {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// Procura o primeiro needle e lê o token a seguir (tolerante a JSON
/// escapado \"...\" e a JSON puro "...").
fn extract_token(html: &str, needles: &[&str]) -> String {
    for needle in needles {
        if let Some(idx) = html.find(needle) {
            let rest = &html[idx + needle.len()..];
            let token: String = rest
                .chars()
                .skip_while(|c| *c == '"' || *c == '\\')
                .take_while(|c| *c != '"' && *c != '\\')
                .collect();
            if !token.is_empty() {
                return token;
            }
        }
    }
    String::new()
}

fn extract_lsd(html: &str) -> String {
    extract_token(
        html,
        &[
            "\"LSD\",[],{\"token\":\"",
            "\\\"LSD\\\",[],{\\\"token\\\":\\\"",
            "\"lsd\":\"",
            "\\\"lsd\\\":\\\"",
        ],
    )
}

fn extract_fb_dtsg(html: &str) -> String {
    extract_token(
        html,
        &[
            "DTSGInitialData\",[],{\"token\":\"",
            "DTSGInitialData\\\",[],{\\\"token\\\":\\\"",
            "\"dtsg\":{\"token\":\"",
            "\"fb_dtsg\":\"",
            "\\\"fb_dtsg\\\":\\\"",
        ],
    )
}

/// (now_ms << 22) | random22 — o web ordena por offline_threading_id.
fn offline_candidate(now: i64, rand22: u64) -> u64 {
    ((now.max(0) as u64) << 22) | (rand22 & 0x3f_ffff)
}

static UUID_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn pseudo_uuid() -> String {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let c = UUID_COUNTER.fetch_add(0x9e37_79b9_7f4a_7c15, std::sync::atomic::Ordering::Relaxed);
    let mut x = n ^ c ^ (std::process::id() as u64).wrapping_mul(0x2545_f491_4f6c_dd1d);
    let mut bytes = [0u8; 16];
    for b in bytes.iter_mut() {
        // xorshift64*
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        *b = (x.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 56) as u8;
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

fn node_ts(node: &Value) -> i64 {
    ts_ms(
        node.get("timestamp_ms")
            .filter(|v| !v.is_null())
            .or_else(|| node.get("timestamp")),
        0,
    )
}

fn text_of(node: &Value) -> String {
    let pick = |v: Option<&Value>| {
        v.filter(|v| !v.is_null())
            .and_then(|v| js_string(Some(v)))
            .unwrap_or_default()
    };
    let direct = pick(node.get("text_body"));
    if !direct.is_empty() {
        return direct;
    }
    match node.get("content") {
        Some(content) => {
            let a = pick(content.get("text_body"));
            if !a.is_empty() {
                return a;
            }
            pick(content.get("xma_text_body"))
        }
        None => String::new(),
    }
}

/// Nós de mensagem slide da thread: slide_messages (Relay edges newest-first,
/// ou array) ou, no fallback legado, items[] mapeados para o mesmo shape.
fn slide_nodes(thread: &Value) -> Vec<Value> {
    match thread.get("slide_messages") {
        Some(Value::Array(arr)) => arr
            .iter()
            .map(|n| n.get("node").filter(|v| !v.is_null()).cloned().unwrap_or_else(|| n.clone()))
            .collect(),
        Some(sm) => match sm.get("edges").and_then(|e| e.as_array()) {
            Some(edges) => edges
                .iter()
                .filter_map(|e| e.get("node").cloned())
                .collect(),
            None => Vec::new(),
        },
        None => match thread.get("items").and_then(|i| i.as_array()) {
            Some(items) => items
                .iter()
                .map(|i| {
                    json!({
                        "id": i.get("item_id").cloned().unwrap_or_else(|| i.get("id").cloned().unwrap_or(Value::Null)),
                        "sender_fbid": i.get("user_id").cloned().unwrap_or(Value::Null),
                        "content_type": "TEXT",
                        "text_body": i.get("text").cloned().unwrap_or(Value::Null),
                        "timestamp_ms": i.get("timestamp").cloned().unwrap_or(Value::Null),
                    })
                })
                .collect(),
            None => Vec::new(),
        },
    }
}

fn is_system_node(node: &Value) -> bool {
    let ct = node
        .get("content_type")
        .and_then(|v| js_string(Some(v)))
        .unwrap_or_default()
        .to_uppercase();
    ct.contains("REACTION_LOG")
        || ct.contains("ACTION_LOG")
        || ct.contains("ADMIN_TEXT")
        || ct.contains("VIDEO_CALL_EVENT")
}

/// Placeholder + mime para nós de mídia sem texto (v1: texto apenas; a
/// mídia em si não é descarregada nesta bridge).
fn media_placeholder(node: &Value) -> Option<(String, &'static str)> {
    let typename = node
        .get("content")
        .and_then(|c| c.get("__typename"))
        .and_then(|v| js_string(Some(v)))
        .unwrap_or_default();
    if typename.contains("Image") {
        Some(("Foto do Instagram".to_string(), "image/jpeg"))
    } else if typename.contains("Video") {
        Some(("Vídeo do Instagram".to_string(), "video/mp4"))
    } else if typename.contains("Audio") {
        Some(("Áudio do Instagram".to_string(), "audio/mp4"))
    } else if typename.contains("AnimatedMedia") {
        Some(("GIF do Instagram".to_string(), "image/gif"))
    } else if typename.contains("XMA") {
        Some(("Publicação partilhada".to_string(), "image/jpeg"))
    } else if node.get("content").is_some() {
        Some(("anexo".to_string(), "application/octet-stream"))
    } else {
        None
    }
}

/// URL canónico de uma publicação/reel partilhados (nó XMA do thread
/// detail: content.xma.target_url, com query de tracking). Devolve limpo
/// (`https://www.instagram.com/reel/<code>/` ou `/p/<code>/`) para a app
/// linkificar no texto; None quando não há URL de publicação utilizável.
fn xma_target_url(node: &Value) -> Option<String> {
    let raw = js_string(node.pointer("/content/xma/target_url"))
        .or_else(|| js_string(node.pointer("/content/target_url")))
        .or_else(|| js_string(node.pointer("/xma/target_url")))
        .or_else(|| js_string(node.get("target_url")))?;
    let cut = raw.find(|c| c == '?' || c == '#').unwrap_or(raw.len());
    let url = raw[..cut].trim();
    let ok = url.starts_with("https://www.instagram.com/reel/")
        || url.starts_with("https://www.instagram.com/p/");
    if !ok {
        return None;
    }
    let mut u = url.to_string();
    if !u.ends_with('/') {
        u.push('/');
    }
    Some(u)
}

/// Grupo vs DM + participantes a partir do payload da thread GraphQL.
/// Grupo quando: is_group, thread_subtype com GROUP, ou ≥2 users além do
/// viewer (a lista `users` já exclui o viewer; DM tem exatamente 1 outro).
/// Members: [{id=igid, name, initials, role:"admin"?}] sem o viewer, para a
/// app derivar kind='group' + drawer de grupo. Ids são os igids — os mesmos
/// externalId das DMs individuais dessas pessoas.
fn thread_group_info(
    thread: &Value,
    my_user_id: Option<&str>,
    viewer_fbid: Option<&str>,
) -> (bool, Vec<Value>) {
    let subtype = js_string(thread.get("thread_subtype")).unwrap_or_default();
    let flagged = matches!(thread.get("is_group"), Some(Value::Bool(true)))
        || subtype.contains("GROUP");
    let admins: Vec<String> = thread
        .get("admin_user_ids")
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| js_string(Some(v)))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let mut members: Vec<Value> = Vec::new();
    if let Some(users) = thread.get("users").and_then(|u| u.as_array()) {
        for u in users {
            let id = js_string(u.get("id"))
                .or_else(|| js_string(u.get("pk")))
                .unwrap_or_default();
            if id.is_empty() {
                continue;
            }
            let fbid = js_string(u.get("interop_messaging_user_fbid")).unwrap_or_default();
            let is_viewer = my_user_id.map(|me| me == id.as_str()).unwrap_or(false)
                || viewer_fbid
                    .map(|vf| !vf.is_empty() && vf == fbid.as_str())
                    .unwrap_or(false);
            if is_viewer {
                continue;
            }
            let name = js_string(u.get("full_name"))
                .filter(|s| !s.trim().is_empty())
                .or_else(|| js_string(u.get("username")))
                .unwrap_or_default();
            let mut m = json!({
                "id": id,
                "name": name,
                "initials": initials_of(&name),
            });
            if admins.contains(&id) {
                m["role"] = json!("admin");
            }
            members.push(m);
        }
    }
    (flagged || members.len() >= 2, members)
}

fn sender_is_self(
    node: &Value,
    viewer_fbid: Option<&str>,
    fbid_to_igid: &std::collections::HashMap<String, String>,
    my_user_id: Option<&str>,
) -> bool {
    let sender = js_string(node.get("sender_fbid")).unwrap_or_default();
    if sender.is_empty() {
        return false;
    }
    if let Some(vf) = viewer_fbid {
        if !vf.is_empty() && sender == vf {
            return true;
        }
    }
    if let Some(me) = my_user_id {
        if !me.is_empty() {
            if sender == me {
                return true;
            }
            if fbid_to_igid.get(&sender).map(|s| s.as_str()) == Some(me) {
                return true;
            }
        }
    }
    false
}

/// Não-lidas = nós incoming com timestamp_ms > watermark do viewer nos
/// slide_read_receipts. marked_as_unread sem contagem visível conta 1.
fn count_unread(nodes: &[Value], viewer_fbid: Option<&str>, watermark: i64, marked: bool) -> i64 {
    let vf = viewer_fbid.filter(|s| !s.is_empty());
    let count = nodes
        .iter()
        .filter(|n| {
            let sender = js_string(n.get("sender_fbid")).unwrap_or_default();
            let mine = vf.map(|v| sender == v).unwrap_or(false);
            !mine && node_ts(n) > watermark
        })
        .count() as i64;
    if count == 0 && marked {
        1
    } else {
        count
    }
}

fn watermark_for(thread: &Value, viewer_fbid: Option<&str>) -> i64 {
    let vf = match viewer_fbid {
        Some(v) if !v.is_empty() => v,
        _ => return 0,
    };
    let receipts = match thread.get("slide_read_receipts").and_then(|r| r.as_array()) {
        Some(r) => r,
        None => return 0,
    };
    for r in receipts {
        let participant = js_string(r.get("participant_fbid")).unwrap_or_default();
        if participant == vf {
            return ts_ms(r.get("watermark_timestamp_ms"), 0);
        }
    }
    0
}

/// fbid -> igid a partir de users[] (+ viewer) de um payload de thread.
fn add_fbid_map(
    map: &mut std::collections::HashMap<String, std::collections::HashMap<String, String>>,
    thread_id: &str,
    thread: &Value,
) {
    let entry = map.entry(thread_id.to_string()).or_default();
    if let Some(users) = thread.get("users").and_then(|u| u.as_array()) {
        for u in users {
            let fbid = js_string(u.get("interop_messaging_user_fbid")).unwrap_or_default();
            let igid = u
                .get("id")
                .filter(|v| !v.is_null())
                .or_else(|| u.get("pk"))
                .and_then(|v| js_string(Some(v)))
                .unwrap_or_default();
            if !fbid.is_empty() && !igid.is_empty() {
                entry.insert(fbid, igid);
            }
        }
    }
    let viewer_fbid = thread
        .get("viewer")
        .and_then(|v| v.get("interop_messaging_user_fbid"))
        .and_then(|v| js_string(Some(v)))
        .unwrap_or_default();
    let viewer_id = js_string(thread.get("viewer_id")).unwrap_or_default();
    if !viewer_fbid.is_empty() && !viewer_id.is_empty() {
        entry.insert(viewer_fbid, viewer_id);
    }
}

fn resolve_viewer_fbid(
    thread: &Value,
    fbid_to_igid: &std::collections::HashMap<String, String>,
    my_user_id: Option<&str>,
) -> Option<String> {
    let direct = thread
        .get("viewer")
        .and_then(|v| v.get("interop_messaging_user_fbid"))
        .and_then(|v| js_string(Some(v)))
        .filter(|s| !s.is_empty());
    if direct.is_some() {
        return direct;
    }
    let viewer_id = js_string(thread.get("viewer_id"))
        .filter(|s| !s.is_empty())
        .or_else(|| my_user_id.map(|s| s.to_string()));
    let viewer_id = viewer_id?;
    fbid_to_igid
        .iter()
        .find(|(_, igid)| igid.as_str() == viewer_id.as_str())
        .map(|(fbid, _)| fbid.clone())
}

fn graphql_thread_title(thread: &Value, my_user_id: Option<&str>) -> String {
    let titled = js_string(thread.get("thread_title"))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(t) = titled {
        return t;
    }
    let user_name = |u: &Value| -> String {
        let full = js_string(u.get("full_name")).unwrap_or_default();
        let trimmed = full.trim().to_string();
        if !trimmed.is_empty() {
            return trimmed;
        }
        js_string(u.get("username"))
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let users = thread.get("users").and_then(|u| u.as_array());
    // usersWithoutViewer primeiro; depois users excluindo o viewer.
    if let Some(without) = thread.get("usersWithoutViewer").and_then(|u| u.as_array()) {
        for u in without {
            let name = user_name(u);
            if !name.is_empty() {
                return name;
            }
        }
    }
    if let Some(users) = users {
        for u in users {
            let igid = u
                .get("id")
                .filter(|v| !v.is_null())
                .or_else(|| u.get("pk"))
                .and_then(|v| js_string(Some(v)))
                .unwrap_or_default();
            if my_user_id.is_some() && igid == my_user_id.unwrap_or("") {
                continue;
            }
            let name = user_name(u);
            if !name.is_empty() {
                return name;
            }
        }
        if let Some(first) = users.first() {
            let name = user_name(first);
            if !name.is_empty() {
                return name;
            }
        }
    }
    "Instagram".to_string()
}

/// item id "mid.$..." dentro de uma resposta GraphQL (procura recursiva).
pub fn find_mid(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => {
            if s.contains("mid.$") {
                Some(s.clone())
            } else {
                None
            }
        }
        Value::Array(arr) => arr.iter().filter_map(find_mid).next(),
        Value::Object(obj) => obj.values().filter_map(find_mid).next(),
        _ => None,
    }
}

/// Extrai o item id ("mid.$...") de um replyTo no formato da app
/// (objeto {id, author, text} ou string "{thread}:{item}" /
/// "{provider}:{thread}:{item}" / item puro).
pub fn reply_item_id(reply_to: &Value) -> Option<String> {
    let s = js_string(Some(reply_to))
        .or_else(|| reply_to.get("id").and_then(|v| js_string(Some(v))))?;
    if let Some(idx) = s.find("mid.$") {
        return Some(s[idx..].to_string());
    }
    let tail = s.rsplit(':').next().unwrap_or(&s).to_string();
    if tail.is_empty() {
        None
    } else {
        Some(tail)
    }
}

#[allow(clippy::too_many_arguments)]
fn normalize_slide_node(
    node: &Value,
    thread_id: &str,
    title: &str,
    self_name: &str,
    users_igid: &std::collections::HashMap<String, String>,
    fbid_to_igid: &std::collections::HashMap<String, String>,
    viewer_fbid: Option<&str>,
    my_user_id: Option<&str>,
    fallback_now: i64,
) -> Option<Value> {
    if is_system_node(node) {
        return None;
    }
    let node_id = js_string(node.get("id")).unwrap_or_default();
    if node_id.is_empty() {
        return None;
    }
    let from_me = sender_is_self(node, viewer_fbid, fbid_to_igid, my_user_id);
    let mut text = text_of(node);
    let mut attachments: Option<Vec<Value>> = None;
    if text.trim().is_empty() {
        // Publicação/reel partilhados: o link canónico vale mais que o
        // placeholder de imagem — a app linkifica URLs no texto.
        if let Some(url) = xma_target_url(node) {
            text = url;
        } else {
            let (name, mime) = media_placeholder(node)?;
            text = format!("[{name}]");
            attachments = Some(vec![json!({
                "name": name,
                "meta": format_attachment_meta(Some(mime), None),
            })]);
        }
    }
    let clean = |v: &str| -> String {
        let s = v.trim();
        if s.is_empty() {
            String::new()
        } else {
            s.to_string()
        }
    };
    let author_name = if from_me {
        let c = clean(self_name);
        if c.is_empty() {
            "Eu".to_string()
        } else {
            c
        }
    } else {
        let sender = js_string(node.get("sender_fbid")).unwrap_or_default();
        let igid = fbid_to_igid
            .get(&sender)
            .cloned()
            .unwrap_or_else(|| sender.clone());
        let c = clean(users_igid.get(&igid).map(|s| s.as_str()).unwrap_or(""));
        let c = if c.is_empty() {
            clean(title)
        } else {
            c
        };
        if c.is_empty() {
            "Instagram".to_string()
        } else {
            c
        }
    };
    let ts = {
        let t = node_ts(node);
        if t > 0 {
            t
        } else {
            fallback_now
        }
    };
    // Contrato da app: replyTo é objeto {id, author, text} — nunca string
    // solta (a UI lê .text/.author). O nó citado pode vir embutido em
    // replied_to_message (thread detail); sem ele, author/text ficam vazios
    // aqui e enrich_reply_quotes preenche a partir da mesma página.
    let reply_to = js_string(node.get("replied_to_message_id"))
        .filter(|s| !s.is_empty())
        .map(|mid| {
            let mut author = String::new();
            let mut text = String::new();
            let mut author_is_you = false;
            if let Some(q) = node.get("replied_to_message").filter(|v| v.is_object()) {
                text = text_of(q);
                if text.trim().is_empty() {
                    if let Some(url) = xma_target_url(q) {
                        text = url;
                    } else if let Some((name, _)) = media_placeholder(q) {
                        text = format!("[{name}]");
                    }
                }
                if sender_is_self(q, viewer_fbid, fbid_to_igid, my_user_id) {
                    author_is_you = true;
                    let c = clean(self_name);
                    author = if c.is_empty() { "Eu".to_string() } else { c };
                } else {
                    let sender = js_string(q.get("sender_fbid")).unwrap_or_default();
                    let igid = fbid_to_igid.get(&sender).cloned().unwrap_or(sender);
                    author = clean(users_igid.get(&igid).map(|s| s.as_str()).unwrap_or(""));
                }
            }
            let mut obj = json!({
                "id": format!("{thread_id}:{mid}"),
                "author": author,
                "text": text,
            });
            if author_is_you {
                obj["authorIsYou"] = json!(true);
            }
            obj
        });
    Some(build_message(&MessageInput {
        id: format!("{thread_id}:{node_id}"),
        conversation_id: format!("com.strawberry.instagram:{thread_id}"),
        side: if from_me { "out" } else { "in" }.to_string(),
        author_name,
        text,
        ts,
        status: if from_me {
            "delivered".to_string()
        } else {
            "received".to_string()
        },
        reply_to,
        attachments,
    }))
}

/// Preenche `replyTo.author`/`replyTo.text` vazios a partir das mensagens da
/// mesma página (a citação está quase sempre nas últimas 30). Mensagens
/// normalizadas, ascendente ou não — a ordem não importa.
fn enrich_reply_quotes(messages: &mut [Value]) {
    let mut by_id: std::collections::HashMap<String, (String, String, bool)> =
        std::collections::HashMap::new();
    for m in messages.iter() {
        let id = js_string(m.get("id")).unwrap_or_default();
        if id.is_empty() {
            continue;
        }
        by_id.insert(
            id,
            (
                js_string(m.get("authorName")).unwrap_or_default(),
                js_string(m.get("text")).unwrap_or_default(),
                m.get("side").and_then(|s| s.as_str()) == Some("out"),
            ),
        );
    }
    for m in messages.iter_mut() {
        let Some(rt) = m.get_mut("replyTo").and_then(|v| v.as_object_mut()) else {
            continue;
        };
        let rid = js_string(rt.get("id")).unwrap_or_default();
        let Some((author, text, is_out)) = by_id.get(&rid).cloned() else {
            continue;
        };
        let text_empty = js_string(rt.get("text")).unwrap_or_default().trim().is_empty();
        if text_empty && !text.is_empty() {
            rt.insert("text".into(), json!(text));
        }
        let author_empty = js_string(rt.get("author")).unwrap_or_default().trim().is_empty();
        if author_empty && !author.is_empty() {
            rt.insert("author".into(), json!(author));
        }
        if is_out {
            rt.insert("authorIsYou".into(), json!(true));
        }
    }
}

impl App {
    fn origin(&self) -> String {
        self.config.api_base.trim_end_matches('/').to_string()
    }

    /// Jar em memória: semente = cookie colado (normalizado), depois
    /// absorve os Set-Cookie de cada resposta (ds_user_id, rur, mid…).
    fn cookie_jar(&self) -> String {
        let mut g = self.inner.lock().unwrap();
        if g.jar_cookie.is_empty() {
            let raw = g.cookie.trim();
            g.jar_cookie = if raw.is_empty() {
                String::new()
            } else if raw.contains('=') {
                raw.to_string()
            } else {
                format!("sessionid={raw}")
            };
        }
        g.jar_cookie.clone()
    }

    fn absorb_response(&self, headers: &reqwest::header::HeaderMap) {
        let mut sets: Vec<String> = Vec::new();
        for v in headers.get_all(reqwest::header::SET_COOKIE).iter() {
            if let Ok(s) = v.to_str() {
                sets.push(s.to_string());
            }
        }
        let claim = headers
            .get("x-ig-set-www-claim")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty());
        if sets.is_empty() && claim.is_none() {
            return;
        }
        let mut g = self.inner.lock().unwrap();
        if let Some(c) = claim {
            g.www_claim = c;
        }
        if !sets.is_empty() {
            let mut parts: Vec<String> = g
                .jar_cookie
                .split(';')
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .collect();
            for set in &sets {
                let kv = set.split(';').next().unwrap_or("").trim().to_string();
                if let Some(eq) = kv.find('=') {
                    let name = &kv[..eq];
                    parts.retain(|p| !p.starts_with(&format!("{name}=")));
                    if !kv[eq + 1..].is_empty() {
                        parts.push(kv);
                    }
                }
            }
            g.jar_cookie = parts.join("; ");
        }
    }

    /// Limpa jar/tokens/claim (cookie novo ou logout): nunca reutilizar a
    /// sessão GraphQL da conta anterior.
    pub fn reset_gql_session(&self) {
        let mut g = self.inner.lock().unwrap();
        g.jar_cookie = String::new();
        g.lsd = String::new();
        g.fb_dtsg = String::new();
        g.jazoest = String::new();
        g.www_claim = String::new();
        g.req_counter = 0;
    }

    fn bootstrap_tokens(&self) -> BridgeResult<()> {
        {
            let g = self.inner.lock().unwrap();
            if !g.lsd.is_empty() && !g.fb_dtsg.is_empty() {
                return Ok(());
            }
        }
        let jar = self.cookie_jar();
        let url = format!("{}/", self.origin());
        let res = self
            .client
            .get(&url)
            .header("Cookie", &jar)
            .header("User-Agent", USER_AGENT)
            .header("Accept", "text/html,application/xhtml+xml")
            .header("Accept-Language", "en-US,en;q=0.9")
            .header("Sec-Fetch-Site", "none")
            .header("Sec-Fetch-Mode", "navigate")
            .header("Sec-Fetch-Dest", "document")
            .send()
            .map_err(|e| BridgeError::bad_gateway(format!("Instagram API: {e}")))?;
        let status = res.status().as_u16();
        let headers = res.headers().clone();
        self.absorb_response(&headers);
        let html = res.text().unwrap_or_default();
        let lsd = extract_lsd(&html);
        let fb_dtsg = extract_fb_dtsg(&html);
        if !lsd.is_empty() || !fb_dtsg.is_empty() {
            let mut g = self.inner.lock().unwrap();
            if !lsd.is_empty() {
                g.lsd = lsd;
            }
            if !fb_dtsg.is_empty() {
                g.jazoest = jazoest_of(&fb_dtsg);
                g.fb_dtsg = fb_dtsg;
            }
            return Ok(());
        }
        if status == 401 || status == 403 || looks_like_login_page(&html) {
            return Err(session_expired(status));
        }
        let snippet: String = html.chars().take(160).collect();
        Err(BridgeError::bad_gateway(format!(
            "Instagram API {status}: tokens GraphQL em falta — {snippet}"
        )))
    }

    /// POST Relay GraphQL com os headers do cliente web. Devolve o JSON
    /// completo ({data, errors?}); erros auth -> SESSION_EXPIRED.
    pub fn post_graphql(
        &self,
        friendly: &str,
        doc_id: &str,
        variables: Value,
        referer: &str,
    ) -> BridgeResult<Value> {
        self.bootstrap_tokens()?;
        let (jar, lsd, fb_dtsg, jazoest, claim, req) = {
            let mut g = self.inner.lock().unwrap();
            if g.jar_cookie.is_empty() {
                drop(g);
                let jar = self.cookie_jar();
                let mut g = self.inner.lock().unwrap();
                g.req_counter += 1;
                (
                    jar,
                    g.lsd.clone(),
                    g.fb_dtsg.clone(),
                    g.jazoest.clone(),
                    if g.www_claim.is_empty() {
                        "0".to_string()
                    } else {
                        g.www_claim.clone()
                    },
                    g.req_counter,
                )
            } else {
                g.req_counter += 1;
                (
                    g.jar_cookie.clone(),
                    g.lsd.clone(),
                    g.fb_dtsg.clone(),
                    g.jazoest.clone(),
                    if g.www_claim.is_empty() {
                        "0".to_string()
                    } else {
                        g.www_claim.clone()
                    },
                    g.req_counter,
                )
            }
        };
        let csrf = csrf_of(&jar);
        let params: Vec<(String, String)> = vec![
            ("__d".into(), "www".into()),
            ("__user".into(), "0".into()),
            ("__a".into(), "1".into()),
            ("__req".into(), base36(req)),
            ("fb_dtsg".into(), fb_dtsg),
            ("jazoest".into(), jazoest),
            ("lsd".into(), lsd.clone()),
            (
                "__crn".into(),
                "comet.igweb.PolarisDirectInboxRoute".into(),
            ),
            ("fb_api_caller_class".into(), "RelayModern".into()),
            ("fb_api_req_friendly_name".into(), friendly.to_string()),
            ("server_timestamps".into(), "true".into()),
            ("qpl_active_flow_ids".into(), QPL_FLOW.into()),
            (
                "fb_api_analytics_tags".into(),
                json!([format!("qpl_active_flow_ids={QPL_FLOW}")]).to_string(),
            ),
            (
                "variables".into(),
                serde_json::to_string(&variables).unwrap_or_else(|_| "{}".into()),
            ),
            ("doc_id".into(), doc_id.to_string()),
        ];
        let url = format!("{}/api/graphql", self.origin());
        let res = self
            .client
            .post(&url)
            .header("Cookie", &jar)
            .header("User-Agent", USER_AGENT)
            .header("X-IG-App-ID", APP_ID)
            .header("X-Asbd-Id", ASBD_ID)
            .header("X-CSRFToken", &csrf)
            .header("X-Fb-Lsd", &lsd)
            .header("X-IG-WWW-Claim", &claim)
            .header("X-IG-Max-Touch-Points", "0")
            .header("Accept", "*/*")
            .header("Accept-Language", "en-US,en;q=0.9")
            .header("Origin", self.origin())
            .header("Referer", referer)
            .header("Sec-Fetch-Site", "same-origin")
            .header("Sec-Fetch-Mode", "cors")
            .header("Sec-Fetch-Dest", "empty")
            .header("X-Requested-With", "XMLHttpRequest")
            .header("X-Fb-Friendly-Name", friendly)
            .form(&params)
            .send()
            .map_err(|e| BridgeError::bad_gateway(format!("Instagram GraphQL: {e}")))?;
        let status = res.status().as_u16();
        let headers = res.headers().clone();
        self.absorb_response(&headers);
        let text = res.text().unwrap_or_default();
        let cleaned = text.trim_start_matches("for (;;);");
        let parsed: Value = match serde_json::from_str(cleaned) {
            Ok(v) => v,
            Err(_) => {
                if status == 401 || status == 403 || looks_like_login_page(&text) {
                    return Err(session_expired(status));
                }
                let snippet: String = text.chars().take(160).collect();
                return Err(BridgeError::bad_gateway(format!(
                    "Instagram GraphQL {status}: {snippet}"
                )));
            }
        };
        if !(200..300).contains(&status) {
            if status == 401 || status == 403 || looks_like_login_page(&text) {
                return Err(session_expired(status));
            }
            let msg = graphql_error_message(&parsed).unwrap_or_else(|| snippet_of(&text, 160));
            return Err(BridgeError::bad_gateway(format!(
                "Instagram GraphQL {status}: {msg}"
            )));
        }
        if let Some(msg) = graphql_error_message(&parsed) {
            let lower = msg.to_lowercase();
            if lower.contains("login")
                || lower.contains("session")
                || lower.contains("checkpoint")
                || lower.contains("unauthorized")
            {
                return Err(session_expired(status));
            }
            return Err(BridgeError::bad_gateway(format!(
                "Instagram GraphQL {status}: {msg}"
            )));
        }
        Ok(parsed)
    }

    /// Probe de sessão: bootstrap + query leve (data presente = sessão ok).
    pub fn probe_session(&self) -> BridgeResult<Value> {
        self.post_graphql(
            "useFeatureLimitsOffMsysQuery",
            DOC_PROBE,
            json!({}),
            &format!("{}/direct/inbox/", self.origin()),
        )
    }

    fn next_offline_id(&self) -> u64 {
        let mut g = self.inner.lock().unwrap();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as u64)
            .unwrap_or(0);
        let candidate = offline_candidate(now_ms(), nanos ^ g.offline_counter.wrapping_mul(2654435761));
        let next = if candidate > g.offline_counter {
            candidate
        } else {
            g.offline_counter + 1
        };
        g.offline_counter = next;
        next
    }

    /// Envio de texto via IGDirectTextSendMutation. `thread_id` é o id
    /// inbox da thread (o mesmo que o detalhe/send do cliente web usam).
    pub fn send_text_graphql(
        &self,
        thread_id: &str,
        text: &str,
        reply_item: Option<String>,
    ) -> BridgeResult<Value> {
        let offline = self.next_offline_id();
        let variables = json!({
            "ig_thread_igid": thread_id,
            "offline_threading_id": offline,
            "recipient_igids": Value::Null,
            "replied_to_client_context": Value::Null,
            "replied_to_item_id": Value::Null,
            "reply_to_message_id": reply_item,
            "sampled": Value::Null,
            "text": { "sensitive_string_value": text },
            "mentions": [],
            "mentioned_user_ids": [],
            "commands": Value::Null,
            "forwarded_from_thread_id": Value::Null,
            "is_forwarded_from_own_message": Value::Null,
            "send_attribution": "igd_web_chat_tab:in_thread",
        });
        self.post_graphql(
            "IGDirectTextSendMutation",
            DOC_TEXT_SEND,
            variables,
            &format!("{}/direct/t/{thread_id}/", self.origin()),
        )
    }

    /// Mark-as-read via useIGDMarkThreadAsReadMutation: ig_thread_igid é
    /// o thread_id interno MLS (não o id inbox).
    pub fn mark_read_graphql(
        &self,
        external_id: &str,
        internal_id: &str,
        message_id: &str,
    ) -> BridgeResult<Value> {
        let variables = json!({
            "metadata": { "ig_thread_igid": internal_id },
            "data": { "item_id": "", "message_id": message_id },
        });
        self.post_graphql(
            "useIGDMarkThreadAsReadMutation",
            DOC_MARK_READ,
            variables,
            &format!("{}/direct/t/{external_id}/", self.origin()),
        )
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
        let variables = json!({
            "__relay_internal__pv__IGDIsProfessionalAccountGKrelayprovider": false,
            "__relay_internal__pv__IGDPinnedThreadsRenderEnabledGKrelayprovider": true,
            "__relay_internal__pv__IGDMaxUnreadMessagesCountrelayprovider": 5,
            "__relay_internal__pv__IGDThreadListActionsEnabledGKrelayprovider": true,
            "device_id_for_iris_subscription": pseudo_uuid(),
        });
        let resp = self.post_graphql(
            "PolarisDirectInboxQuery",
            DOC_INBOX,
            variables,
            &format!("{}/direct/inbox/", self.origin()),
        )?;
        let threads: Vec<Value> = resp
            .pointer("/data/get_slide_mailbox_for_iris_subscription/threads_by_folder/edges")
            .and_then(|e| e.as_array())
            .map(|edges| {
                edges
                    .iter()
                    .filter_map(|e| e.get("node").and_then(|n| n.get("as_ig_direct_thread")).cloned())
                    .collect()
            })
            .unwrap_or_default();
        let now = now_ms();
        let mut to_fetch: Vec<String> = Vec::new();
        {
            let mut g = self.inner.lock().unwrap();
            for thread in &threads {
                let external_id = js_string(thread.get("id"))
                    .filter(|s| !s.is_empty())
                    .or_else(|| js_string(thread.get("thread_fbid")).filter(|s| !s.is_empty()))
                    .or_else(|| js_string(thread.get("thread_id")).filter(|s| !s.is_empty()))
                    .unwrap_or_default();
                if external_id.is_empty() {
                    continue;
                }
                remember_users(&mut g.thread_users, &external_id, thread.get("users"));
                add_fbid_map(&mut g.thread_fbid_to_igid, &external_id, thread);
                let viewer_id_field = js_string(thread.get("viewer_id")).filter(|s| !s.is_empty());
                if let Some(vid) = &viewer_id_field {
                    g.my_user_id = Some(vid.clone());
                }
                let fbid_for_thread = g
                    .thread_fbid_to_igid
                    .get(&external_id)
                    .cloned()
                    .unwrap_or_default();
                let viewer_fbid = resolve_viewer_fbid(
                    thread,
                    &fbid_for_thread,
                    g.my_user_id.as_deref(),
                );
                if g.viewer_fbid.is_none() {
                    if let Some(vf) = &viewer_fbid {
                        g.viewer_fbid = Some(vf.clone());
                    }
                }
                if let Some(internal) = js_string(thread.get("thread_id")).filter(|s| !s.is_empty()) {
                    g.internal_thread_ids.insert(external_id.clone(), internal);
                }
                let title = graphql_thread_title(thread, g.my_user_id.as_deref());
                let nodes = slide_nodes(thread);
                let first_ts = nodes.first().map(node_ts).unwrap_or(0);
                let ts = {
                    let t = ts_ms(thread.get("last_activity_timestamp_ms"), 0);
                    if t > 0 {
                        t
                    } else if first_ts > 0 {
                        first_ts
                    } else {
                        0
                    }
                };
                let preview = match nodes.first() {
                    Some(first) => {
                        let text = text_of(first);
                        if text.is_empty() {
                            // Sem texto (post/foto/áudio partilhado): preview
                            // pelo placeholder de mídia, não "[anexo]" genérico.
                            match media_placeholder(first) {
                                Some((label, _)) => format!("[{label}]"),
                                None => "[anexo]".to_string(),
                            }
                        } else {
                            text
                        }
                    }
                    None => String::new(),
                };
                let watermark = watermark_for(thread, viewer_fbid.as_deref());
                let marked = matches!(thread.get("marked_as_unread"), Some(Value::Bool(true)));
                let unread = count_unread(&nodes, viewer_fbid.as_deref(), watermark, marked);
                // Último outbound conhecido dentro da página slide_messages.
                let last_outbound_ts = nodes
                    .iter()
                    .filter(|n| {
                        sender_is_self(
                            n,
                            viewer_fbid.as_deref(),
                            &fbid_for_thread,
                            g.my_user_id.as_deref(),
                        )
                    })
                    .map(node_ts)
                    .filter(|t| *t > 0)
                    .max();
                let (is_group, mut members) = thread_group_info(
                    thread,
                    g.my_user_id.as_deref(),
                    viewer_fbid.as_deref(),
                );
                // Roles (admin) só vêm no detail e ficam no patch do
                // fetch_thread_items: preserva-os entre syncs da inbox.
                if let Some(prev) = g.threads.get(&external_id) {
                    for m in members.iter_mut() {
                        if m.get("role").is_none() {
                            let mid = m.get("id").and_then(|v| v.as_str()).unwrap_or("");
                            if let Some(pm) = prev
                                .members
                                .iter()
                                .find(|p| p.get("id").and_then(|v| v.as_str()) == Some(mid))
                            {
                                if let Some(role) = pm.get("role") {
                                    m["role"] = role.clone();
                                }
                            }
                        }
                    }
                }
                let prev_ts = g.threads.get(&external_id).map(|t| t.ts).unwrap_or(0);
                g.threads.insert(
                    external_id.clone(),
                    crate::state::ThreadInfo {
                        title,
                        unread,
                        ts,
                        preview: preview.clone(),
                        last_outbound_ts,
                        is_group,
                        members,
                    },
                );
                if ts > prev_ts && g.first_sync_done && !preview.is_empty() {
                    let known = g
                        .messages_by_thread
                        .get(&external_id)
                        .map(|msgs| {
                            msgs.iter()
                                .any(|m| m.get("text").and_then(|t| t.as_str()) == Some(preview.as_str()))
                        })
                        .unwrap_or(false);
                    if !known {
                        to_fetch.push(external_id.clone());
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
        let variables = json!({
            "min_uq_seq_id": Value::Null,
            "thread_fbid": thread_id,
            "__relay_internal__pv__IGDEnableOffMsysChatThemesQErelayprovider": false,
            "__relay_internal__pv__IGDInitialMessagePageCountrelayprovider": 30,
        });
        let resp = self.post_graphql(
            "IGDThreadDetailQuery",
            DOC_THREAD_DETAIL,
            variables,
            &format!("{}/direct/t/{thread_id}/", self.origin()),
        )?;
        let thread_obj = resp
            .pointer("/data/get_slide_thread_nullable/as_ig_direct_thread")
            .cloned()
            .unwrap_or(Value::Null);
        let (title, my_user_id, viewer_fbid, self_name, users_for_thread, fbid_to_igid) = {
            let mut g = self.inner.lock().unwrap();
            remember_users(&mut g.thread_users, thread_id, thread_obj.get("users"));
            add_fbid_map(&mut g.thread_fbid_to_igid, thread_id, &thread_obj);
            if let Some(vid) = js_string(thread_obj.get("viewer_id")).filter(|s| !s.is_empty()) {
                g.my_user_id = Some(vid);
            }
            if let Some(internal) =
                js_string(thread_obj.get("thread_id")).filter(|s| !s.is_empty())
            {
                g.internal_thread_ids.insert(thread_id.to_string(), internal);
            }
            let fbid_map = g
                .thread_fbid_to_igid
                .get(thread_id)
                .cloned()
                .unwrap_or_default();
            let vf = resolve_viewer_fbid(&thread_obj, &fbid_map, g.my_user_id.as_deref())
                .or_else(|| g.viewer_fbid.clone());
            if g.viewer_fbid.is_none() {
                if let Some(v) = &vf {
                    g.viewer_fbid = Some(v.clone());
                }
            }
            let stored_title = g
                .threads
                .get(thread_id)
                .map(|t| t.title.clone())
                .unwrap_or_default();
            let title = if stored_title.is_empty() {
                graphql_thread_title(&thread_obj, g.my_user_id.as_deref())
            } else {
                stored_title
            };
            // O detail confirma grupo/membros (admin_user_ids etc.) que a
            // inbox pode não trazer completos: atualiza o ThreadInfo guardado.
            let (is_group, members) =
                thread_group_info(&thread_obj, g.my_user_id.as_deref(), vf.as_deref());
            if let Some(t) = g.threads.get_mut(thread_id) {
                t.is_group = is_group;
                if !members.is_empty() {
                    t.members = members;
                }
            }
            (
                title,
                g.my_user_id.clone(),
                vf,
                g.self_name.clone(),
                g.thread_users.get(thread_id).cloned().unwrap_or_default(),
                fbid_map,
            )
        };
        let now = now_ms();
        let mut keyed: Vec<(i64, Value)> = Vec::new();
        for node in slide_nodes(&thread_obj) {
            if let Some(m) = normalize_slide_node(
                &node,
                thread_id,
                &title,
                &self_name,
                &users_for_thread,
                &fbid_to_igid,
                viewer_fbid.as_deref(),
                my_user_id.as_deref(),
                now,
            ) {
                let ts = m.get("ts").and_then(|t| t.as_i64()).unwrap_or(0);
                keyed.push((ts, m));
            }
        }
        // O payload é newest-first; a bridge serve ascendente por ts.
        keyed.sort_by_key(|(ts, _)| *ts);
        let mut normalized: Vec<Value> = keyed.into_iter().map(|(_, m)| m).collect();
        enrich_reply_quotes(&mut normalized);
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
            existing.sort_by_key(|m| m.get("ts").and_then(|t| t.as_i64()).unwrap_or(0));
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

fn graphql_error_message(v: &Value) -> Option<String> {
    let errors = v.get("errors")?.as_array()?;
    let first = errors.first()?;
    first
        .get("message")
        .and_then(|m| js_string(Some(m)))
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let s = first.to_string();
            if s.len() > 300 {
                Some(s.chars().take(300).collect())
            } else {
                Some(s)
            }
        })
}

fn snippet_of(text: &str, n: usize) -> String {
    text.chars().take(n).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn csrf_extracao() {
        assert_eq!(csrf_of("sessionid=x; csrftoken=abc123"), "abc123");
        assert_eq!(csrf_of("csrftoken=tok; sessionid=x"), "tok");
        assert_eq!(csrf_of("sessionid=x"), "");
        assert_eq!(csrf_of("xcsrftoken=no; csrftoken=yes"), "yes");
    }

    #[test]
    fn sessao_detecta_sessionid() {
        assert!(has_session_cookie("sessionid=abc; csrftoken=x"));
        assert!(has_session_cookie("csrftoken=x; sessionid=abc%3A123"));
        assert!(!has_session_cookie("csrftoken=x; ds_user_id=1"));
        assert!(!has_session_cookie("sessionid=; csrftoken=x"));
        assert!(!has_session_cookie("xsessionid=abc"));
        assert!(!has_session_cookie(""));
    }

    #[test]
    fn login_page_html_detectada() {
        assert!(looks_like_login_page(
            "<!DOCTYPE html> <html lang=\"None\" class=\"no-js not-logged-in \">"
        ));
        assert!(looks_like_login_page("  <html>…"));
        assert!(!looks_like_login_page(r#"{"status":"fail","message":"item não encontrado"}"#));
        assert!(!looks_like_login_page(""));
    }

    #[test]
    fn jazoest_soma_charcodes() {
        assert_eq!(jazoest_of("abc"), "2294"); // 97+98+99
        assert_eq!(jazoest_of(""), "20");
    }

    #[test]
    fn tokens_extraidos_puro_e_escapado() {
        let plain = r#"{"DTSGInitialData",[],{"token":"DTSGTOKEN123"} "LSD",[],{"token":"LSDTOKEN"}"#;
        assert_eq!(extract_lsd(plain), "LSDTOKEN");
        assert_eq!(extract_fb_dtsg(plain), "DTSGTOKEN123");
        let escaped = r#"\"LSD\",[],{\"token\":\"ESCAPEDLSD\"} \"fb_dtsg\":\"ESCDTSG\""#;
        assert_eq!(extract_lsd(escaped), "ESCAPEDLSD");
        assert_eq!(extract_fb_dtsg(escaped), "ESCDTSG");
        assert_eq!(extract_lsd("<html>sem tokens</html>"), "");
    }

    #[test]
    fn base36_e_offline_id() {
        assert_eq!(base36(0), "0");
        assert_eq!(base36(35), "z");
        assert_eq!(base36(36), "10");
        assert_eq!(offline_candidate(1000, 5), (1000u64 << 22) | 5);
        assert_eq!(offline_candidate(1000, u64::MAX), (1000u64 << 22) | 0x3f_ffff);
    }

    #[test]
    fn uuid_formato() {
        let u = pseudo_uuid();
        let parts: Vec<&str> = u.split('-').collect();
        assert_eq!(parts.len(), 5);
        assert_eq!(parts[0].len(), 8);
        assert_eq!(parts[4].len(), 12);
        assert_eq!(&parts[2][0..1], "4");
    }

    #[test]
    fn texto_e_nodes_slide() {
        let node = json!({"text_body":"olá"});
        assert_eq!(text_of(&node), "olá");
        let xma = json!({"content":{"xma_text_body":"link text"}});
        assert_eq!(text_of(&xma), "link text");
        let thread = json!({"slide_messages":{"edges":[{"node":{"id":"mid.$1"}},{"node":{"id":"mid.$2"}}]}});
        let nodes = slide_nodes(&thread);
        assert_eq!(nodes.len(), 2);
        assert_eq!(nodes[0]["id"], "mid.$1");
        let arr_thread = json!({"slide_messages":[{"id":"mid.$9"}]});
        assert_eq!(slide_nodes(&arr_thread)[0]["id"], "mid.$9");
        let legacy = json!({"items":[{"item_id":"mid.$3","user_id":7,"text":"oi","timestamp":1000}]});
        let nodes = slide_nodes(&legacy);
        assert_eq!(nodes[0]["text_body"], "oi");
        assert_eq!(nodes[0]["sender_fbid"], json!(7));
    }

    #[test]
    fn unread_por_watermark() {
        let nodes = vec![
            json!({"sender_fbid":"111","timestamp_ms":3000}),
            json!({"sender_fbid":"222","timestamp_ms":2000}),
            json!({"sender_fbid":"222","timestamp_ms":1000}),
        ];
        // viewer 111, watermark 1500: só a incoming (222@2000) está por ler.
        assert_eq!(count_unread(&nodes, Some("111"), 1500, false), 1);
        assert_eq!(count_unread(&nodes, Some("111"), 5000, false), 0);
        assert_eq!(count_unread(&nodes, Some("111"), 5000, true), 1);
        let thread = json!({"slide_read_receipts":[
            {"participant_fbid":"222","watermark_timestamp_ms":9000},
            {"participant_fbid":"111","watermark_timestamp_ms":1500}
        ]});
        assert_eq!(watermark_for(&thread, Some("111")), 1500);
    }

    #[test]
    fn node_in_out_autor_e_reply() {
        let mut fbid_to_igid: HashMap<String, String> = HashMap::new();
        fbid_to_igid.insert("222".into(), "42".into());
        fbid_to_igid.insert("111".into(), "7".into());
        let mut users: HashMap<String, String> = HashMap::new();
        users.insert("42".into(), "Ana Martins".into());
        let incoming = json!({
            "id":"mid.$AAA","sender_fbid":"222","content_type":"TEXT",
            "text_body":"Olá","timestamp_ms":1790000001000u64,
            "replied_to_message_id":"mid.$OLD"
        });
        let m = normalize_slide_node(
            &incoming, "t1", "Ana Martins", "", &users, &fbid_to_igid, Some("111"), Some("7"), 0,
        )
        .unwrap();
        assert_eq!(m["id"], "t1:mid.$AAA");
        assert_eq!(m["side"], "in");
        assert_eq!(m["authorName"], "Ana Martins");
        // replyTo é objeto do contrato {id, author, text}, nunca string solta.
        assert_eq!(m["replyTo"]["id"], "t1:mid.$OLD");
        assert_eq!(m["replyTo"]["author"], "");
        assert_eq!(m["replyTo"]["text"], "");
        let own = json!({
            "id":"mid.$BBB","sender_fbid":"111","content_type":"TEXT",
            "text_body":"eu","timestamp_ms":1790000002000u64
        });
        let m = normalize_slide_node(
            &own, "t1", "Ana Martins", "", &users, &fbid_to_igid, Some("111"), Some("7"), 0,
        )
        .unwrap();
        assert_eq!(m["side"], "out");
        assert_eq!(m["authorName"], "Eu");
        // sistema/reação -> None; mídia -> placeholder
        let reaction = json!({"id":"mid.$R","sender_fbid":"222","content_type":"REACTION_LOG","timestamp_ms":1000});
        assert!(normalize_slide_node(
            &reaction, "t1", "Ana", "", &users, &fbid_to_igid, Some("111"), Some("7"), 0
        )
        .is_none());
        let img = json!({"id":"mid.$I","sender_fbid":"222","content_type":"IMAGE","timestamp_ms":1000,
            "content":{"__typename":"SlideMessageImageContent"}});
        let m = normalize_slide_node(
            &img, "t1", "Ana", "", &users, &fbid_to_igid, Some("111"), Some("7"), 0,
        )
        .unwrap();
        assert_eq!(m["text"], "[Foto do Instagram]");
    }

    #[test]
    fn reply_citado_embutido_e_enriquecido_da_pagina() {
        let mut fbid_to_igid: HashMap<String, String> = HashMap::new();
        fbid_to_igid.insert("222".into(), "42".into());
        fbid_to_igid.insert("111".into(), "7".into());
        let mut users: HashMap<String, String> = HashMap::new();
        users.insert("42".into(), "Ana Martins".into());
        // 1) citação embutida no nó (replied_to_message do thread detail)
        let node = json!({
            "id":"mid.$NEW","sender_fbid":"222","content_type":"TEXT",
            "text_body":"concordo","timestamp_ms":1790000003000u64,
            "replied_to_message_id":"mid.$OLD",
            "replied_to_message":{"id":"mid.$OLD","sender_fbid":"111","content_type":"TEXT","text_body":"pergunta minha","timestamp_ms":1790000001000u64}
        });
        let m = normalize_slide_node(
            &node, "t1", "Grupo", "", &users, &fbid_to_igid, Some("111"), Some("7"), 0,
        )
        .unwrap();
        assert_eq!(m["replyTo"]["id"], "t1:mid.$OLD");
        assert_eq!(m["replyTo"]["text"], "pergunta minha");
        assert_eq!(m["replyTo"]["authorIsYou"], true);
        // 2) sem embutido: enrich preenche a partir da mesma página
        let quoted = json!({"id":"t1:mid.$OLD","side":"in","authorName":"Ana Martins","text":"original"});
        let quoting = json!({"id":"t1:mid.$NEW2","side":"in","authorName":"Ana Martins","text":"resposta",
            "replyTo":{"id":"t1:mid.$OLD","author":"","text":""}});
        let own_quoted = json!({"id":"t1:mid.$SELF","side":"out","authorName":"Eu","text":"minha"});
        let quoting_own = json!({"id":"t1:mid.$NEW3","side":"in","authorName":"Ana Martins","text":"resposta2",
            "replyTo":{"id":"t1:mid.$SELF","author":"","text":""}});
        let mut msgs = vec![quoted, quoting, own_quoted, quoting_own];
        enrich_reply_quotes(&mut msgs);
        assert_eq!(msgs[1]["replyTo"]["author"], "Ana Martins");
        assert_eq!(msgs[1]["replyTo"]["text"], "original");
        assert_eq!(msgs[3]["replyTo"]["author"], "Eu");
        assert_eq!(msgs[3]["replyTo"]["text"], "minha");
        assert_eq!(msgs[3]["replyTo"]["authorIsYou"], true);
    }

    #[test]
    fn titulo_graphql_dm_e_grupo() {
        let group = json!({"thread_title":"Família","users":[{"id":"7","full_name":"Eu","username":"eu"}]});
        assert_eq!(graphql_thread_title(&group, Some("7")), "Família");
        let dm = json!({"usersWithoutViewer":[{"id":"42","full_name":"Ana Martins","username":"ana"}],
            "users":[{"id":"7","full_name":"Eu","username":"eu"},{"id":"42","full_name":"Ana Martins","username":"ana"}]});
        assert_eq!(graphql_thread_title(&dm, Some("7")), "Ana Martins");
    }

    #[test]
    fn xma_target_url_limpa_query() {
        let reel = json!({"content":{"__typename":"SlideMessageXMAContent","xma":{
            "target_url":"https://www.instagram.com/reel/ABC123/?id=999&is_sponsored=false"
        }}});
        assert_eq!(
            xma_target_url(&reel).as_deref(),
            Some("https://www.instagram.com/reel/ABC123/")
        );
        let post = json!({"content":{"xma":{"target_url":"https://www.instagram.com/p/XYZ789"}}});
        assert_eq!(
            xma_target_url(&post).as_deref(),
            Some("https://www.instagram.com/p/XYZ789/")
        );
        // Domínio estranho ou sem URL: None (a mensagem cai para placeholder).
        let other = json!({"content":{"xma":{"target_url":"https://example.com/reel/ABC/"}}});
        assert_eq!(xma_target_url(&other), None);
        let none = json!({"content":{"__typename":"SlideMessageXMAContent"}});
        assert_eq!(xma_target_url(&none), None);
    }

    #[test]
    fn no_xma_com_url_vira_link_sem_anexo() {
        let mut fbid_to_igid: HashMap<String, String> = HashMap::new();
        fbid_to_igid.insert("222".into(), "42".into());
        let mut users: HashMap<String, String> = HashMap::new();
        users.insert("42".into(), "Paula Ferreira".into());
        // Publicação partilhada (thread detail): texto é o link canónico,
        // sem attachment-imagem placeholder.
        let share = json!({
            "id":"mid.$SHARE","sender_fbid":"222","content_type":"MESSAGE_INLINE_SHARE",
            "timestamp_ms":1790000005000u64,
            "content":{"__typename":"SlideMessageXMAContent","xma_text_body":"",
                "xma":{"__typename":"SlideMessagePortraitXMA",
                    "target_url":"https://www.instagram.com/reel/C0DE123/?id=42&is_sponsored=false"}}
        });
        let m = normalize_slide_node(
            &share, "t1", "Grupo", "", &users, &fbid_to_igid, Some("111"), Some("7"), 0,
        )
        .unwrap();
        assert_eq!(m["text"], "https://www.instagram.com/reel/C0DE123/");
        assert_eq!(m["attachments"], Value::Null);
        // Sem URL (stub da inbox): mantém o placeholder atual.
        let stub = json!({
            "id":"mid.$STUB","sender_fbid":"222","content_type":"MESSAGE_INLINE_SHARE",
            "timestamp_ms":1790000006000u64,
            "content":{"__typename":"SlideMessageXMAContent"}
        });
        let m = normalize_slide_node(
            &stub, "t1", "Grupo", "", &users, &fbid_to_igid, Some("111"), Some("7"), 0,
        )
        .unwrap();
        assert_eq!(m["text"], "[Publicação partilhada]");
    }

    #[test]
    fn thread_group_info_grupo_e_dm() {
        // Grupo de 2 outras pessoas (viewer fora da lista users), com admin.
        let group = json!({
            "thread_title":"Paula Ferreira and Matilde",
            "is_group":true, "thread_subtype":"IGD_GROUP",
            "viewer_id":"53742940161",
            "viewer":{"interop_messaging_user_fbid":"17852358425788162"},
            "admin_user_ids":["7616767019"],
            "users":[
                {"id":"7616767019","full_name":"Paula Ferreira","username":"pf_paula.ferreira","interop_messaging_user_fbid":"102390294496995"},
                {"id":"62325427317","full_name":"Matilde","username":"matil_santos","interop_messaging_user_fbid":"17850643542075318"}
            ]
        });
        let (is_group, members) =
            thread_group_info(&group, Some("53742940161"), Some("17852358425788162"));
        assert!(is_group);
        assert_eq!(members.len(), 2);
        assert_eq!(members[0]["id"], "7616767019");
        assert_eq!(members[0]["name"], "Paula Ferreira");
        assert_eq!(members[0]["role"], "admin");
        assert!(members[1].get("role").is_none());
        // DM: 1 outro utilizador, sem flags de grupo.
        let dm = json!({
            "is_group":false, "viewer_id":"7",
            "users":[{"id":"42","full_name":"Ana Martins","username":"ana","interop_messaging_user_fbid":"222"}]
        });
        let (is_group, members) = thread_group_info(&dm, Some("7"), Some("111"));
        assert!(!is_group);
        assert_eq!(members.len(), 1);
        assert_eq!(members[0]["id"], "42");
        // Sem flag nenhuma, ≥2 outros participantes -> grupo na mesma.
        let unflagged = json!({
            "users":[
                {"id":"42","full_name":"Ana Martins"},
                {"id":"43","full_name":"Bruno Costa"}
            ]
        });
        let (is_group, members) = thread_group_info(&unflagged, Some("7"), Some("111"));
        assert!(is_group);
        assert_eq!(members.len(), 2);
        // O viewer presente em users é excluído da lista.
        let with_self = json!({
            "is_group":true,
            "users":[
                {"id":"7","full_name":"Eu","interop_messaging_user_fbid":"111"},
                {"id":"42","full_name":"Ana Martins","interop_messaging_user_fbid":"222"}
            ]
        });
        let (_, members) = thread_group_info(&with_self, Some("7"), Some("111"));
        assert_eq!(members.len(), 1);
        assert_eq!(members[0]["id"], "42");
    }

    #[test]
    fn mid_e_reply_item() {
        let resp = json!({"data":{"x":{"id":"mid.$XYZ123"}}});
        assert_eq!(find_mid(&resp).as_deref(), Some("mid.$XYZ123"));
        assert_eq!(
            reply_item_id(&json!("t1:mid.$AAA")).as_deref(),
            Some("mid.$AAA")
        );
        assert_eq!(
            reply_item_id(&json!("com.strawberry.instagram:t1:mid.$BBB")).as_deref(),
            Some("mid.$BBB")
        );
        // Formato real da app ao enviar: objeto {id, author, text}.
        assert_eq!(
            reply_item_id(&json!({"id":"t1:mid.$CCC","author":"Ana","text":"oi"})).as_deref(),
            Some("mid.$CCC")
        );
        assert_eq!(reply_item_id(&Value::Null), None);
    }

    #[test]
    fn mapa_fbid_inclui_viewer() {
        let thread = json!({
            "viewer_id":"7",
            "viewer":{"interop_messaging_user_fbid":"111"},
            "users":[{"id":"42","interop_messaging_user_fbid":"222"}]
        });
        let mut map: HashMap<String, HashMap<String, String>> = HashMap::new();
        add_fbid_map(&mut map, "t1", &thread);
        assert_eq!(map["t1"].get("222").unwrap(), "42");
        assert_eq!(map["t1"].get("111").unwrap(), "7");
        assert_eq!(
            resolve_viewer_fbid(&thread, &map["t1"], Some("7")).as_deref(),
            Some("111")
        );
    }
}
