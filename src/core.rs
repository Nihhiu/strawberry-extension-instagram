// Núcleo embutível da bridge Instagram (contrato §4.1 do plano Android):
// `Core` embrulha o `state::App` existente e expõe apenas
// new/dispatch/start/stop. O harness desktop (stdio/HTTP) continua a usar
// o `App` + `dispatch` tipado internamente, sem mudança de protocolo.
use crate::config::Config;
use crate::error::BridgeError;
use crate::state::App;
use serde_json::Value;
use std::io::Write;
use std::net::TcpStream;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Intervalo de polling por omissão (60 s, como no binário atual).
pub const DEFAULT_POLL_MS: u64 = 60_000;
/// Base da API web do Instagram por omissão (sobrescrevível em testes).
pub const DEFAULT_API_BASE: &str = "https://www.instagram.com";

/// Destino dos eventos da bridge (`message.created`, `conversation.updated`, …).
///
/// `emit` é chamado de forma síncrona a partir das threads do core (thread
/// de polling e threads que executam `dispatch` do anfitrião). A
/// implementação deve ser rápida, nunca deve bloquear indefinidamente nem
/// chamar `Core::dispatch` de forma síncrona de dentro de `emit`.
pub trait EventSink: Send + Sync {
    fn emit(&self, method: &str, params: Value);
}

/// Sink que descarta todos os eventos (testes, uso sem canal de eventos).
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopSink;

impl EventSink for NoopSink {
    fn emit(&self, _method: &str, _params: Value) {}
}

/// Sink stdio do harness desktop: uma linha NDJSON
/// `{"method":"event","params":{…}}` por evento, exatamente como antes.
pub struct StdoutSink {
    out: Arc<Mutex<std::io::Stdout>>,
}

impl StdoutSink {
    pub fn new(out: Arc<Mutex<std::io::Stdout>>) -> Self {
        StdoutSink { out }
    }
}

impl EventSink for StdoutSink {
    fn emit(&self, method: &str, params: Value) {
        let line = format!(
            "{}\n",
            serde_json::json!({ "method": method, "params": params })
        );
        if let Ok(mut out) = self.out.lock() {
            let _ = out.write_all(line.as_bytes());
            let _ = out.flush();
        }
    }
}

/// Sink SSE do harness HTTP: `data: {…}` por evento para cada cliente
/// ligado a `/events`, exatamente como antes (o nome do método não entra
/// no fio SSE — compatibilidade com o formato atual).
pub struct SseSink {
    clients: Arc<Mutex<Vec<TcpStream>>>,
}

impl Default for SseSink {
    fn default() -> Self {
        SseSink::new()
    }
}

impl SseSink {
    pub fn new() -> Self {
        SseSink {
            clients: Arc::new(Mutex::new(Vec::new())),
        }
    }

    pub fn register(&self, stream: TcpStream) {
        self.clients.lock().unwrap().push(stream);
    }
}

impl EventSink for SseSink {
    fn emit(&self, _method: &str, params: Value) {
        let line = format!("data: {params}\n\n");
        let mut clients = self.clients.lock().unwrap();
        clients.retain_mut(|stream| {
            stream.write_all(line.as_bytes()).is_ok() && stream.flush().is_ok()
        });
    }
}

/// Configuração do núcleo. `session_dir` é a pasta da sessão (contém
/// `cookie.txt`); no Android o anfitrião injeta a pasta já resolvida e
/// validada por conta, no desktop vem de `STRAWBERRY_SESSION_DIR`
/// (ver `config::Config::from_env`).
#[derive(Clone, Debug)]
pub struct CoreConfig {
    pub session_dir: PathBuf,
    /// Identidade da conta/provider junto do anfitrião. Não altera nenhum
    /// caminho: `session_dir` já é por conta (regra do anfitrião); o core
    /// guarda-o apenas como identidade (`Core::account_id`).
    pub account_id: String,
    /// Intervalo do polling em ms; `0` desliga a thread de polling.
    pub poll_ms: u64,
    /// Base da API web (sobrescrevível em testes com um mock local).
    pub api_base: String,
}

impl CoreConfig {
    /// Configuração com os limites atuais por omissão (polling 60 s, API
    /// real do Instagram).
    pub fn new(session_dir: PathBuf, account_id: impl Into<String>) -> Self {
        CoreConfig {
            session_dir,
            account_id: account_id.into(),
            poll_ms: DEFAULT_POLL_MS,
            api_base: DEFAULT_API_BASE.to_string(),
        }
    }
}

impl Default for CoreConfig {
    fn default() -> Self {
        CoreConfig {
            session_dir: PathBuf::from("."),
            account_id: String::new(),
            poll_ms: DEFAULT_POLL_MS,
            api_base: DEFAULT_API_BASE.to_string(),
        }
    }
}

