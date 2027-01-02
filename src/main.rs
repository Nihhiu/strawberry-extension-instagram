// Strawberry — bridge Instagram (experimental) sobre a API web
// (direct_v2), em Rust: sidecar binário standalone (stdio + HTTP).
//
// Estado: EXPERIMENTAL e não-oficial. Login por cookie de sessão
// importado do browser; a Meta pode expirar o cookie, pedir checkpoint
// ou mudar endpoints sem aviso. O cliente de rede está isolado em
// instagram.rs; o cookie vive apenas em SESSION_DIR (fora da app).
//
// Este binário é o harness desktop fino sobre a lib core
// (`strawberry_extension_instagram`): lê a configuração dos envs atuais,
// escolhe o sink do transporte (stdout NDJSON ou SSE), arranca o polling
// do core e serve stdio/HTTP. Comportamento inalterado face ao binário
// original; a mesma lib é consumida in-process no Android.
use strawberry_extension_instagram::config::Config;
use strawberry_extension_instagram::core::{SseSink, StdoutSink};
use strawberry_extension_instagram::{Core, CoreConfig, EventSink};
use std::sync::{Arc, Mutex};

fn main() {
    let config = Config::from_env();
    let stdio_mode = config.stdio;
    let port = config.port;
    let core_config = CoreConfig {
        session_dir: config.session_dir.clone(),
        account_id: config.account_id.clone(),
        poll_ms: config.poll_ms,
        api_base: config.api_base.clone(),
    };

    if stdio_mode {
        // StdoutSink e respostas stdio partilham o mesmo stdout com lock,
        // para eventos e respostas nunca se misturarem a meio da linha.
        let stdout = Arc::new(Mutex::new(std::io::stdout()));
        let sink: Arc<dyn EventSink> = Arc::new(StdoutSink::new(Arc::clone(&stdout)));
        let core = Core::new(core_config, sink).expect("core Instagram deve construir");
        core.start();
        strawberry_extension_instagram::stdio::run(core.app(), stdout, port);
    } else {
        let sse = Arc::new(SseSink::new());
        let sink: Arc<dyn EventSink> = Arc::clone(&sse) as Arc<dyn EventSink>;
        let core = Core::new(core_config, sink).expect("core Instagram deve construir");
        core.start();
        eprintln!("[instagram] bridge experimental em http://127.0.0.1:{port} (login por cookie)");
        // Porta e token são do harness HTTP, não do core: vão explícitos.
        strawberry_extension_instagram::http::run(core.app(), sse, port, config.bridge_token.clone());
    }
}
