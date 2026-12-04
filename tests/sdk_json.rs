#![cfg(unix)]

use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use agent_kit::managed::{AgkitClient, CommandRun};
use serde_json::{json, Value};

#[path = "fixtures/json_response.rs"]
mod json_response;
use json_response::response_data;

#[tokio::test]
async fn raw_and_bound_sdk_requests_require_a_registered_client() {
    let root = tempfile::tempdir().unwrap();
    let raw = AgkitClient::from_path(root.path().join("data")).unwrap();
    assert_eq!(
        response(&raw, json!({"command":"clients register"})).await["code"],
        "invalid_request"
    );
    assert_eq!(
        response(&raw, json!({"command":"version","clientId":42})).await["code"],
        "invalid_request"
    );
    assert_eq!(
        response(&raw, json!({"command":"version","clientId":"editor"})).await["code"],
        "client_not_registered"
    );
    let editor = AgkitClient::from_client_path(root.path().join("data"), "editor".into()).unwrap();
    let registration = response(&editor, json!({"command":"clients register"})).await;
    assert_eq!(
        registration["data"],
        json!({"clientId":"editor","created":true})
    );
    assert_eq!(
        response(
            &editor,
            json!({"command":"clients register","clientId":"viewer"})
        )
        .await["code"],
        "invalid_request"
    );
    assert_eq!(
        response(&editor, json!({"command":"version"})).await["code"],
        "ok"
    );
    assert_eq!(
        response(&editor, json!({"command":"clients delete"})).await["code"],
        "confirmation_required"
    );
    assert_eq!(
        response(&editor, json!({"command":"clients delete","yes":true})).await["data"]["deleted"],
        true
    );
    assert_eq!(
        response(&editor, json!({"command":"version"})).await["code"],
        "client_not_registered"
    );
}