struct PollShared {
    stopped: Mutex<bool>,
    cvar: Condvar,
}

struct PollHandle {
    shared: Arc<PollShared>,
    thread: std::thread::JoinHandle<()>,
}

/// Núcleo da bridge: dono do estado, do cliente HTTP e (após `start`) da
/// thread de polling. Seguro partilhar entre threads (`Send + Sync`);
/// `dispatch` é apenas `&self`.
///
/// ```
/// use strawberry_extension_instagram::{Core, CoreConfig, NoopSink};
/// use std::sync::Arc;
///
/// let dir = std::env::temp_dir().join("strawberry-ig-core-doctest");
/// let core = Core::new(
///     CoreConfig::new(dir, "com.strawberry.instagram"),
///     Arc::new(NoopSink),
/// )
/// .unwrap();
/// let caps = core.dispatch("capabilities", serde_json::json!({})).unwrap();
/// assert_eq!(caps["protocol"], "bridge/1.7");
/// core.start();
/// core.stop();
/// core.stop(); // segunda vez: seguro, não faz nada
/// ```
pub struct Core {
    app: Arc<App>,
    account_id: String,
    poll_ms: u64,
    poll: Mutex<Option<PollHandle>>,
}

impl Core {
    /// Constrói o núcleo (carrega o cookie de `session_dir/cookie.txt` se
    /// existir, como no binário atual). Não arranca a thread de polling —
    /// isso é `start`.
    pub fn new(cfg: CoreConfig, sink: Arc<dyn EventSink>) -> Result<Self, String> {
        let config = Config {
            // Campos do harness desktop; o núcleo não os usa.
            port: 0,
            api_base: cfg.api_base.trim_end_matches('/').to_string(),
            session_dir: cfg.session_dir,
            poll_ms: cfg.poll_ms,
            account_id: cfg.account_id.clone(),
            stdio: false,
            bridge_token: None,
        };
        let app = App::try_new(config, sink)?;
        Ok(Core {
            poll_ms: cfg.poll_ms,
            account_id: cfg.account_id,
            app,
            poll: Mutex::new(None),
        })
    }

    /// Despacha um método da bridge (v1.7) e devolve o resultado.
    /// Erro: mensagem de `error::BridgeError` (o código de estado fica no
    /// caminho tipado `dispatch_typed`).
    pub fn dispatch(&self, method: &str, params: Value) -> Result<Value, String> {
        self.dispatch_typed(method, params)
            .map_err(|e| e.message)
    }

    /// Como `dispatch`, mas preserva o `BridgeError` (código HTTP +
    /// mensagem) já existente na extensão. É o caminho que o harness
    /// desktop usa internamente para não perder códigos (501/404/…).
    pub fn dispatch_typed(
        &self,
        method: &str,
        params: Value,
    ) -> Result<Value, BridgeError> {
        crate::dispatch::dispatch(&self.app, method, &params)
    }

    /// Arranca a thread de polling própria (primeiro sync após
    /// `poll_ms`, como hoje). Idempotente: chamar outra vez com a thread
    /// a correr não faz nada. Com `poll_ms == 0` não arranca thread.
    pub fn start(&self) {
        if self.poll_ms == 0 {
            return;
        }
        let mut slot = self.poll.lock().unwrap();
        if slot.is_some() {
            return;
        }
        let shared = Arc::new(PollShared {
            stopped: Mutex::new(false),
            cvar: Condvar::new(),
        });
        let thread_shared = Arc::clone(&shared);
        let app = Arc::clone(&self.app);
        let poll_ms = self.poll_ms;
        let thread = std::thread::spawn(move || {
            let mut stopped = thread_shared.stopped.lock().unwrap();
            loop {
                if *stopped {
                    break;
                }
                let (guard, timeout) = thread_shared
                    .cvar
                    .wait_timeout(stopped, Duration::from_millis(poll_ms))
                    .unwrap();
                stopped = guard;
                if *stopped {
                    break;
                }
                if timeout.timed_out() {
                    // O sync corre sem segurar o lock de polling.
                    drop(stopped);
                    let _ = app.sync_now();
                    stopped = thread_shared.stopped.lock().unwrap();
                }
            }
        });
        *slot = Some(PollHandle { shared, thread });
    }

    /// Sinaliza a thread de polling e junta-a. Seguro chamar 2× (a
    /// segunda não faz nada). Depois de `stop`, `start` pode voltar a
    /// arrancar a thread.
    pub fn stop(&self) {
        let handle = self.poll.lock().unwrap().take();
        let Some(handle) = handle else {
            return;
        };
        {
            let mut stopped = handle.shared.stopped.lock().unwrap();
            *stopped = true;
        }
        handle.shared.cvar.notify_all();
        let _ = handle.thread.join();
    }

