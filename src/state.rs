use crate::config::Config;
use serde_json::Value;
use std::collections::HashMap;
use std::io::Write;
use std::net::TcpStream;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub struct ThreadInfo {
    pub title: String,
    pub unread: i64,
    pub ts: i64,
    pub preview: String,
}

#[derive(Default)]
pub struct Inner {
    pub cookie: String,
    pub my_user_id: Option<String>,
    pub self_name: String,
    pub auth_state: String,
    pub auth_detail: String,
    pub threads: HashMap<String, ThreadInfo>,
    pub thread_users: HashMap<String, HashMap<String, String>>,
    pub messages_by_thread: HashMap<String, Vec<Value>>,
    pub first_sync_done: bool,
    pub syncing: bool,
}

pub struct App {
    pub config: Config,
    pub inner: Mutex<Inner>,
    pub client: reqwest::blocking::Client,
    /// Stdio: canal do protocolo (stdout). Em HTTP fica por usar.
    pub stdout: Arc<Mutex<std::io::Stdout>>,
    /// HTTP/SSE: streams dos clientes ligados a /events.
    pub sse_clients: Arc<Mutex<Vec<TcpStream>>>,
}

impl App {
    pub fn new(config: Config) -> Arc<Self> {
        let client = reqwest::blocking::Client::builder()
            .build()
            .expect("cliente HTTP (rustls) deve construir");
        let app = Arc::new(App {
            config,
            inner: Mutex::new(Inner {
                auth_state: "logged_out".to_string(),
                auth_detail: "cookie de sessão não importado".to_string(),
                ..Default::default()
            }),
            client,
            stdout: Arc::new(Mutex::new(std::io::stdout())),
            sse_clients: Arc::new(Mutex::new(Vec::new())),
        });
        app.load_cookie();
        app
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

    /// Emite um evento da bridge: NDJSON em stdio, `data:` em SSE (HTTP).
    pub fn broadcast(&self, event: Value) {
        if self.config.stdio {
            let line = format!(
                "{}\n",
                serde_json::json!({ "method": "event", "params": event })
            );
            let mut out = self.stdout.lock().unwrap();
            let _ = out.write_all(line.as_bytes());
            let _ = out.flush();
            return;
        }
        let line = format!("data: {}\n\n", event);
        let mut clients = self.sse_clients.lock().unwrap();
        clients.retain_mut(|stream| {
            stream.write_all(line.as_bytes()).is_ok() && stream.flush().is_ok()
        });
    }

    pub fn register_sse(&self, stream: TcpStream) {
        self.sse_clients.lock().unwrap().push(stream);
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