#[tokio::test]
async fn embedded_json_api_covers_cli_commands_and_streaming() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let bin = root.join("bin");
    fs::create_dir(&bin).unwrap();
    let fixture = fixtures().join("provider-cli");
    for name in ["codex", "agy", "opencode"] {
        install_fixture(&fixture, &bin.join(name));
    }
    // This integration-test binary owns the provider environment.
    env::set_var("HOME", root);
    env::remove_var("CODEX_HOME");
    env::remove_var("XDG_DATA_HOME");
    env::set_var("AGKIT_CAPTURE", root.join("capture.tsv"));
    env::set_var("AGKIT_FIXTURE_MODE", "");
    env::set_var(
        "PATH",
        env::join_paths(
            std::iter::once(bin.clone())
                .chain(env::split_paths(&env::var_os("PATH").unwrap_or_default())),
        )
        .unwrap(),
    );

    let client = AgkitClient::for_client("agkit".into(), None).unwrap();
    for (request, cli_args) in [
        (
            json!({"command":"providers list"}),
            &["providers", "list"][..],
        ),
        (
            json!({"command":"providers status","providerId":"codex"}),
            &["providers", "status", "-p", "codex"],
        ),
        (
            json!({"command":"models list","providerId":"opencode"}),
            &["models", "list", "-p", "opencode"],
        ),
        (json!({"command":"mcp list"}), &["mcp", "list"]),
    ] {
        assert_eq!(invoke(&client, request).await, cli(cli_args));
    }
    let empty_sessions = json!({"sessions":[],"nextCursor":null});
    assert_eq!(
        invoke(&client, json!({"command":"sessions list"})).await,
        empty_sessions
    );
    assert_eq!(cli(&["sessions", "list"]), empty_sessions);

    let opencode_status = invoke(
        &client,
        json!({"command":"providers status","providerId":"opencode"}),
    )
    .await;
    assert_eq!(
        opencode_status,
        json!({"providers":[{
            "providerId":"opencode","name":"OpenCode","installed":true,
            "authState":null,"binaryPath":bin.join("opencode"),
        }]})
    );

    let mut quota = invoke(
        &client,
        json!({"command":"quota show","providerId":"codex"}),
    )
    .await;
    let mut cli_quota = cli(&["quota", "show", "-p", "codex"]);
    quota.as_object_mut().unwrap().remove("checkedAt");
    cli_quota.as_object_mut().unwrap().remove("checkedAt");
    assert_eq!(quota, cli_quota);
    assert_eq!(quota["available"], true);

    let confirmation = invoke(
        &client,
        json!({"command":"providers login","providerId":"codex"}),
    )
    .await;
    assert_eq!(confirmation["code"], "confirmation_required");
    assert_eq!(
        invoke(
            &client,
            json!({"command":"providers login","providerId":"codex","yes":true})
        )
        .await,
        cli(&["providers", "login", "-p", "codex", "--yes"]),
    );

    let install = invoke(
        &client,
        json!({
            "command":"mcp install","targetId":"codex",
            "config":{"mcpServers":{"fixture":{"url":"http://127.0.0.1:4100/mcp"}}},
        }),
    )
    .await;
    assert_eq!(
        install,
        json!({
            "targetId":"codex","installed":["fixture"],"overwritten":[],"unchanged":[],
        })
    );
    let status = json!({"command":"mcp status","targetId":"codex","name":"fixture"});
    assert_eq!(
        invoke(&client, status.clone()).await,
        cli(&["mcp", "status", "-t", "codex", "-n", "fixture"])
    );
    assert_eq!(invoke(&client, status.clone()).await["configured"], true);
    assert_eq!(
        invoke(
            &client,
            json!({
                "command":"mcp remove","targetId":"codex","name":"fixture",
            })
        )
        .await,
        json!({"targetId":"codex","name":"fixture","removed":true})
    );
    assert_eq!(invoke(&client, status).await["configured"], false);

    let turn = client.run(json!({
        "command":"chat",
        "providerId":"codex","model":"model-a","prompt":"Remember cedar","effort":"default",
    }));
    let done = event(&turn, "completed").await;
    let session = done["sessionId"].as_str().unwrap();
    assert_eq!(done["answer"], "Codex answer");
    assert!(turn.read_event().await.is_none());
    assert_eq!(
        invoke(
            &client,
            json!({
                "command":"sessions history","sessionId":session,"limit":1,
            })
        )
        .await,
        cli(&[
            "sessions",
            "history",
            "--session-id",
            session,
            "--limit",
            "1"
        ])
    );
    assert_eq!(
        invoke(
            &client,
            json!({
                "command":"sessions delete","sessionId":session,
            })
        )
        .await,
        json!({
            "status":"failed",
            "code":"confirmation_required",
            "data":null,
            "message":"Send yes: true to delete the session and its linked provider sessions",
        })
    );
    assert_eq!(
        response(
            &client,
            json!({"command":"sessions delete","sessionId":session,"yes":true}),
        )
        .await,
        json!({
            "status":"success","code":"ok","message":null,
            "data":{"sessionId":session,"deleted":true},
        })
    );

    let codex = bin.join("codex");
    install_fixture(&fixtures().join("chat-steering/provider-cli"), &codex);
    let turn = client.run(json!({
        "command":"chat",
        "providerId":"codex","model":"fixture","prompt":"Wait for steering","effort":"default","steerable":true,
    }));
    let start = event(&turn, "started").await;
    assert_eq!(invoke(&client, json!({
        "command":"chat steer","sessionId":start["sessionId"],"turnId":start["turnId"],"prompt":"Say cedar",
    })).await, json!({"sessionId":start["sessionId"],"turnId":start["turnId"],"accepted":true}));
    assert_eq!(event(&turn, "completed").await["answer"], "cedar");

    install_fixture(&fixtures().join("chat-input/provider-cli"), &codex);
    env::set_var("AGKIT_TEST_QUESTIONS", "one");
    let turn = client.run(json!({
        "command":"chat",
        "providerId":"codex","model":"fixture","prompt":"Ask a question","effort":"default","interactive":true,
    }));
    let question = event(&turn, "input_required").await;
    assert_eq!(invoke(&client, json!({
        "command":"chat answer","requestId":question["requestId"],"answers":{"tree":["Cedar"]},
    })).await, json!({"requestId":question["requestId"],"submitted":true}));
    assert_eq!(
        event(&turn, "completed").await["sessionId"],
        question["sessionId"]
    );
    assert!(turn.read_event().await.is_none());

    env::set_var("AGKIT_TEST_QUESTIONS", "approval");
    let turn = client.run(json!({
        "command":"chat",
        "sessionId":question["sessionId"],"providerId":"codex","model":"fixture",
        "prompt":"Read the active page","effort":"default","interactive":true,
    }));
    let approval = event(&turn, "input_required").await;
    assert_eq!(approval["sessionId"], question["sessionId"]);
    let approval_id = approval["questions"][0]["id"].as_str().unwrap();
    assert_eq!(invoke(&client, json!({
        "command":"chat answer","requestId":approval["requestId"],"answers":{(approval_id):["allowSession"]},
    })).await, json!({"requestId":approval["requestId"],"submitted":true}));
    assert_eq!(event(&turn, "completed").await["answer"], "Snapshot read");
    let turn = client.run(json!({
        "command":"chat",
        "sessionId":question["sessionId"],"providerId":"codex","model":"fixture",
        "prompt":"Read again","effort":"default","interactive":true,
    }));
    assert_eq!(event(&turn, "completed").await["answer"], "Snapshot read");

    for request in [
        json!({"command":"sessions list","limit":0}),
        json!({"command":"providers status","providerId":"antigravity"}),
        json!({"command":"providers list","unknown":true}),
        json!("{\"command\":\"providers list\"}"),
        json!([]),
        json!({"method":"providers list"}),
        json!({"command":"providers.list"}),
        json!({"command":"p l"}),
    ] {
        let failed = invoke(&client, request).await;
        assert_eq!(failed["status"], "failed");
        assert_eq!(failed["code"], "invalid_request");
    }
    let invalid = client.run(json!({"command":"chat"}));
    assert_eq!(event(&invalid, "failed").await["code"], "invalid_request");
    assert!(invalid.read_event().await.is_none());
    assert_eq!(
        invoke(&client, json!({"command":"version"})).await["version"],
        env!("CARGO_PKG_VERSION")
    );
    let help = invoke(&client, json!({"command":"help"})).await;
    let commands = help["commands"].as_array().unwrap();
    assert_eq!(commands.len(), 20);
    assert!(commands.contains(&json!("clients register")));
    assert!(commands.contains(&json!("clients delete")));
    assert!(commands.contains(&json!("mcp installed")));
    assert!(commands.contains(&json!("chat")));
    assert!(commands.contains(&json!("sessions delete")));
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

fn install_fixture(source: &Path, target: &Path) {
    fs::copy(source, target).unwrap();
    fs::set_permissions(target, fs::Permissions::from_mode(0o700)).unwrap();
}

fn cli(args: &[&str]) -> Value {
    let result = Command::new(env!("CARGO_BIN_EXE_agkit"))
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    response_data(serde_json::from_slice(&result.stdout).unwrap())
}

async fn invoke(client: &AgkitClient, request: Value) -> Value {
    response_data(response(client, request).await)
}

async fn response(client: &AgkitClient, request: Value) -> Value {
    let command = client.run(request);
    tokio::time::timeout(Duration::from_secs(8), async {
        let response = command
            .read_event()
            .await
            .expect("Expected one command response");
        assert!(command.read_event().await.is_none());
        response
    })
    .await
    .expect("SDK request timed out")
}

async fn event(turn: &CommandRun, expected: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let event = response_data(turn.read_event().await.expect("Expected JSON event"));
            if event["type"] == expected || (expected == "failed" && event["status"] == "failed") {
                return event;
            }
            assert_ne!(event["status"], "failed", "{event}");
            assert_ne!(event["type"], "completed", "{event}");
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Timed out waiting for {expected}"))
}
