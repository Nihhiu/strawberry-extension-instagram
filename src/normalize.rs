// Porte puro de normalize.mjs + common/normalize.mjs (Node) para Rust.
// Funções puras sobre o JSON da API web do Instagram; o cliente de rede
// vive isolado em instagram.rs. Semântica JS replicada de propósito
// (nullish `??`, Number(...), trim, nomes inválidos).
use serde_json::{json, Map, Value};

pub const PROVIDER_ID: &str = "com.strawberry.instagram";
pub const PLATFORM_NAME: &str = "Instagram";
pub const CAPABILITIES: [&str; 2] = ["sendText", "readReceipts"];

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// `Number(value)` no sentido de JS, limitado ao que estes payloads trazem.
pub fn js_number(v: Option<&Value>) -> Option<f64> {
    match v {
        None | Some(Value::Null) => None,
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => {
            let t = s.trim();
            if t.is_empty() {
                Some(0.0)
            } else {
                t.parse::<f64>().ok()
            }
        }
        Some(Value::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
        _ => None,
    }
}

/// `String(value)` para escalares; `None` para null/undefined/objetos.
pub fn js_string(v: Option<&Value>) -> Option<String> {
    match v {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Number(n)) => Some(n.to_string()),
        Some(Value::Bool(b)) => Some(b.to_string()),
        _ => None,
    }
}

fn get<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    v.as_object().and_then(|o| o.get(key))
}

/// O Instagram usa timestamps em microssegundos (string) nestas respostas.
pub fn ts_ms(value: Option<&Value>, fallback: i64) -> i64 {
    match js_number(value) {
        Some(n) if n.is_finite() && n > 0.0 => {
            if n > 1e11 {
                (n / 1000.0).round() as i64
            } else {
                n.round() as i64
            }
        }
        _ => fallback,
    }
}

const TONES: [&str; 5] = ["peach", "berry", "plum", "mint", "sky"];

pub fn tone_for(seed: &str) -> &'static str {
    let mut h: u32 = 0;
    // charCodeAt itera unidades UTF-16.
    for u in seed.encode_utf16() {
        h = h.wrapping_mul(31).wrapping_add(u as u32);
    }
    TONES[(h % 5) as usize]
}

pub fn initials_of(name: &str) -> String {
    let words: Vec<&str> = name.split_whitespace().collect();
    if words.is_empty() {
        return "?".to_string();
    }
    if words.len() == 1 {
        return words[0].chars().take(2).collect::<String>().to_uppercase();
    }
    let first: String = words[0].chars().take(1).collect();
    let last: String = words[words.len() - 1].chars().take(1).collect();
    format!("{first}{last}").to_uppercase()
}

fn local_dt(ts: i64) -> Option<chrono::DateTime<chrono::Local>> {
    chrono::TimeZone::timestamp_millis_opt(&chrono::Local, ts).single()
}

pub fn time_label(ts: i64) -> String {
    match local_dt(ts) {
        Some(d) => d.format("%H:%M").to_string(),
        None => String::new(),
    }
}

/// Grupo da sidebar + etiqueta de hora, à maneira do Kitchen Sink.
pub fn group_label_for(ts: i64, now: i64) -> &'static str {
    let (Some(d), Some(n)) = (local_dt(ts), local_dt(now)) else {
        return "Earlier";
    };
    let today = n.date_naive().and_hms_opt(0, 0, 0).unwrap();
    let yesterday = today - chrono::Duration::days(1);
    let dm = d.naive_local();
    if dm >= today {
        "Today"
    } else if dm >= yesterday {
        "Yesterday"
    } else {
        "Earlier"
    }
}

pub fn last_at_label_for(ts: i64, now: i64) -> String {
    let group = group_label_for(ts, now);
    if group == "Today" {
        return time_label(ts);
    }
    if group == "Yesterday" {
        return "Yesterday".to_string();
    }
    match local_dt(ts) {
        Some(d) => {
            let diff_days = (now - ts) as f64 / 86_400_000.0;
            if diff_days < 7.0 {
                d.format("%a").to_string()
            } else {
                d.format("%d %b").to_string()
            }
        }
        None => String::new(),
    }
}