    /// Identidade da conta configurada em `CoreConfig::account_id`.
    pub fn account_id(&self) -> &str {
        &self.account_id
    }

    /// Pasta de sessão em uso (`session_dir`, onde vive `cookie.txt`).
    pub fn session_dir(&self) -> &PathBuf {
        &self.app.config.session_dir
    }

    /// Acesso ao `App` interno — apenas para o harness desktop deste
    /// crate (stdio/HTTP). O anfitrião Android consome só
    /// new/dispatch/start/stop.
    #[doc(hidden)]
    pub fn app(&self) -> Arc<App> {
        Arc::clone(&self.app)
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        // Nunca deixar a thread de polling órfã com um `App` vivo.
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Instant;

    #[derive(Default)]
    struct RecordingSink {
        events: Mutex<Vec<(String, Value)>>,
    }

    impl EventSink for RecordingSink {
        fn emit(&self, method: &str, params: Value) {
            self.events
                .lock()
                .unwrap()
                .push((method.to_string(), params));
        }
    }

    fn test_core(poll_ms: u64, sink: Arc<dyn EventSink>) -> (Core, PathBuf) {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir()
            .join(format!("strawberry-ig-core-test-{}-{unique}", std::process::id()))
            .join("session");
        let cfg = CoreConfig {
            session_dir: dir.clone(),
            account_id: "com.strawberry.instagram".to_string(),
            poll_ms,
            api_base: "http://127.0.0.1:1".to_string(),
        };
        (Core::new(cfg, sink).unwrap(), dir)
    }

    #[test]
    fn dispatch_publico_e_tipado() {
        let (core, dir) = test_core(0, Arc::new(NoopSink));
        assert_eq!(core.account_id(), "com.strawberry.instagram");
        assert_eq!(core.session_dir(), &dir);
        assert_eq!(
            core.dispatch("health", json!({})).unwrap(),
            json!({ "ok": true })
        );
        let caps = core.dispatch("capabilities", json!({})).unwrap();
        assert_eq!(caps["protocol"], "bridge/1.7");
        assert_eq!(caps["capabilities"], json!(["sendText", "readReceipts"]));
        // Sem cookie: conversations=[] (sem rede), authStatus logged_out.
        assert_eq!(core.dispatch("conversations", json!({})).unwrap(), json!([]));
        assert_eq!(core.dispatch("authStatus", json!({})).unwrap()["state"], "logged_out");
        // dispatch (String): mensagem do BridgeError.
        let err = core.dispatch("metodoX", json!({})).unwrap_err();
        assert!(err.contains("método desconhecido: metodoX"), "{err}");
        // dispatch_typed: preserva os códigos HTTP existentes.
        assert_eq!(
            core.dispatch_typed("edit", json!({})).unwrap_err().status,
            501
        );
        assert_eq!(
            core.dispatch_typed("hide", json!({})).unwrap_err().status,
            404
        );
    }

    #[test]
    fn broadcast_alimenta_o_sink_com_evento() {
        let sink = Arc::new(RecordingSink::default());
        let (core, _dir) = test_core(0, Arc::clone(&sink) as Arc<dyn EventSink>);
        core.app()
            .broadcast(json!({ "type": "conversation.updated", "conversationId": "x" }));
        let events = sink.events.lock().unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].0, "event");
        assert_eq!(events[0].1["type"], "conversation.updated");
    }

    #[test]
    fn cookie_em_session_dir_e_restaurado() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir()
            .join(format!("strawberry-ig-core-cookie-{}-{unique}", std::process::id()))
            .join("session");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("cookie.txt"), "sessionid=fake123; csrftoken=abc").unwrap();
        let core = Core::new(
            CoreConfig {
                session_dir: dir.clone(),
                poll_ms: 0,
                ..CoreConfig::default()
            },
            Arc::new(NoopSink),
        )
        .unwrap();
        assert_eq!(
            core.dispatch("authStatus", json!({})).unwrap()["state"],
            "logged_in"
        );
    }

    #[test]
    fn start_stop_idempotentes_e_stop_acorda_a_thread() {
        // poll_ms=0: start/stop são no-ops seguros.
        let (core, _dir) = test_core(0, Arc::new(NoopSink));
        core.start();
        core.start();
        core.stop();
        core.stop();

        // poll_ms grande: stop tem de acordar a thread (condvar), não
        // esperar o intervalo inteiro.
        let (core, _dir) = test_core(60_000, Arc::new(NoopSink));
        core.start();
        core.start(); // idempotente: uma só thread
        let t0 = Instant::now();
        core.stop();
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "stop demorou {:?}",
            t0.elapsed()
        );
        core.stop(); // segunda vez: seguro
        // start após stop volta a arrancar (e para de novo).
        core.start();
        core.stop();
    }
}
