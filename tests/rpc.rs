use session_reconciler::rpc::{RpcReply, RpcRequest};

#[test]
fn rpc_request_decodes_every_consumer_operation_with_its_exact_args() {
    let cases = [
        ("list", serde_json::json!({"project": null})),
        ("match_prefix", serde_json::json!({"prefix": "ses"})),
        ("session_detail", serde_json::json!({"session_id": "ses-1"})),
        (
            "set_status",
            serde_json::json!({"session_id": "ses-1", "status": "reopen"}),
        ),
        (
            "set_status",
            serde_json::json!({"session_id": "ses-1", "status": "closed"}),
        ),
        (
            "set_status",
            serde_json::json!({"session_id": "ses-1", "status": "stash"}),
        ),
        (
            "list_priority",
            serde_json::json!({"project": null, "cwd": null}),
        ),
        (
            "set_priority",
            serde_json::json!({"session_id": "ses-1", "priority": 2}),
        ),
        (
            "swap_priority",
            serde_json::json!({"first":{"session_id":"ses-1","expected_priority":2},"second":{"session_id":"ses-2","expected_priority":1}}),
        ),
        (
            "prepare_launch",
            serde_json::json!({"session_id": "ses-1", "cwd": "/project"}),
        ),
        ("continue_for_cwd", serde_json::json!({"cwd": "/project"})),
        ("restore_candidates", serde_json::json!({})),
        ("jump_candidate", serde_json::json!({"focused_mark": null})),
        ("active_kitty_targets", serde_json::json!({})),
        ("status", serde_json::json!({})),
    ];

    for (op, args) in cases {
        let request: RpcRequest = serde_json::from_value(serde_json::json!({
            "v": 1,
            "kind": "request",
            "request_id": "550e8400-e29b-41d4-a716-446655440000",
            "op": op,
            "args": args,
        }))
        .unwrap();
        request.validate().unwrap();
        assert_eq!(serde_json::to_value(request).unwrap()["op"], op);
    }

    let reply = RpcReply::rejected("request-id", "CONFLICT", "expected priority changed");
    assert_eq!(
        serde_json::to_value(reply).unwrap(),
        serde_json::json!({"v":1,"kind":"reply","request_id":"request-id","ok":false,"data":{},"error":{"code":"CONFLICT","message":"expected priority changed"}})
    );
}

#[test]
fn rpc_request_rejects_unknown_envelope_fields_and_malformed_operation_args() {
    let request = |op, args| {
        serde_json::json!({
            "v": 1,
            "kind": "request",
            "request_id": "550e8400-e29b-41d4-a716-446655440000",
            "op": op,
            "args": args,
        })
    };
    let cases = [
        (
            "unknown top-level field",
            serde_json::json!({"v":1,"kind":"request","request_id":"550e8400-e29b-41d4-a716-446655440000","op":"status","args":{},"unexpected":true}),
        ),
        (
            "unknown variant arg",
            request(
                "list",
                serde_json::json!({"project": null, "unexpected": true}),
            ),
        ),
        (
            "invalid status enum",
            request(
                "set_status",
                serde_json::json!({"session_id": "ses-1", "status": "invalid"}),
            ),
        ),
        (
            "missing required variant arg",
            request("match_prefix", serde_json::json!({})),
        ),
    ];

    for (name, malformed) in cases {
        assert!(
            serde_json::from_value::<RpcRequest>(malformed).is_err(),
            "{name}"
        );
    }
}