pub fn format_attachment_meta(content_type: Option<&str>, size_bytes: Option<i64>) -> String {
    let ct = content_type.unwrap_or("ficheiro");
    // JS: split("/").pop() — sem "/" devolve a string toda.
    let kind = ct.rsplit('/').next().unwrap_or("FILE").to_uppercase();
    match size_bytes {
        Some(n) if n != 0 => format!(
            "{kind} · {} KB",
            (n as f64 / 1024.0).round().max(1.0) as i64
        ),
        _ => kind,
    }
}

pub struct ConversationInput {
    pub external_id: String,
    pub title: String,
    pub unread: i64,
    pub ts: i64,
    pub preview: String,
    pub last_outbound_ts: Option<i64>,
    /// "dm" | "group" (contrato da app; qualquer outro valor vira "dm").
    pub kind: String,
    /// Só para grupos: [{id, name, initials, role?}] sem o viewer.
    pub members: Vec<Value>,
}

pub fn build_conversation(input: &ConversationInput, now: i64) -> Value {
    let mut m = Map::new();
    m.insert(
        "id".into(),
        json!(format!("{PROVIDER_ID}:{}", input.external_id)),
    );
    m.insert("providerId".into(), json!(PROVIDER_ID));
    m.insert("externalId".into(), json!(input.external_id));
    m.insert("platformId".into(), json!("instagram"));
    m.insert("platformName".into(), json!(PLATFORM_NAME));
    m.insert("title".into(), json!(input.title));
    m.insert("initials".into(), json!(initials_of(&input.title)));
    m.insert("tone".into(), json!(tone_for(&input.external_id)));
    m.insert("subtitle".into(), json!(PLATFORM_NAME));
    m.insert("online".into(), json!(false));
    // kind real do payload (DM vs grupo); members só em grupos com lista.
    let kind = if input.kind == "group" { "group" } else { "dm" };
    m.insert("kind".into(), json!(kind));
    if kind == "group" && !input.members.is_empty() {
        m.insert("members".into(), json!(input.members));
    }
    m.insert("unread".into(), json!(input.unread));
    m.insert("priority".into(), json!(false));
    m.insert("archived".into(), json!(false));
    m.insert("groupLabel".into(), json!(group_label_for(input.ts, now)));
    m.insert("lastPreview".into(), json!(input.preview));
    m.insert(
        "lastAtLabel".into(),
        json!(last_at_label_for(input.ts, now)),
    );
    m.insert("sortKey".into(), json!(input.ts));
    // CONTRACT §1: só emitir quando conhecido e > 0; ausente = desconhecido.
    if let Some(ts) = input.last_outbound_ts.filter(|v| *v > 0) {
        m.insert("lastOutboundTs".into(), json!(ts));
    }
    Value::Object(m)
}

pub struct MessageInput {
    pub id: String,
    pub conversation_id: String,
    pub side: String,
    pub author_name: String,
    pub text: String,
    pub ts: i64,
    pub status: String,
    pub reply_to: Option<Value>,
    pub attachments: Option<Vec<Value>>,
}

pub fn build_message(input: &MessageInput) -> Value {
    let status_word = match input.status.as_str() {
        "sent" => "Sent",
        "read" => "Seen",
        _ => "Delivered",
    };
    let at_label = if input.side == "out" {
        format!("{} · {}", time_label(input.ts), status_word)
    } else {
        format!("{} · {}", time_label(input.ts), PLATFORM_NAME)
    };
    let mut m = Map::new();
    m.insert("id".into(), json!(input.id));
    m.insert("conversationId".into(), json!(input.conversation_id));
    m.insert("side".into(), json!(input.side));
    m.insert("authorName".into(), json!(input.author_name));
    m.insert("text".into(), json!(input.text));
    m.insert("atLabel".into(), json!(at_label));
    m.insert("ts".into(), json!(input.ts));
    m.insert("status".into(), json!(input.status));
    if let Some(rt) = &input.reply_to {
        if !rt.is_null() {
            m.insert("replyTo".into(), rt.clone());
        }
    }
    if let Some(atts) = &input.attachments {
        let normalized: Vec<Value> = atts.iter().filter_map(normalize_attachment).collect();
        if !normalized.is_empty() {
            m.insert("attachments".into(), Value::Array(normalized));
        }
    }
    Value::Object(m)
}

