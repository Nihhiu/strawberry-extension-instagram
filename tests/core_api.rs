// Contrato público da lib (§4.1) consumido como um anfitrião externo:
// Core::new/dispatch/start/stop, CoreConfig{session_dir, account_id,
// poll_ms, api_base}, EventSink. Tudo offline: sem cookie não há rede
// (conversations=[]), e os métodos 501/404 falham antes de qualquer I/O.
use strawberry_extension_instagram::{Core, CoreConfig, EventSink, NoopSink};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Default)]
struct RecordingSink {
    events: Mutex<Vec<(String, serde_json::Value)>>,
}

impl EventSink for RecordingSink {
    fn emit(&self, method: &str, params: serde_json::Value) {
        self.events
            .lock()
            .unwrap()
            .push((method.to_string(), params));
    }
}

fn session_dir(tag: &str) -> std::path::PathBuf {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "strawberry-ig-core-api-{tag}-{}-{unique}",
        std::process::id()
    ))
}

#[test]
fn contrato_core_sem_cookie() {
    let dir = session_dir("sem-cookie");
    let core = Core::new(
        CoreConfig {
            session_dir: dir.clone(),
            account_id: "com.strawberry.instagram".to_string(),
            poll_ms: 0,
            api_base: "http://127.0.0.1:1".to_string(),
        },
        Arc::new(NoopSink),
    )
    .unwrap();

    assert_eq!(core.account_id(), "com.strawberry.instagram");
    assert_eq!(core.session_dir(), &dir);
    assert_eq!(
        core.dispatch("health", serde_json::json!({})).unwrap(),
        serde_json::json!({ "ok": true })
    );
    let caps = core.dispatch("capabilities", serde_json::json!({})).unwrap();
    assert_eq!(caps["protocol"], "bridge/1.7");
    assert_eq!(
        caps["capabilities"],
        serde_json::json!(["sendText", "readReceipts"])
    );
    assert_eq!(caps["features"], serde_json::json!(["messages.page"]));

    let auth = core.dispatch("authStatus", serde_json::json!({})).unwrap();
    assert_eq!(auth["state"], "logged_out");

    // Sem cookie: [] sem tocar na rede.
    assert_eq!(
        core.dispatch("conversations", serde_json::json!({})).unwrap(),
        serde_json::json!([])
    );

    // dispatch (§4.1): erro em String com a mensagem do BridgeError.
    let err = core.dispatch("metodoX", serde_json::json!({})).unwrap_err();
    assert!(err.contains("método desconhecido: metodoX"), "{err}");
    // dispatch_typed: o mesmo erro com o código de estado preservado.
    assert_eq!(
        core.dispatch_typed("edit", serde_json::json!({}))
            .unwrap_err()
            .status,
        501
    );
    assert_eq!(
        core.dispatch_typed("authQr", serde_json::json!({}))
            .unwrap_err()
            .status,
        400
    );

    // start/stop seguros 2× (poll_ms=0: nem sequer arranca thread).
    core.start();
    core.start();
    core.stop();
    core.stop();
}

#[test]
fn contrato_core_cookie_restaurado_e_polling_para() {
    let dir = session_dir("com-cookie");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("cookie.txt"), "sessionid=fake123; csrftoken=abc").unwrap();

    let sink = Arc::new(RecordingSink::default());
    let core = Core::new(
        CoreConfig {
            session_dir: dir,
            account_id: "com.strawberry.instagram".to_string(),
            // Intervalo enorme de propósito: o teste prova que stop()
            // acorda a thread (condvar) em vez de esperar o intervalo.
            poll_ms: 60_000,
            api_base: "http://127.0.0.1:1".to_string(),
        },
        Arc::clone(&sink) as Arc<dyn EventSink>,
    )
    .unwrap();

    let auth = core.dispatch("authStatus", serde_json::json!({})).unwrap();
    assert_eq!(auth["state"], "logged_in", "cookie.txt de session_dir: {auth}");

    core.start();
    core.start(); // idempotente
    let t0 = Instant::now();
    core.stop();
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "stop demorou {:?}",
        t0.elapsed()
    );
    core.stop(); // segunda vez: seguro
    // Nenhum evento foi emitido sem sync (o polling não chegou a correr).
    assert!(sink.events.lock().unwrap().is_empty());
}
