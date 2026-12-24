use snapbox::str;

use crate::utils::Sandbox;

#[test]
fn clients_can_initialize_after_probing_for_a_newer_protocol() {
    let env = Sandbox::empty();
    env.but("mcp serve")
        .stdin(
            r#"{"jsonrpc":"2.0","id":1,"method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientCapabilities":{}}}}
{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"test","version":"1.0"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
"#,
        )
        .assert()
        .success()
        .stdout_eq(str![[r#"
{"jsonrpc":"2.0","id":1,"error":{"code":-32022,"message":"Unsupported protocol version","data":{"requested":"2026-07-28","supported":["2024-11-05","2025-03-26","2025-06-18","2025-11-25"]}}}
{"jsonrpc":"2.0","id":2,"result":{"protocolVersion":"2025-11-25",[..]}}

"#]]);
}