/// Porte de normalizeAttachment de common/normalize.mjs.
pub fn normalize_attachment(a: &Value) -> Option<Value> {
    if !a.is_object() {
        return None;
    }
    let first = |keys: &[&str]| keys.iter().filter_map(|k| get(a, k)).find(|v| !v.is_null());
    let name = first(&["name", "fileName", "filename"])
        .and_then(|v| js_string(Some(v)))
        .unwrap_or_else(|| "anexo".to_string());
    let mime_type = first(&["mimeType", "contentType"]).and_then(|v| js_string(Some(v)));
    let size_bytes = first(&["sizeBytes", "size"]).and_then(|v| js_number(Some(v)));
    let id = first(&["id", "mediaId"]).and_then(|v| js_string(Some(v)));
    let url = get(a, "url").and_then(|v| js_string(Some(v))).or_else(|| {
        id.as_ref()
            .map(|i| format!("/media/{}", percent_encode_segment(i)))
    });
    let meta = get(a, "meta")
        .and_then(|v| js_string(Some(v)))
        .unwrap_or_else(|| {
            format_attachment_meta(mime_type.as_deref(), size_bytes.map(|n| n as i64))
        });
    let kind =
        get(a, "kind")
            .and_then(|v| js_string(Some(v)))
            .or_else(|| match mime_type.as_deref() {
                Some(m) if m.starts_with("image/") => Some("image".to_string()),
                Some(m) if m.starts_with("audio/") => Some("audio".to_string()),
                _ => None,
            });
    let mut m = Map::new();
    m.insert("name".into(), json!(name));
    m.insert("meta".into(), json!(meta));
    if let Some(k) = kind {
        m.insert("kind".into(), json!(k));
    }
    if let Some(mt) = mime_type {
        m.insert("mimeType".into(), json!(mt));
    }
    if let Some(s) = size_bytes {
        m.insert("sizeBytes".into(), json!(s as i64));
    }
    for key in ["durationMs", "width", "height"] {
        if let Some(n) = get(a, key).and_then(|v| js_number(Some(v))) {
            m.insert(key.into(), json!(n as i64));
        }
    }
    if let Some(i) = id {
        m.insert("id".into(), json!(i));
    }
    if let Some(u) = url {
        m.insert("url".into(), json!(u));
    }
    Some(Value::Object(m))
}

/// Percent-encoding de segmento de path (encodeURIComponent).
pub fn percent_encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'~'
            | b'!'
            | b'\''
            | b'('
            | b')'
            | b'*' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn thread_title(thread: &Value) -> String {
    let user = get(thread, "users")
        .and_then(|u| u.as_array())
        .and_then(|a| a.first());
    user.and_then(|u| get(u, "full_name"))
        .filter(|v| !v.is_null())
        .and_then(|v| js_string(Some(v)))
        .or_else(|| {
            user.and_then(|u| get(u, "username"))
                .filter(|v| !v.is_null())
                .and_then(|v| js_string(Some(v)))
        })
        .unwrap_or_else(|| "Instagram".to_string())
}

pub struct ThreadNorm {
    pub external_id: String,
    pub title: String,
    pub unread: i64,
    pub ts: i64,
    pub preview: String,
    pub last_outbound_ts: Option<i64>,
}

