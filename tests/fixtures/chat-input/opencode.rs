use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

use serde_json::{json, Value};

const SESSION: &str = "ses_input";

pub struct Server {
    pub url: String,
    pub reply: Receiver<Value>,
}

impl Server {
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (reply_tx, reply) = mpsc::channel();
        thread::spawn(move || {
            let (mut events, path, _) = request(&listener);
            assert_eq!(path, "GET /api/event");
            write!(
                events,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            event(&mut events, "server.connected", json!({}));

            let (mut connection, path, create) = request(&listener);
            assert_eq!(path, "POST /api/session");
            let directory = create["location"]["directory"].as_str().unwrap();
            response(
                &mut connection,
                json!({"data":{"id":SESSION,"location":{"directory":directory}}}),
            );
            let (mut connection, path, select) = request(&listener);
            assert_eq!(path, format!("POST /api/session/{SESSION}/model"));
            assert_eq!(
                select,
                json!({"model":{"providerID":"opencode","id":"fixture"}})
            );
            no_content(&mut connection);
            let (mut connection, path, prompt) = request(&listener);
            assert_eq!(path, format!("POST /api/session/{SESSION}/prompt"));
            response(
                &mut connection,
                json!({"data":{"id":prompt["id"], "sessionID":SESSION}}),
            );

            event(
                &mut events,
                "session.execution.started",
                json!({"sessionID":SESSION}),
            );
            event(
                &mut events,
                "permission.asked",
                json!({"sessionID":SESSION, "id":"per_fixture"}),
            );
            let (mut connection, path, decision) = request(&listener);
            assert_eq!(
                path,
                format!("POST /api/session/{SESSION}/permission/per_fixture/reply")
            );
            assert_eq!(decision, json!({"decision":"reject"}));
            no_content(&mut connection);
            event(
                &mut events,
                "form.created",
                json!({"form":{"id":"frm_unrelated","sessionID":"ses_other"}}),
            );
            event(
                &mut events,
                "form.created",
                json!({"form":{
                    "id":"frm_input","sessionID":SESSION,"metadata":{"kind":"question"},
                    "fields":[{"key":"q0","type":"string","title":"Tree","description":"Pick a tree",
                        "options":[{"label":"Cedar","value":"cedar"},{"label":"Oak","value":"oak"}]}],
                }}),
            );
            let (mut connection, path, answer) = request(&listener);
            assert_eq!(
                path,
                format!("POST /api/session/{SESSION}/form/frm_input/reply")
            );
            reply_tx.send(answer).unwrap();
            no_content(&mut connection);
            event(
                &mut events,
                "form.replied",
                json!({"sessionID":SESSION,"id":"frm_input"}),
            );
            event(
                &mut events,
                "session.text.started",
                json!({"sessionID":SESSION}),
            );
            event(
                &mut events,
                "session.text.delta",
                json!({"sessionID":SESSION,"delta":"ced"}),
            );
            event(
                &mut events,
                "session.text.ended",
                json!({"sessionID":SESSION,"text":"cedar"}),
            );
            event(
                &mut events,
                "session.execution.succeeded",
                json!({"sessionID":SESSION}),
            );
        });
        Self { url, reply }
    }
}

fn request(listener: &TcpListener) -> (TcpStream, String, Value) {
    let (mut stream, _) = listener.accept().unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(8)))
        .unwrap();
    let mut reader = BufReader::new(&mut stream);
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    let path = first.trim_end().rsplit_once(' ').unwrap().0.to_owned();
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if line.trim().is_empty() {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let body = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).unwrap()
    };
    (stream, path, body)
}

fn response(connection: &mut TcpStream, value: Value) {
    let body = value.to_string();
    write!(connection, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
}

fn no_content(connection: &mut TcpStream) {
    write!(
        connection,
        "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
}

fn event(events: &mut TcpStream, kind: &str, data: Value) {
    write!(events, "data: {}\n\n", json!({"type":kind,"data":data})).unwrap();
}
