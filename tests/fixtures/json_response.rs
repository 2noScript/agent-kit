use serde_json::Value;

pub fn response_data(mut response: Value) -> Value {
    assert_eq!(response.as_object().unwrap().len(), 4, "{response}");
    let code = match response["status"].as_str() {
        Some("success") => "ok",
        Some("running") => "in_progress",
        Some("failed") => {
            assert!(response["code"].is_string(), "{response}");
            assert!(response["message"].is_string(), "{response}");
            assert_eq!(response.get("data"), Some(&Value::Null), "{response}");
            return response;
        }
        _ => panic!("Invalid response status: {response}"),
    };
    assert_eq!(response["code"], code, "{response}");
    assert_eq!(response.get("message"), Some(&Value::Null), "{response}");
    assert!(response["data"].is_object(), "{response}");
    response["data"].take()
}