/// thread direct_v2 -> dados de conversa (sem montar o objeto final).
/// `my_user_id` (viewer já resolvido pelo caller, ex.: `data.viewer_id`):
/// quando o último item é do próprio utilizador, `last_outbound_ts` é o ts
/// desse item; caso contrário (item incoming ou viewer desconhecido) é None
/// — nunca inventar (CONTRACT §1).
pub fn normalize_thread(
    thread: &Value,
    fallback_now: i64,
    my_user_id: Option<&str>,
) -> Option<ThreadNorm> {
    let external_id = get(thread, "thread_id")
        .filter(|v| !v.is_null())
        .or_else(|| get(thread, "id"))
        .and_then(|v| js_string(Some(v)))
        .unwrap_or_default();
    if external_id.is_empty() {
        return None;
    }
    let last = get(thread, "last_permanent_item").filter(|v| !v.is_null());
    let unread = {
        let base = get(thread, "unseen_count")
            .filter(|v| !v.is_null())
            .map(|v| js_number(Some(v)).unwrap_or(f64::NAN))
            .unwrap_or_else(|| {
                let is_zero = matches!(get(thread, "read_state"), Some(Value::Number(n)) if n.as_f64() == Some(0.0));
                if is_zero { 1.0 } else { 0.0 }
            });
        // `Number(...) || 0` — NaN/0 viram 0.
        if base.is_finite() && base != 0.0 {
            base as i64
        } else {
            0
        }
    };
    let ts = ts_ms(last.and_then(|l| get(l, "timestamp")), fallback_now);
    let last_outbound_ts = match (my_user_id, last.and_then(|l| get(l, "user_id"))) {
        (Some(me), Some(uid)) if !me.is_empty() => match js_string(Some(uid)).filter(|s| s == me) {
            Some(_) if ts > 0 => Some(ts),
            _ => None,
        },
        _ => None,
    };
    let preview = last
        .and_then(|l| get(l, "text"))
        .filter(|v| !v.is_null())
        .and_then(|v| js_string(Some(v)))
        .unwrap_or_else(|| {
            if last.is_some() {
                "[anexo]".to_string()
            } else {
                String::new()
            }
        });
    Some(ThreadNorm {
        external_id,
        title: thread_title(thread),
        unread,
        ts,
        preview,
        last_outbound_ts,
    })
}

