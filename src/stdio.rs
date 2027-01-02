// Transporte stdio (M2, zero portas): NDJSON sobre stdin/stdout.
// Requests {"id":n,"method":"send","params":{...}}, respostas
// {"id":n,"result":...} | {"id":n,"error":{"code":502,"message":"..."}},
// notificações {"method":"event","params":{...}}.
// Stdout é o canal do protocolo: logs só para stderr. EOF no stdin
// (supervisor morreu) termina o processo — sem órfãos.
use crate::dispatch::dispatch;
use crate::state::App;
use serde_json::{json, Value};
use std::io::{BufRead, Stdout, Write};
use std::sync::{Arc, Mutex};

pub fn run(app: Arc<App>, stdout: Arc<Mutex<Stdout>>, port: u16) -> ! {
    eprintln!("[bridge] transporte stdio ativo (porta {port} ignorada)");
    let stdin = std::io::stdin();
    let reader = stdin.lock();
    for line in reader.lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let app = Arc::clone(&app);
        // O mesmo `stdout` partilhado com o StdoutSink: respostas e
        // eventos NDJSON serializam no mesmo lock, como antes.
        let stdout = Arc::clone(&stdout);
        std::thread::spawn(move || {
            let respond = |payload: Value| {
                let mut out = stdout.lock().unwrap();
                let _ = writeln!(out, "{payload}");
                let _ = out.flush();
            };
            match serde_json::from_str::<Value>(&line) {
                Ok(req) => {
                    let id = req.get("id").cloned().unwrap_or(Value::Null);
                    let method = req
                        .get("method")
                        .and_then(|m| m.as_str().unwrap_or("").to_string().into())
                        .unwrap_or_default();
                    let empty = Value::Object(Default::default());
                    let params = req.get("params").filter(|p| !p.is_null()).unwrap_or(&empty);
                    match dispatch(&app, &method, params) {
                        Ok(result) => respond(json!({ "id": id, "result": result })),
                        Err(e) => {
                            eprintln!("[bridge:stdio] {}", e.message);
                            respond(
                                json!({ "id": id, "error": { "code": e.status, "message": e.message } }),
                            );
                        }
                    }
                }
                Err(e) => {
                    eprintln!("[bridge:stdio] {e}");
                    respond(
                        json!({ "id": Value::Null, "error": { "code": 500, "message": e.to_string() } }),
                    );
                }
            }
        });
    }
    // EOF/erro no stdin = o supervisor Rust morreu; sair já (os processos
    // Node ficavam órfãos sem isto — ver shutdown no harness original).
    eprintln!("[bridge] stdin fechado; a terminar");
    std::process::exit(0)
}
