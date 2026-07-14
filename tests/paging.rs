use session_reconciler::{
    paging::{PageFilters, PageOperation, PageRegistry, PageRows, PagingError, MAX_SNAPSHOT_BYTES},
    rpc::{IntentStatus, RpcOperation, RpcRequest, SessionRow, DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT},
};

fn row(id: &str, title: &str) -> SessionRow {
    SessionRow {
        session_id: id.into(),
        project: "/project".into(),
        cwd: "/project".into(),
        title: title.into(),
        branch: None,
        cost: 0.0,
        status: IntentStatus::Open,
        priority: 0,
        profile: "personal".into(),
        created_at_unix_ms: 1,
        updated_at_unix_ms: 1,
        effective_state: None,
        workspace: None,
    }
}

#[test]
fn registry_keeps_a_typed_immutable_snapshot_and_rejects_filter_or_operation_mismatches() {
    let mut registry = PageRegistry::default();
    let cursor = registry
        .insert(
            PageOperation::List,
            PageFilters::List {
                project: Some("/project".into()),
            },
            PageRows::SessionRows(vec![row("ses-1", "before"), row("ses-2", "stable")]),
            0,
        )
        .unwrap();

    let snapshot = registry
        .resolve(
            &cursor,
            PageOperation::List,
            &PageFilters::List {
                project: Some("/project".into()),
            },
            1,
        )
        .unwrap();
    assert_eq!(snapshot.total(), 2);
    assert_eq!(snapshot.row_value(0).unwrap()["title"], "before");

    let filter_error = registry
        .resolve(
            &cursor,
            PageOperation::List,
            &PageFilters::List {
                project: Some("/other".into()),
            },
            2,
        )
        .unwrap_err();
    assert_eq!(filter_error, PagingError::InvalidCursor);

    let operation_error = registry
        .resolve(
            &cursor,
            PageOperation::MatchPrefix,
            &PageFilters::MatchPrefix {
                prefix: "ses".into(),
            },
            2,
        )
        .unwrap_err();
    assert_eq!(operation_error, PagingError::InvalidCursor);
}

#[test]
fn registry_expires_idle_snapshots_and_evicts_the_oldest_at_capacity() {
    let mut registry = PageRegistry::default();
    let filters = PageFilters::ActiveKittyTargets;
    let rows = PageRows::ActiveKittyTargets(vec![]);
    let first = registry
        .insert(
            PageOperation::ActiveKittyTargets,
            filters.clone(),
            rows.clone(),
            0,
        )
        .unwrap();
    for second in 1..=3 {
        registry
            .insert(
                PageOperation::ActiveKittyTargets,
                filters.clone(),
                rows.clone(),
                second,
            )
            .unwrap();
    }
    registry
        .insert(
            PageOperation::ActiveKittyTargets,
            filters.clone(),
            rows.clone(),
            4,
        )
        .unwrap();

    assert_eq!(
        registry
            .resolve(&first, PageOperation::ActiveKittyTargets, &filters, 5)
            .unwrap_err(),
        PagingError::SnapshotExpired
    );

    let idle = registry
        .insert(PageOperation::ActiveKittyTargets, filters.clone(), rows, 10)
        .unwrap();
    assert_eq!(
        registry
            .resolve(&idle, PageOperation::ActiveKittyTargets, &filters, 70)
            .unwrap_err(),
        PagingError::SnapshotExpired
    );
}

#[test]
fn page_request_dtos_default_and_bound_limits_for_every_collection_operation() {
    let list: RpcRequest = serde_json::from_value(serde_json::json!({
        "v": 1,
        "kind": "request",
        "request_id": "550e8400-e29b-41d4-a716-446655440000",
        "op": "list_page",
        "args": {"project": null, "cursor": null}
    }))
    .unwrap();
    assert!(list.validate().is_ok());
    assert!(matches!(
        list.operation,
        RpcOperation::ListPage { limit: None, .. }
    ));

    for (operation, args) in [
        (
            "match_prefix_page",
            serde_json::json!({"prefix": "ses", "cursor": null, "limit": MAX_PAGE_LIMIT}),
        ),
        (
            "list_priority_page",
            serde_json::json!({"project": null, "cwd": null, "cursor": null, "limit": MAX_PAGE_LIMIT}),
        ),
        (
            "restore_candidates_page",
            serde_json::json!({"cursor": null, "limit": MAX_PAGE_LIMIT}),
        ),
        (
            "active_kitty_targets_page",
            serde_json::json!({"cursor": null, "limit": MAX_PAGE_LIMIT}),
        ),
    ] {
        let request: RpcRequest = serde_json::from_value(serde_json::json!({
            "v": 1,
            "kind": "request",
            "request_id": "550e8400-e29b-41d4-a716-446655440000",
            "op": operation,
            "args": args,
        }))
        .unwrap();
        assert!(request.validate().is_ok(), "{operation}");
    }

    assert_eq!(DEFAULT_PAGE_LIMIT, 100);
    assert_eq!(MAX_PAGE_LIMIT, 250);
    let oversized: RpcRequest = serde_json::from_value(serde_json::json!({
        "v": 1,
        "kind": "request",
        "request_id": "550e8400-e29b-41d4-a716-446655440000",
        "op": "list_page",
        "args": {"project": null, "cursor": null, "limit": MAX_PAGE_LIMIT + 1}
    }))
    .unwrap();
    assert!(oversized.validate().is_err());
}

#[test]
fn registry_enforces_absolute_lifetime_and_snapshot_memory_budget() {
    let mut registry = PageRegistry::default();
    let filters = PageFilters::List { project: None };
    let cursor = registry
        .insert(
            PageOperation::List,
            filters.clone(),
            PageRows::SessionRows(vec![row("ses-lived", "stable")]),
            0,
        )
        .unwrap();
    registry
        .resolve(&cursor, PageOperation::List, &filters, 59)
        .unwrap();
    assert_eq!(
        registry
            .resolve(&cursor, PageOperation::List, &filters, 300)
            .unwrap_err(),
        PagingError::SnapshotExpired
    );

    let oversized = row("ses-big", &"x".repeat(MAX_SNAPSHOT_BYTES));
    assert_eq!(
        registry
            .insert(
                PageOperation::List,
                filters,
                PageRows::SessionRows(vec![oversized]),
                301,
            )
            .unwrap_err(),
        PagingError::ResourceExhausted
    );
}
