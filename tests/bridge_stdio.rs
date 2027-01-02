// Teste de integração stdio (NDJSON) contra mock GraphQL stateful:
// health/capabilities/authStatus/send correlacionados por id, evento
// message.created emitido pelo poll ao aparecer mensagem nova, e saída
// limpa quando o stdin fecha (EOF).
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn read_request(stream: &mut TcpStream) -> Option<(String, String, String, String)> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = p + 4;
                    break;
                }
            }
            Err(_) => return None,
        }
    }
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.lines();
    let first = lines.next().unwrap_or("");
    let mut fp = first.split_whitespace();
    let method = fp.next().unwrap_or("").to_string();
    let path = fp.next().unwrap_or("").to_string();
    let mut cookie = String::new();
    let mut len = 0usize;
    for line in lines {
        if let Some(i) = line.find(':') {
            let k = line[..i].trim().to_ascii_lowercase();
            let v = line[i + 1..].trim();
            if k == "cookie" {
                cookie = v.to_string();
            } else if k == "content-length" {
                len = v.parse().unwrap_or(0);
            }
        }
    }
    let mut body = buf[header_end..].to_vec();
    while body.len() < len {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => body.extend_from_slice(&chunk[..n]),
            Err(_) => break,
        }
    }
    body.truncate(len);
    Some((
        method,
        path,
        cookie,
        String::from_utf8_lossy(&body).into_owned(),
    ))
}

fn respond(stream: &mut TcpStream, status: u16, body: &str) {
    let head = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

struct Mock {
    port: u16,
    sent: Arc<Mutex<Vec<String>>>,
}

fn graph_node(id: &str, text: &str, ts_ms: i64) -> serde_json::Value {
    serde_json::json!({
        "id": id,
        "sender_fbid": "222",
        "content_type": "TEXT",
        "text_body": text,
        "timestamp_ms": ts_ms
    })
}

fn graph_thread(nodes: Vec<serde_json::Value>, last_activity_ms: i64) -> serde_json::Value {
    serde_json::json!({
        "id": "t1",
        "thread_id": "3402820001",
        "thread_fbid": "t1",
        "thread_title": "",
        "viewer_id": "7",
        "viewer": { "interop_messaging_user_fbid": "111" },
        "users": [
            { "id": "7", "username": "eu", "full_name": "Eu", "interop_messaging_user_fbid": "111" },
            { "id": "42", "username": "ana.martins", "full_name": "Ana Martins", "interop_messaging_user_fbid": "222" }
        ],
        "marked_as_unread": false,
        "last_activity_timestamp_ms": last_activity_ms,
        "slide_read_receipts": [
            { "participant_fbid": "111", "watermark_timestamp_ms": last_activity_ms },
            { "participant_fbid": "222", "watermark_timestamp_ms": 0 }
        ],
        "slide_messages": { "edges": nodes.iter().map(|n| serde_json::json!({ "node": n })).collect::<Vec<_>>() }
    })
}

fn start_mock() -> Mock {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let sent = Arc::new(Mutex::new(Vec::<String>::new()));
    let inbox_calls = Arc::new(AtomicUsize::new(0));
    let sent2 = Arc::clone(&sent);
    let inbox2 = Arc::clone(&inbox_calls);
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut stream) = conn else { continue };
            let sent = Arc::clone(&sent2);
            let inbox_calls = Arc::clone(&inbox2);
            std::thread::spawn(move || {
                let Some((method, path, cookie, body)) = read_request(&mut stream) else {
                    return;
                };
                if !cookie.contains("sessionid=fake123") {
                    respond(&mut stream, 401, "{}");
                    return;
                }
                if path == "/" && method == "GET" {
                    respond(
                        &mut stream,
                        200,
                        r#"<html><head><script>{"DTSGInitialData",[],{"token":"dtsg123"} "LSD",[],{"token":"lsd123"}</script></head></html>"#,
                    );
                } else if path.starts_with("/api/graphql") && method == "POST" {
                    if body.contains("useFeatureLimitsOffMsysQuery") {
                        respond(&mut stream, 200, r#"{"data":{"xfb_feature_limits":{}}}"#);
                    } else if body.contains("PolarisDirectInboxQuery") {
                        let call = inbox_calls.fetch_add(1, Ordering::SeqCst) + 1;
                        let (id, text, ts_ms) = if call == 1 {
                            ("mid.$m1", "primeira", 1790000001000i64)
                        } else {
                            ("mid.$m2", "segunda nova", 1790000002000i64)
                        };
                        let thread_val = graph_thread(vec![graph_node(id, text, ts_ms)], ts_ms);
                        let payload = serde_json::json!({
                            "data": { "get_slide_mailbox_for_iris_subscription": {
                                "threads_by_folder": { "edges": [
                                    { "node": { "as_ig_direct_thread": thread_val } }
                                ] }
                            } }
                        });
                        respond(&mut stream, 200, &payload.to_string());
                    } else if body.contains("IGDThreadDetailQuery") {
                        // newest-first, como o payload real
                        let thread_val = graph_thread(
                            vec![
                                graph_node("mid.$m2", "segunda nova", 1790000002000),
                                graph_node("mid.$m1", "primeira", 1790000001000),
                            ],
                            1790000002000,
                        );
                        let payload = serde_json::json!({
                            "data": { "get_slide_thread_nullable": {
                                "as_ig_direct_thread": thread_val
                            } }
                        });
                        respond(&mut stream, 200, &payload.to_string());
                    } else if body.contains("IGDirectTextSendMutation") {
                        sent.lock().unwrap().push(body);
                        respond(&mut stream, 200, r#"{"data":{"x":{"id":"mid.$m9"}}}"#);
                    } else if body.contains("useIGDMarkThreadAsReadMutation") {
                        respond(
                            &mut stream,
                            200,
                            r#"{"data":{"xig_direct_item_seen_mutation_with_slide_messaging_response":{"watermark_timestamp_ms":1790000002000}}}"#,
                        );
                    } else {
                        respond(&mut stream, 404, "{}");
                    }
                } else {
                    respond(&mut stream, 404, "{}");
                }
            });
        }
    });
    Mock { port, sent }
}

