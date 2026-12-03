#![cfg(unix)]

use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use agent_kit::managed::{ChatTurn, ManagedClient};
use serde_json::{json, Value};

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

    let client = ManagedClient::open(None).unwrap();
    for (request, cli_args) in [
        (
            json!({"method":"providers.list"}),
            &["providers", "list"][..],
        ),
        (
            json!({"method":"providers.status","providerId":"codex"}),
            &["providers", "status", "-p", "codex"],
        ),
        (
            json!({"method":"models.list","providerId":"opencode"}),
            &["models", "list", "-p", "opencode"],
        ),
        (json!({"method":"mcp.list"}), &["mcp", "list"]),
        (json!({"method":"sessions.list"}), &["sessions", "list"]),
    ] {
        assert_eq!(invoke(&client, request).await, cli(cli_args));
    }

    let mut quota = invoke(&client, json!({"method":"quota.show","providerId":"codex"})).await;
    let mut cli_quota = cli(&["quota", "show", "-p", "codex"]);
    quota.as_object_mut().unwrap().remove("checkedAt");
    cli_quota.as_object_mut().unwrap().remove("checkedAt");
    assert_eq!(quota, cli_quota);
    assert_eq!(quota["available"], true);

    let confirmation = invoke(
        &client,
        json!({"method":"providers.login","providerId":"codex"}),
    )
    .await;
    assert_eq!(confirmation["code"], "confirmation_required");
    assert_eq!(
        invoke(
            &client,
            json!({"method":"providers.login","providerId":"codex","yes":true})
        )
        .await,
        cli(&["providers", "login", "-p", "codex", "--yes"]),
    );

    let install = invoke(
        &client,
        json!({
            "method":"mcp.install","targetId":"codex",
            "config":{"mcpServers":{"fixture":{"url":"http://127.0.0.1:4100/mcp"}}},
        }),
    )
    .await;
    assert_eq!(install["installed"], json!(["fixture"]));
    let status = json!({"method":"mcp.status","targetId":"codex","name":"fixture"});
    assert_eq!(
        invoke(&client, status.clone()).await,
        cli(&["mcp", "status", "-t", "codex", "-n", "fixture"])
    );
    assert_eq!(invoke(&client, status.clone()).await["configured"], true);
    assert_eq!(
        invoke(
            &client,
            json!({
                "method":"mcp.remove","targetId":"codex","name":"fixture",
            })
        )
        .await["removed"],
        true
    );
    assert_eq!(invoke(&client, status).await["configured"], false);

    let turn = client.chat(json!({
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
                "method":"sessions.history","sessionId":session,"limit":1,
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
                "method":"sessions.delete","sessionId":session,
            })
        )
        .await["code"],
        "confirmation_required"
    );
    assert_eq!(
        invoke(
            &client,
            json!({
                "method":"sessions.delete","sessionId":session,"yes":true,
            })
        )
        .await,
        json!({"sessionId":session,"deleted":true})
    );

    let codex = bin.join("codex");
    install_fixture(&fixtures().join("chat-steering/provider-cli"), &codex);
    let turn = client.chat(json!({
        "providerId":"codex","model":"fixture","prompt":"Wait for steering","effort":"default","steerable":true,
    }));
    let start = event(&turn, "started").await;
    assert_eq!(invoke(&client, json!({
        "method":"chat.steer","sessionId":start["sessionId"],"turnId":start["turnId"],"prompt":"Say cedar",
    })).await["accepted"], true);
    assert_eq!(event(&turn, "completed").await["answer"], "cedar");

    install_fixture(&fixtures().join("chat-input/provider-cli"), &codex);
    env::set_var("AGKIT_TEST_QUESTIONS", "one");
    let turn = client.chat(json!({
        "providerId":"codex","model":"fixture","prompt":"Ask a question","effort":"default","interactive":true,
    }));
    let question = event(&turn, "input_required").await;
    assert_eq!(invoke(&client, json!({
        "method":"chat.answer","requestId":question["requestId"],"answers":{"tree":["Cedar"]},
    })).await["submitted"], true);
    assert_eq!(
        event(&turn, "completed").await["sessionId"],
        question["sessionId"]
    );
    assert!(turn.read_event().await.is_none());

    for request in [
        json!({"method":"sessions.list","limit":0}),
        json!({"method":"providers.status","providerId":"antigravity"}),
        json!({"method":"providers.list","unknown":true}),
        json!("{\"method\":\"providers.list\"}"),
        json!([]),
    ] {
        let failed = invoke(&client, request).await;
        assert_eq!(failed["type"], "failed");
        assert_eq!(failed["code"], "invalid_request");
    }
    let invalid = client.chat(json!({}));
    assert_eq!(event(&invalid, "failed").await["code"], "invalid_request");
    assert!(invalid.read_event().await.is_none());
    assert_eq!(
        invoke(&client, json!({"method":"version"})).await["version"],
        env!("CARGO_PKG_VERSION")
    );
    assert_eq!(
        invoke(&client, json!({"method":"help"})).await["stream"],
        "chat"
    );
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
    serde_json::from_slice(&result.stdout).unwrap()
}

async fn invoke(client: &ManagedClient, request: Value) -> Value {
    tokio::time::timeout(Duration::from_secs(8), client.request(request))
        .await
        .expect("SDK request timed out")
}

async fn event(turn: &ChatTurn, expected: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let event = turn.read_event().await.expect("Expected JSON event");
            if event["type"] == expected {
                return event;
            }
            assert_ne!(event["type"], "failed", "{event}");
            assert_ne!(event["type"], "completed", "{event}");
        }
    })
    .await
    .unwrap_or_else(|_| panic!("Timed out waiting for {expected}"))
}
