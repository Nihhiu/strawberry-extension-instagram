// Strawberry — bridge Instagram (experimental) sobre a API web
// (direct_v2), em Rust.
//
// Este crate é simultaneamente:
// - a **lib core** embutível (`Core`/`CoreConfig`/`EventSink`, contrato
//   §4.1 do plano Android): o anfitrião nativo usa só essas três; e
// - o **harness desktop** do binário `server` (transportes stdio/HTTP em
//   `stdio.rs`/`http.rs`, comportamento e protocolo bridge v1.7
//   inalterados face ao binário original).
//
// Estado: EXPERIMENTAL e não-oficial. Login por cookie de sessão
// importado do browser; a Meta pode expirar o cookie, pedir checkpoint
// ou mudar endpoints sem aviso. O cookie vive apenas em `session_dir`
// (fora da app, injetado pelo anfitrião/harness).
pub mod config;
pub mod core;
pub mod dispatch;
pub mod error;
pub mod http;
pub mod instagram;
pub mod normalize;
pub mod state;
pub mod stdio;

pub use core::{Core, CoreConfig, EventSink, NoopSink};
pub use error::{BridgeError, BridgeResult};
