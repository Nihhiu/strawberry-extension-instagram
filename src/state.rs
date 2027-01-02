use crate::config::Config;
use crate::core::EventSink;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub struct ThreadInfo {
    pub title: String,
    pub unread: i64,
    pub ts: i64,
    pub preview: String,
    pub last_outbound_ts: Option<i64>,
    /// Grupo (vs DM) segundo o payload GraphQL: is_group/thread_subtype ou
    /// >=2 participantes além do viewer. A app lê kind/members da conversa.
    pub is_group: bool,
    /// Participantes (exceto o viewer): {id = igid, name, initials, role?}.
    pub members: Vec<Value>,
}

#[derive(Default)]
pub struct Inner {
    pub cookie: String,
    pub my_user_id: Option<String>,
    pub viewer_fbid: Option<String>,
    pub self_name: String,
    pub auth_state: String,
    pub auth_detail: String,
    pub threads: HashMap<String, ThreadInfo>,
    pub thread_users: HashMap<String, HashMap<String, String>>,
    /// thread (id inbox) -> { sender_fbid -> igid } para resolver autores GraphQL.
    pub thread_fbid_to_igid: HashMap<String, HashMap<String, String>>,
    /// thread (id inbox) -> thread_id interno MLS, para o mark-as-read GraphQL.
    pub internal_thread_ids: HashMap<String, String>,
    pub messages_by_thread: HashMap<String, Vec<Value>>,
    pub first_sync_done: bool,
    pub syncing: bool,
    // Sessão GraphQL web (jar em memória + tokens bootstrap da página inicial).
    pub jar_cookie: String,
    pub lsd: String,
    pub fb_dtsg: String,
    pub jazoest: String,
    pub www_claim: String,
    pub req_counter: u64,
    pub offline_counter: u64,
}

pub struct App {
    pub config: Config,
    pub inner: Mutex<Inner>,
    pub client: reqwest::blocking::Client,
    /// Destino de todos os eventos da bridge (stdio/SSE no harness
    /// desktop, sink do anfitrião no Android).
    pub sink: Arc<dyn EventSink>,
}

impl App {
    pub fn new(config: Config, sink: Arc<dyn EventSink>) -> Arc<Self> {
        Self::try_new(config, sink).expect("cliente HTTP (rustls) deve construir")
    }

    pub fn try_new(config: Config, sink: Arc<dyn EventSink>) -> Result<Arc<Self>, String> {
        let client = reqwest::blocking::Client::builder()
            .build()
            .map_err(|e| e.to_string())?;
        let app = Arc::new(App {
            config,
            inner: Mutex::new(Inner {
                auth_state: "logged_out".to_string(),
                auth_detail: "cookie de sessão não importado".to_string(),
                ..Default::default()
            }),
            client,
            sink,
        });
        app.load_cookie();
        Ok(app)
    }

    fn load_cookie(&self) {
        if let Ok(raw) = std::fs::read_to_string(self.config.cookie_file()) {
            let cookie = raw.trim().to_string();
            if !cookie.is_empty() {
                let mut g = self.inner.lock().unwrap();
                g.cookie = cookie;
                g.auth_state = "logged_in".to_string();
                g.auth_detail = "sessão por cookie restaurada".to_string();
            }
        }
    }

    pub fn auth_status(&self) -> Value {
        let g = self.inner.lock().unwrap();
        serde_json::json!({ "state": g.auth_state.clone(), "detail": g.auth_detail.clone() })
    }

    /// Emite um evento da bridge para o `EventSink` configurado
    /// (método sempre `"event"`; o sink decide o formato no fio).
    pub fn broadcast(&self, event: Value) {
        self.sink.emit("event", event);
    }
}

pub fn remember_users(
    map: &mut HashMap<String, HashMap<String, String>>,
    thread_id: &str,
    users: Option<&Value>,
) {
    let Some(users) = users.and_then(|u| u.as_array()) else {
        return;
    };
    let entry = map.entry(thread_id.to_string()).or_default();
    for u in users {
        let id = u
            .get("pk")
            .filter(|v| !v.is_null())
            .or_else(|| u.get("id"))
            .and_then(|v| crate::normalize::js_string(Some(v)));
        let name = u
            .get("full_name")
            .filter(|v| !v.is_null())
            .and_then(|v| crate::normalize::js_string(Some(v)))
            .or_else(|| {
                u.get("username")
                    .filter(|v| !v.is_null())
                    .and_then(|v| crate::normalize::js_string(Some(v)))
            })
            .unwrap_or_default();
        let name = name.trim().to_string();
        if let (Some(id), false) = (id, name.is_empty()) {
            entry.insert(id, name);
        }
    }
}