/// item direct_v2 -> Message normalizada (ou None se for item não-mensagem).
pub fn normalize_item(
    item: &Value,
    thread_id: &str,
    my_user_id: Option<&str>,
    title: &str,
    self_name: &str,
    user_name_for: &str,
    fallback_now: i64,
) -> Option<Value> {
    let item_id = get(item, "id").filter(|v| !v.is_null())?;
    let item_id = js_string(Some(item_id)).unwrap_or_default();
    if item_id.is_empty() {
        // ids numéricos 0: String(0)="0"; vazio só com id "" — o JS aceita
        // `item.id` truthy; "" é falsy e cai aqui também. OK.
        if get(item, "id") == Some(&Value::String(String::new())) {
            return None;
        }
    }
    let user_id = get(item, "user_id");
    let from_me = match (my_user_id, user_id) {
        (Some(me), Some(uid)) => js_string(Some(uid)).map(|s| s == me).unwrap_or(false),
        _ => false,
    };
    let clean_name = |v: &str| -> String {
        let s = v.trim();
        if !s.is_empty() && s != "Marina Silva" {
            s.to_string()
        } else {
            String::new()
        }
    };
    let ts = ts_ms(get(item, "timestamp"), fallback_now);
    let kind = if get(item, "media")
        .and_then(|m| get(m, "media_type"))
        .map(|v| !v.is_null())
        .unwrap_or(false)
    {
        Some("image/jpeg")
    } else if get(item, "video_urls")
        .map(|v| !v.is_null())
        .unwrap_or(false)
    {
        Some("video/mp4")
    } else {
        None
    };
    let attachment: Option<Value> = if let Some(k) = kind {
        Some(json!({ "name": "Foto do Instagram", "meta": format_attachment_meta(Some(k), None) }))
    } else if get(item, "media_share")
        .map(|v| !v.is_null())
        .unwrap_or(false)
    {
        Some(
            json!({ "name": "Publicação partilhada", "meta": format_attachment_meta(Some("image/jpeg"), None) }),
        )
    } else {
        None
    };
    let text = get(item, "text")
        .filter(|v| !v.is_null())
        .and_then(|v| js_string(Some(v)))
        .or_else(|| {
            attachment
                .as_ref()
                .and_then(|a| get(a, "name"))
                .and_then(|v| js_string(Some(v)))
                .map(|n| format!("[{n}]"))
        })?;
    let author_name = if from_me {
        let c = clean_name(self_name);
        if c.is_empty() {
            "Eu".to_string()
        } else {
            c
        }
    } else {
        let c = clean_name(user_name_for);
        let c = if c.is_empty() { clean_name(title) } else { c };
        if c.is_empty() {
            "Instagram".to_string()
        } else {
            c
        }
    };
    let attachments = attachment.map(|a| vec![a]);
    Some(build_message(&MessageInput {
        id: format!("{thread_id}:{item_id}"),
        conversation_id: format!("{PROVIDER_ID}:{thread_id}"),
        side: if from_me { "out" } else { "in" }.to_string(),
        author_name,
        text,
        ts,
        status: if from_me { "delivered" } else { "received" }.to_string(),
        reply_to: None,
        attachments,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ts_micros_e_fallback() {
        assert_eq!(
            ts_ms(Some(&json!("1790000001000000")), 42),
            1_790_000_001_000
        );
        assert_eq!(
            ts_ms(Some(&json!(1790000001000000u64)), 42),
            1_790_000_001_000
        );
        assert_eq!(ts_ms(Some(&json!(1700000000000u64)), 42), 1_700_000_000);
        assert_eq!(ts_ms(Some(&json!("abc")), 42), 42);
        assert_eq!(ts_ms(Some(&json!(0)), 42), 42);
        assert_eq!(ts_ms(None, 42), 42);
    }

    #[test]
    fn nomes_invalidos_e_autor() {
        // userNameFor vazio + title fictício -> "Instagram" (nunca o nome fictício)
        let item = json!({"id":"m1","user_id":42,"text":"Olá","timestamp":"1790000001000000"});
        let m = normalize_item(&item, "t1", Some("7"), "Marina Silva", "", "", 1000).unwrap();
        assert_eq!(m["authorName"], "Instagram");
        assert_eq!(m["side"], "in");
        assert_eq!(m["id"], "t1:m1");
        assert_eq!(m["conversationId"], "com.strawberry.instagram:t1");
        // próprio com selfName fictício -> "Eu"
        let own = json!({"id":"m2","user_id":7,"text":"eu","timestamp":1790000001000000u64});
        let m = normalize_item(&own, "t1", Some("7"), "Ana", "Marina Silva", "", 1000).unwrap();
        assert_eq!(m["authorName"], "Eu");
        assert_eq!(m["side"], "out");
        assert_eq!(m["status"], "delivered");
    }

    #[test]
    fn anexos_e_texto() {
        let img = json!({"id":"m3","user_id":42,"media":{"media_type":1},"timestamp":1000});
        let m = normalize_item(&img, "t1", Some("7"), "Ana", "", "Ana", 1000).unwrap();
        assert_eq!(m["text"], "[Foto do Instagram]");
        assert_eq!(m["attachments"][0]["name"], "Foto do Instagram");
        assert_eq!(m["attachments"][0]["meta"], "JPEG");
        let share = json!({"id":"m4","user_id":42,"media_share":{},"timestamp":1000});
        let m = normalize_item(&share, "t1", Some("7"), "Ana", "", "Ana", 1000).unwrap();
        assert_eq!(m["text"], "[Publicação partilhada]");
        // item sem texto nem anexo -> None
        let bare = json!({"id":"m5","user_id":42,"timestamp":1000});
        assert!(normalize_item(&bare, "t1", Some("7"), "Ana", "", "Ana", 1000).is_none());
    }

    #[test]
    fn conversa_campos() {
        let thread = json!({
            "thread_id":"t1",
            "users":[{"pk":42,"username":"ana.martins","full_name":"Ana Martins"}],
            "read_state":1,
            "last_permanent_item":{"id":"m1","text":"Olá","timestamp":"1790000001000000"}
        });
        let n = normalize_thread(&thread, 1000, None).unwrap();
        assert_eq!(n.external_id, "t1");
        assert_eq!(n.title, "Ana Martins");
        assert_eq!(n.ts, 1_790_000_001_000);
        assert_eq!(n.preview, "Olá");
        assert_eq!(n.last_outbound_ts, None);
        let c = build_conversation(
            &ConversationInput {
                external_id: n.external_id.clone(),
                title: n.title.clone(),
                unread: n.unread,
                ts: n.ts,
                preview: n.preview.clone(),
                last_outbound_ts: n.last_outbound_ts,
                kind: "dm".into(),
                members: vec![],
            },
            n.ts,
        );
        assert_eq!(c["id"], "com.strawberry.instagram:t1");
        assert_eq!(c["initials"], "AM");
        assert_eq!(c["platformId"], "instagram");
        assert_eq!(c["groupLabel"], "Today");
    }

    #[test]
    fn last_outbound_ts_proprio_vs_alheio() {
        let base = |user_id: Value| {
            json!({
                "thread_id":"t1",
                "users":[{"pk":42,"username":"ana.martins","full_name":"Ana Martins"}],
                "read_state":1,
                "last_permanent_item":{"id":"m1","user_id":user_id,"text":"x","timestamp":"1790000001000000"}
            })
        };
        // Último item do próprio (viewer "7", user_id numérico 7) -> Some(ts)
        let own = normalize_thread(&base(json!(7)), 1000, Some("7")).unwrap();
        assert_eq!(own.last_outbound_ts, Some(1_790_000_001_000));
        // Último item incoming -> None (omitir, nunca inventar)
        let other = normalize_thread(&base(json!(42)), 1000, Some("7")).unwrap();
        assert_eq!(other.last_outbound_ts, None);
        // Viewer desconhecido -> None mesmo se o item fosse nosso
        let unknown = normalize_thread(&base(json!(7)), 1000, None).unwrap();
        assert_eq!(unknown.last_outbound_ts, None);
    }

    #[test]
    fn build_conversation_last_outbound_condicional() {
        let input = |last_outbound_ts: Option<i64>| ConversationInput {
            external_id: "t1".into(),
            title: "Ana Martins".into(),
            unread: 0,
            ts: 1_790_000_001_000,
            preview: "Olá".into(),
            last_outbound_ts,
            kind: "dm".into(),
            members: vec![],
        };
        let some = build_conversation(&input(Some(1_790_000_001_000)), 1_790_000_001_000);
        assert_eq!(some["lastOutboundTs"], json!(1_790_000_001_000i64));
        let none = build_conversation(&input(None), 1_790_000_001_000);
        assert!(none.get("lastOutboundTs").is_none(), "None não emite campo");
        let zero = build_conversation(&input(Some(0)), 1_790_000_001_000);
        assert!(
            zero.get("lastOutboundTs").is_none(),
            "Some(0) não emite campo"
        );
    }

    #[test]
    fn build_conversation_grupo_emite_kind_e_members() {
        let base = ConversationInput {
            external_id: "g1".into(),
            title: "Paula Ferreira and Matilde".into(),
            unread: 0,
            ts: 1_790_000_001_000,
            preview: "Olá".into(),
            last_outbound_ts: None,
            kind: "group".into(),
            members: vec![
                json!({"id":"7616767019","name":"Paula Ferreira","initials":"PF","role":"admin"}),
                json!({"id":"62325427317","name":"Matilde","initials":"M"}),
            ],
        };
        let c = build_conversation(&base, 1_790_000_001_000);
        assert_eq!(c["kind"], "group");
        assert_eq!(c["members"].as_array().unwrap().len(), 2);
        assert_eq!(c["members"][0]["name"], "Paula Ferreira");
        // DM nunca emite members, mesmo que a lista venha preenchida.
        let dm_input = ConversationInput {
            kind: "dm".into(),
            ..ConversationInput {
                external_id: base.external_id.clone(),
                title: base.title.clone(),
                unread: base.unread,
                ts: base.ts,
                preview: base.preview.clone(),
                last_outbound_ts: None,
                kind: "group".into(),
                members: base.members.clone(),
            }
        };
        let dm = build_conversation(&dm_input, 1_790_000_001_000);
        assert_eq!(dm["kind"], "dm");
        assert!(dm.get("members").is_none(), "DM não emite members");
        // kind desconhecido cai para dm.
        let weird = ConversationInput {
            kind: "whatever".into(),
            members: vec![],
            ..ConversationInput {
                external_id: "t9".into(),
                title: "X".into(),
                unread: 0,
                ts: 1_790_000_001_000,
                preview: "".into(),
                last_outbound_ts: None,
                kind: "dm".into(),
                members: vec![],
            }
        };
        assert_eq!(build_conversation(&weird, 1_790_000_001_000)["kind"], "dm");
    }

    fn strip_volatile(v: &Value) -> Value {
        let mut v = v.clone();
        if let Some(o) = v.as_object_mut() {
            o.remove("atLabel");
            o.remove("groupLabel");
            o.remove("lastAtLabel");
        }
        v
    }

    /// Paridade campo-a-campo com o normalize.mjs do Node (fixtures/golden.json
    /// gerado a partir do código Node atual; labels de hora excluídos por
    /// dependerem do relógio/TZ da máquina).
    #[test]
    fn golden_paridade_node() {
        let raw =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/golden.json"))
                .expect("fixtures/golden.json em falta");
        let scenarios: Value = serde_json::from_str(&raw).unwrap();
        let arr = scenarios.as_array().unwrap();
        assert!(
            arr.len() >= 8,
            "cenários golden insuficientes: {}",
            arr.len()
        );
        for sc in arr {
            let name = sc["name"].as_str().unwrap_or("?");
            if let Some(thread) = sc.get("thread") {
                let input = &thread["input"];
                let expected = &thread["expected"];
                let n = normalize_thread(input, 0, None).expect(name);
                let conv = build_conversation(
                    &ConversationInput {
                        external_id: n.external_id.clone(),
                        title: n.title.clone(),
                        unread: n.unread,
                        ts: n.ts,
                        preview: n.preview.clone(),
                        last_outbound_ts: n.last_outbound_ts,
                        kind: "dm".into(),
                        members: vec![],
                    },
                    n.ts,
                );
                assert_eq!(
                    strip_volatile(&conv),
                    strip_volatile(expected),
                    "thread {name}"
                );
            }
            if let Some(item) = sc.get("item") {
                let ctx = &item["ctx"];
                let got = normalize_item(
                    &item["input"],
                    ctx["threadId"].as_str().unwrap(),
                    Some(ctx["myUserId"].as_str().unwrap()),
                    ctx["title"].as_str().unwrap(),
                    ctx["selfName"].as_str().unwrap(),
                    ctx["userNameForResult"].as_str().unwrap(),
                    0,
                );
                let expected = &item["expected"];
                match (got, expected) {
                    (None, Value::Null) => {}
                    (Some(g), e) => {
                        assert_eq!(strip_volatile(&g), strip_volatile(e), "item {name}")
                    }
                    (None, e) => panic!("item {name}: Rust=None, Node={e}"),
                }
            }
        }
    }

    #[test]
    fn iniciais_e_tom() {
        assert_eq!(initials_of("Ana"), "AN");
        assert_eq!(initials_of("Ana Maria Martins"), "AM");
        assert_eq!(initials_of(""), "?");
        // "t1": h=116; h=116*31+49=3645; 3645%5=0 -> "peach"
        assert_eq!(tone_for("t1"), "peach");
    }
}