fn send_line(stdin: &mut ChildStdin, line: &str) {
    stdin.write_all(line.as_bytes()).unwrap();
    stdin.write_all(b"\n").unwrap();
    stdin.flush().unwrap();
}

#[test]
fn bridge_stdio_evento_e_eof() {
    let mock = start_mock();
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let session = std::env::temp_dir()
        .join(format!(
            "strawberry-ig-stdio-test-{}-{unique}",
            std::process::id()
        ))
        .join("session");
    std::fs::create_dir_all(&session).unwrap();
    std::fs::write(
        session.join("cookie.txt"),
        "sessionid=fake123; csrftoken=abc",
    )
    .unwrap();

    let mut child: Child = Command::new(env!("CARGO_BIN_EXE_server"))
        .env("STRAWBERRY_TRANSPORT", "stdio")
        .env(
            "INSTAGRAM_API_BASE",
            format!("http://127.0.0.1:{}", mock.port),
        )
        .env("INSTAGRAM_SESSION_DIR", &session)
        .env("INSTAGRAM_POLL_MS", "200")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn server stdio");

    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            match line {
                Ok(l) => {
                    if tx.send(l).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    send_line(&mut stdin, r#"{"id":1,"method":"health"}"#);
    send_line(&mut stdin, r#"{"id":2,"method":"capabilities"}"#);
    send_line(&mut stdin, r#"{"id":3,"method":"authStatus"}"#);
    send_line(
        &mut stdin,
        r#"{"id":4,"method":"send","params":{"conversationId":"com.strawberry.instagram:t1","text":"olá stdio"}}"#,
    );

    // Recolhe respostas correlacionadas e aguarda o evento do poll.
    let mut by_id: Vec<serde_json::Value> = Vec::new();
    let mut event_text: Option<String> = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let remaining = deadline - Instant::now();
        let Ok(line) = rx.recv_timeout(remaining.min(Duration::from_millis(500))) else {
            if by_id.len() >= 4 && event_text.is_some() {
                break;
            }
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if v.get("method").and_then(|m| m.as_str()) == Some("event") {
            if let Some(text) = v["params"]["message"]["text"].as_str() {
                if text.contains("segunda nova") {
                    event_text = Some(text.to_string());
                }
            }
        } else if v.get("id").is_some() {
            by_id.push(v);
        }
        if by_id.len() >= 4 && event_text.is_some() {
            break;
        }
    }

    let find = |id: u64| {
        by_id
            .iter()
            .find(|v| v["id"].as_u64() == Some(id))
            .cloned()
            .unwrap_or_else(|| panic!("resposta id={id} em falta; recebidas: {by_id:?}"))
    };
    assert_eq!(find(1)["result"]["ok"], true, "health correlacionado");
    let caps = find(2);
    assert_eq!(
        caps["result"]["protocol"], "bridge/1.7",
        "capabilities: {caps}"
    );
    let auth = find(3);
    assert_eq!(
        auth["result"]["state"], "logged_in",
        "cookie restaurado da sessão: {auth}"
    );
    let sent_msg = find(4);
    assert_eq!(
        sent_msg["result"]["status"], "delivered",
        "send stdio: {sent_msg}"
    );

    let recorded = mock.sent.lock().unwrap().clone();
    assert!(
        recorded
            .iter()
            .any(|b| b.contains("ol%C3%A1+stdio") || b.contains("olá")),
        "mock recebeu o envio stdio (form): {recorded:?}"
    );

    assert!(
        event_text.is_some(),
        "evento message.created com 'segunda nova' emitido pelo poll; recebidas: {by_id:?}"
    );

    // EOF no stdin => o processo sai sozinho.
    drop(stdin);
    let exit_deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait().unwrap() {
            Some(_status) => break,
            None => {
                assert!(Instant::now() < exit_deadline, "processo não saiu após EOF");
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}
