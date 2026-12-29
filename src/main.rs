// Strawberry — bridge Instagram (experimental) sobre a API web
// (direct_v2), em Rust: sidecar binário standalone (stdio + HTTP).
//
// Estado: EXPERIMENTAL e não-oficial. Login por cookie de sessão
// importado do browser; a Meta pode expirar o cookie, pedir checkpoint
// ou mudar endpoints sem aviso. O cliente de rede está isolado em
// instagram.rs; a cookie vive apenas em SESSION_DIR (fora da app).
mod config;
mod dispatch;
mod error;
mod http;
mod instagram;
mod normalize;
mod state;
mod stdio;

use std::sync::Arc;
use std::time::Duration;

fn main() {
    let config = config::Config::from_env();
    let stdio_mode = config.stdio;
    let poll_ms = config.poll_ms;
    let port = config.port;
    let app = state::App::new(config);

    if poll_ms > 0 {
        let app_poll = Arc::clone(&app);
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(poll_ms));
            let _ = app_poll.sync_now();
        });
    }

    if stdio_mode {
        stdio::run(app);
    } else {
        eprintln!("[instagram] bridge experimental em http://127.0.0.1:{port} (login por cookie)");
        http::run(app);
    }
}
