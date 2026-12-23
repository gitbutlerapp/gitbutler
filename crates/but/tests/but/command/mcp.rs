use crate::utils::Sandbox;

#[test]
fn serve_answers_a_request_before_initialize_and_stays_connected() {
    let env = Sandbox::empty();
    let output = env
        .but("mcp serve")
        .stdin(
            r#"{"jsonrpc":"2.0","id":1,"method":"server/discover","params":{}}
{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1.0"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
"#,
        )
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "the server stops cleanly once the client disconnects: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let responses: Vec<serde_json::Value> = serde_json::Deserializer::from_slice(&output.stdout)
        .into_iter()
        .collect::<Result<_, _>>()
        .expect("each response is valid JSON");
    assert_eq!(responses.len(), 2, "both requests are answered");
    assert_eq!(responses[0]["id"], 1);
    assert_eq!(
        responses[0]["error"]["code"], -32601,
        "the client learns that the method isn't supported"
    );
    assert_eq!(responses[1]["id"], 2);
    assert!(
        responses[1]["result"]["serverInfo"].is_object(),
        "the client can still initialize the session"
    );
}
