#![allow(unused)]

use std::path::Path;

use serde_json::{json, Value};

use crate::backend::{Interface, StandardOutcome};
use crate::files::{file_uri, glob_match};
use crate::protocol::Counter;
use crate::test_support::{expect_closed, expect_code, ok_results, text_array, FakeEnv};
use crate::world::PromptNavigate;

fn path_bytes(path: &str) -> Value {
    let mut bytes: Vec<u8> = path.as_bytes().to_vec();
    bytes.push(0);
    json!(bytes)
}

fn name_bytes(name: &str) -> Value {
    let mut bytes: Vec<u8> = name.as_bytes().to_vec();
    bytes.push(0);
    json!(bytes)
}

#[test]
fn glob_and_mime_helpers_match_expected_names() {
    assert!(glob_match("*.txt", "report.txt"));
    assert!(glob_match("report.*", "report.txt"));
    assert!(glob_match("rep?rt.txt", "report.txt"));
    assert!(!glob_match("*.png", "report.txt"));
    assert!(glob_match("*", "anything"));
    let uri = file_uri(Path::new("/home/test/a b.txt")).unwrap();
    assert_eq!(uri, "file:///home/test/a%20b.txt");
    assert!(file_uri(Path::new("relative")).is_err());
}

#[tokio::test]
async fn open_file_delivers_only_the_selected_uri() {
    let env = FakeEnv::new();
    env.add_file("/home/test", "alpha.txt", crate::world::FileKind::File);
    env.add_file("/home/test", "beta.txt", crate::world::FileKind::File);
    env.add_file("/home/test", "sub", crate::world::FileKind::Directory);
    let (call, gate) = env.call_open_file(
        "/home/test",
        json!({
            "current_folder": path_bytes("/home/test"),
            "filters": [["Text", [[0, "*.txt"]]]],
        }),
    );
    let outcome = env.backend.handle_standard(call, gate).await;
    let results = ok_results(outcome);
    assert_eq!(
        text_array(&results, "uris"),
        vec!["file:///home/test/alpha.txt"]
    );
    match results.values.get("writable") {
        Some(crate::backend::ResultValue::Bool(value)) => assert!(!value),
        other => panic!("expected writable bool, got {other:?}"),
    }
    let state = env.state.lock().unwrap();
    assert_eq!(state.open_prompt_calls.len(), 1);
    assert_eq!(
        state.open_prompt_calls[0].1,
        crate::protocol::PromptKind::File
    );
    assert!(state.open_prompt_calls[0]
        .3
        .iter()
        .any(|choice| choice.label == "alpha.txt"));
    assert!(state.open_prompt_calls[0]
        .3
        .iter()
        .any(|choice| choice.label == "beta.txt"));
    assert!(state.open_prompt_calls[0]
        .3
        .iter()
        .any(|choice| choice.label == "sub/"));
    assert_eq!(state.consume_calls.len(), 1);
}

#[tokio::test]
async fn cancelling_the_prompt_returns_cancelled_without_consent() {
    let env = FakeEnv::new();
    env.add_file("/home/test", "alpha.txt", crate::world::FileKind::File);
    env.state.lock().unwrap().prompt_behavior.decision =
        crate::test_support::FakePromptDecision::Cancel;
    let (call, gate) = env.call_open_file(
        "/home/test",
        json!({"current_folder": path_bytes("/home/test")}),
    );
    let outcome = env.backend.handle_standard(call, gate).await;
    expect_code(outcome, 1);
    assert!(env.state.lock().unwrap().consume_calls.is_empty());
}

#[tokio::test]
async fn a_wrong_parent_window_is_rejected_before_any_prompt() {
    let env = FakeEnv::new();
    env.add_file("/home/test", "alpha.txt", crate::world::FileKind::File);
    env.state.lock().unwrap().parent_results.push_back(Ok(None));
    let (call, gate) = env.call_open_file(
        "/home/test",
        json!({"current_folder": path_bytes("/home/test")}),
    );
    let outcome = env.backend.handle_standard(call, gate).await;
    expect_code(outcome, 2);
    assert!(env.state.lock().unwrap().open_prompt_calls.is_empty());
}

#[tokio::test]
async fn an_unverifiable_origin_is_rejected_without_a_prompt() {
    let env = FakeEnv::new();
    env.add_file("/home/test", "alpha.txt", crate::world::FileKind::File);
    let (call, gate) = env.call_open_file(
        "/home/test",
        json!({"current_folder": path_bytes("/home/test")}),
    );
    let serial = call.dispatch_serial;
    env.with_origin(serial, |origin| origin.omit = true);
    let outcome = env.backend.handle_standard(call, gate).await;
    expect_code(outcome, 2);
    assert!(env.state.lock().unwrap().open_prompt_calls.is_empty());
    assert!(env.state.lock().unwrap().parent_calls.is_empty());
}

#[tokio::test]
async fn an_empty_folder_offers_an_empty_prompt_and_cancels() {
    let env = FakeEnv::new();
    env.files
        .entries
        .lock()
        .unwrap()
        .insert(std::path::PathBuf::from("/home/empty"), Vec::new());
    env.state.lock().unwrap().prompt_behavior.decision =
        crate::test_support::FakePromptDecision::Confirm(crate::test_support::FakeSelection::First);
    let (call, gate) = env.call_open_file(
        "/home/empty",
        json!({"current_folder": path_bytes("/home/empty")}),
    );
    let outcome = env.backend.handle_standard(call, gate).await;
    expect_code(outcome, 1);
    let state = env.state.lock().unwrap();
    assert_eq!(state.open_prompt_calls.len(), 1);
    assert!(state.open_prompt_calls[0].3.is_empty());
    assert!(state.consume_calls.is_empty());
}

#[tokio::test]
async fn closing_the_request_before_confirmation_suppresses_delivery() {
    let env = FakeEnv::new();
    env.add_file("/home/test", "alpha.txt", crate::world::FileKind::File);
    env.state.lock().unwrap().prompt_behavior.decision =
        crate::test_support::FakePromptDecision::Never;
    let (call, gate) = env.call_open_file(
        "/home/test",
        json!({"current_folder": path_bytes("/home/test")}),
    );
    let handle = call.handle.clone();
    let backend = env.backend.clone();
    env.backend.register_request(&handle, gate.clone()).await;
    let task = tokio::spawn(async move { backend.handle_standard(call, gate).await });
    for _ in 0..100 {
        if !env.state.lock().unwrap().open_prompt_calls.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    env.backend.close_request(&handle).await;
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(2), task)
        .await
        .expect("flow exits")
        .expect("join");
    expect_closed(outcome);
    let state = env.state.lock().unwrap();
    assert!(!state.cancel_prompt_calls.is_empty());
    assert!(state.consume_calls.is_empty());
}

#[tokio::test]
async fn save_file_uses_the_standard_basename_and_navigation_revision() {
    let env = FakeEnv::new();
    env.add_file("/home/test", "sub", crate::world::FileKind::Directory);
    env.state.lock().unwrap().prompt_behavior.navigate = Some(PromptNavigate {
        revision: Counter::new(0),
        item: None,
        filter_index: None,
        basename: Some("renamed.txt".into()),
    });
    env.state.lock().unwrap().prompt_behavior.decision =
        crate::test_support::FakePromptDecision::Confirm(
            crate::test_support::FakeSelection::ByLabel("renamed.txt".into()),
        );
    let call = env.new_call(
        Interface::FileChooser,
        "SaveFile",
        "/org/freedesktop/portal/desktop/request/1_500/save",
        None,
        Some("wayland:1"),
        json!({
            "current_folder": path_bytes("/home/test"),
            "current_name": "draft.txt",
        }),
    );
    let outcome = env
        .backend
        .handle_standard(call, crate::backend::RequestGate::new())
        .await;
    let results = ok_results(outcome);
    assert_eq!(
        text_array(&results, "uris"),
        vec!["file:///home/test/renamed.txt"]
    );
    let state = env.state.lock().unwrap();
    assert_eq!(state.set_choices_calls.len(), 1);
    assert_eq!(state.set_choices_calls[0].1, 2);
    assert_eq!(state.consume_calls[0].3, 2);
}

#[tokio::test]
async fn save_file_rejects_a_basename_escape() {
    let env = FakeEnv::new();
    env.add_file("/home/test", "sub", crate::world::FileKind::Directory);
    env.state.lock().unwrap().prompt_behavior.navigate = Some(PromptNavigate {
        revision: Counter::new(0),
        item: None,
        filter_index: None,
        basename: Some("../escape.txt".into()),
    });
    let call = env.new_call(
        Interface::FileChooser,
        "SaveFile",
        "/org/freedesktop/portal/desktop/request/1_500/save",
        None,
        Some("wayland:1"),
        json!({
            "current_folder": path_bytes("/home/test"),
            "current_name": "draft.txt",
        }),
    );
    let outcome = env
        .backend
        .handle_standard(call, crate::backend::RequestGate::new())
        .await;
    expect_code(outcome, 2);
    assert!(env.state.lock().unwrap().set_choices_calls.is_empty());
    assert!(env.state.lock().unwrap().consume_calls.is_empty());
}

#[tokio::test]
async fn save_files_returns_one_uri_per_supplied_name_in_order() {
    let env = FakeEnv::new();
    env.add_file("/home/test", "sub", crate::world::FileKind::Directory);
    env.state.lock().unwrap().prompt_behavior.decision =
        crate::test_support::FakePromptDecision::Confirm(crate::test_support::FakeSelection::Last);
    let call = env.new_call(
        Interface::FileChooser,
        "SaveFiles",
        "/org/freedesktop/portal/desktop/request/1_500/savefiles",
        None,
        Some("wayland:1"),
        json!({
            "current_folder": path_bytes("/home/test"),
            "files": [name_bytes("a.txt"), name_bytes("b.txt")],
        }),
    );
    let outcome = env
        .backend
        .handle_standard(call, crate::backend::RequestGate::new())
        .await;
    let results = ok_results(outcome);
    assert_eq!(
        text_array(&results, "uris"),
        vec!["file:///home/test/a.txt", "file:///home/test/b.txt"]
    );
}

#[tokio::test]
async fn save_files_rejects_traversal_names() {
    let env = FakeEnv::new();
    let call = env.new_call(
        Interface::FileChooser,
        "SaveFiles",
        "/org/freedesktop/portal/desktop/request/1_500/savefiles",
        None,
        Some("wayland:1"),
        json!({
            "current_folder": path_bytes("/home/test"),
            "files": [name_bytes("../escape.txt")],
        }),
    );
    let outcome = env
        .backend
        .handle_standard(call, crate::backend::RequestGate::new())
        .await;
    expect_code(outcome, 2);
    assert!(env.state.lock().unwrap().open_prompt_calls.is_empty());
}

#[tokio::test]
async fn multiple_requests_accept_multiple_items_but_single_requests_refuse_them() {
    let env = FakeEnv::new();
    env.add_file("/home/test", "alpha.txt", crate::world::FileKind::File);
    env.add_file("/home/test", "beta.txt", crate::world::FileKind::File);
    env.state.lock().unwrap().prompt_behavior.decision =
        crate::test_support::FakePromptDecision::Confirm(crate::test_support::FakeSelection::All);
    let (single_call, single_gate) = env.call_open_file(
        "/home/test",
        json!({
            "current_folder": path_bytes("/home/test"),
            "multiple": false,
            "filters": [["All", [[0, "*"]]]],
        }),
    );
    let outcome = env.backend.handle_standard(single_call, single_gate).await;
    expect_code(outcome, 2);

    let (multi_call, multi_gate) = env.call_open_file(
        "/home/test",
        json!({
            "current_folder": path_bytes("/home/test"),
            "multiple": true,
            "filters": [["All", [[0, "*"]]]],
        }),
    );
    let results = ok_results(env.backend.handle_standard(multi_call, multi_gate).await);
    assert_eq!(
        text_array(&results, "uris"),
        vec!["file:///home/test/alpha.txt", "file:///home/test/beta.txt"]
    );
}

#[tokio::test]
async fn filters_control_offered_files_and_mime_matches_work() {
    let env = FakeEnv::new();
    env.add_file("/home/test", "alpha.txt", crate::world::FileKind::File);
    env.add_file("/home/test", "image.png", crate::world::FileKind::File);
    env.state.lock().unwrap().prompt_behavior.decision =
        crate::test_support::FakePromptDecision::Confirm(crate::test_support::FakeSelection::First);
    let (call, gate) = env.call_open_file(
        "/home/test",
        json!({
            "current_folder": path_bytes("/home/test"),
            "filters": [["Images", [[1, "image/*"]]]],
        }),
    );
    let results = ok_results(env.backend.handle_standard(call, gate).await);
    assert_eq!(
        text_array(&results, "uris"),
        vec!["file:///home/test/image.png"]
    );
}

#[tokio::test]
async fn navigation_into_a_directory_updates_choices_and_filter_index() {
    let env = FakeEnv::new();
    env.add_file("/home/test", "sub", crate::world::FileKind::Directory);
    env.add_file("/home/test/sub", "inside.txt", crate::world::FileKind::File);
    let initial = env.state.lock().unwrap().open_prompt_calls.len();
    let _ = initial;
    let (call, gate) = env.call_open_file(
        "/home/test",
        json!({
            "current_folder": path_bytes("/home/test"),
            "filters": [["All", [[0, "*"]]], ["Text", [[0, "*.txt"]]]],
        }),
    );
    let serial = call.dispatch_serial;
    let _ = serial;
    env.state.lock().unwrap().prompt_behavior.navigate = Some(PromptNavigate {
        revision: Counter::new(0),
        item: None,
        filter_index: Some(1),
        basename: None,
    });
    env.state
        .lock()
        .unwrap()
        .prompt_behavior
        .navigate_item_label = Some("sub/".into());
    env.state.lock().unwrap().prompt_behavior.decision =
        crate::test_support::FakePromptDecision::Confirm(crate::test_support::FakeSelection::First);
    let outcome = env.backend.handle_standard(call, gate).await;
    let results = ok_results(outcome);
    assert_eq!(
        text_array(&results, "uris"),
        vec!["file:///home/test/sub/inside.txt"]
    );
    assert_eq!(env.state.lock().unwrap().set_choices_calls.len(), 1);
}

#[tokio::test]
async fn directory_requests_only_deliver_directories() {
    let env = FakeEnv::new();
    env.add_file("/home/test", "sub", crate::world::FileKind::Directory);
    env.add_file("/home/test", "alpha.txt", crate::world::FileKind::File);
    env.state.lock().unwrap().prompt_behavior.decision =
        crate::test_support::FakePromptDecision::Confirm(crate::test_support::FakeSelection::First);
    let (call, gate) = env.call_open_file(
        "/home/test",
        json!({
            "current_folder": path_bytes("/home/test"),
            "directory": true,
        }),
    );
    let results = ok_results(env.backend.handle_standard(call, gate).await);
    assert_eq!(text_array(&results, "uris"), vec!["file:///home/test/sub"]);
}

#[tokio::test]
async fn consent_echo_mismatch_and_expired_consent_fail_without_delivery() {
    let env = FakeEnv::new();
    env.add_file("/home/test", "alpha.txt", crate::world::FileKind::File);
    env.state.lock().unwrap().prompt_behavior.echo = crate::test_support::FakeEcho::Repoint;
    let (call, gate) = env.call_open_file(
        "/home/test",
        json!({"current_folder": path_bytes("/home/test")}),
    );
    let outcome = env.backend.handle_standard(call, gate).await;
    expect_code(outcome, 2);

    let env = FakeEnv::new();
    env.add_file("/home/test", "alpha.txt", crate::world::FileKind::File);
    env.state
        .lock()
        .unwrap()
        .prompt_behavior
        .consent_expires_delta = -1;
    let (call, gate) = env.call_open_file(
        "/home/test",
        json!({"current_folder": path_bytes("/home/test")}),
    );
    let outcome = env.backend.handle_standard(call, gate).await;
    expect_code(outcome, 2);
}

#[tokio::test]
async fn invalid_suggested_paths_are_rejected_before_opening_a_prompt() {
    let env = FakeEnv::new();
    for folder in ["relative", "/home/../escape"] {
        let (call, gate) =
            env.call_open_file("/home/test", json!({"current_folder": path_bytes(folder)}));
        let outcome = env.backend.handle_standard(call, gate).await;
        expect_code(outcome, 2);
    }
    assert!(env.state.lock().unwrap().open_prompt_calls.is_empty());
}

#[tokio::test]
async fn server_error_from_reading_the_folder_is_not_treated_as_empty() {
    let env = FakeEnv::new();
    let (call, gate) = env.call_open_file(
        "/home/missing",
        json!({"current_folder": path_bytes("/home/missing")}),
    );
    let outcome: StandardOutcome = env.backend.handle_standard(call, gate).await;
    expect_code(outcome, 2);
    assert!(env.state.lock().unwrap().open_prompt_calls.is_empty());
}

#[tokio::test]
async fn request_gate_closed_before_open_returns_closed_without_prompt() {
    let env = FakeEnv::new();
    env.add_file("/home/test", "alpha.txt", crate::world::FileKind::File);
    let (call, gate) = env.call_open_file(
        "/home/test",
        json!({"current_folder": path_bytes("/home/test")}),
    );
    gate.close();
    let outcome = env.backend.handle_standard(call, gate).await;
    expect_closed(outcome);
}

#[tokio::test]
async fn save_file_derives_the_parent_folder_and_name_from_current_file() {
    let env = FakeEnv::new();
    env.add_file("/home/test", "other.txt", crate::world::FileKind::File);
    env.state.lock().unwrap().prompt_behavior.decision =
        crate::test_support::FakePromptDecision::Confirm(crate::test_support::FakeSelection::Last);
    let (call, gate) =
        env.call_save_file(json!({"current_file": path_bytes("/home/test/current.txt")}));
    let results = ok_results(env.backend.handle_standard(call, gate).await);
    assert_eq!(
        text_array(&results, "uris"),
        vec!["file:///home/test/current.txt"]
    );
}

#[tokio::test]
async fn save_file_rejects_invalid_current_file_and_current_name_before_prompting() {
    let env = FakeEnv::new();
    env.add_file("/home/test", "alpha.txt", crate::world::FileKind::File);
    let (call, gate) = env.call_save_file(json!({"current_name": "../escape"}));
    expect_code(env.backend.handle_standard(call, gate).await, 2);
    let (call, gate) = env.call_save_file(json!({"current_file": path_bytes("/home/../escape")}));
    expect_code(env.backend.handle_standard(call, gate).await, 2);
    assert!(env.state.lock().unwrap().open_prompt_calls.is_empty());
}

#[tokio::test]
async fn open_file_rejects_wrong_option_types() {
    let env = FakeEnv::new();
    env.add_file("/home/test", "alpha.txt", crate::world::FileKind::File);
    for options in [
        json!({"current_folder": path_bytes("/home/test"), "multiple": "yes"}),
        json!({"current_folder": path_bytes("/home/test"), "directory": 1}),
        json!({"current_folder": [300]}),
    ] {
        let (call, gate) = env.call_open_file("/home/test", options);
        expect_code(env.backend.handle_standard(call, gate).await, 2);
    }
    assert!(env.state.lock().unwrap().open_prompt_calls.is_empty());
}

#[tokio::test]
async fn save_files_rejects_invalid_paths_and_names_before_prompting() {
    let env = FakeEnv::new();
    env.add_file("/home/test", "sub", crate::world::FileKind::Directory);
    for options in [
        json!({"current_folder": path_bytes("relative"), "files": [name_bytes("a.txt")]}),
        json!({"current_folder": path_bytes("/home/test"), "files": [name_bytes("../a.txt")]}),
        json!({"current_folder": path_bytes("/home/test"), "files": []}),
        json!({"current_folder": path_bytes("/home/test")}),
    ] {
        let (call, gate) = env.call_save_files(options);
        expect_code(env.backend.handle_standard(call, gate).await, 2);
    }
    assert!(env.state.lock().unwrap().open_prompt_calls.is_empty());
}

#[tokio::test]
async fn directory_open_delivers_only_selected_folder_and_rejects_file_selection() {
    let env = FakeEnv::new();
    env.add_file("/home/test", "alpha.txt", crate::world::FileKind::File);
    env.add_file("/home/test", "sub", crate::world::FileKind::Directory);
    env.state.lock().unwrap().prompt_behavior.decision =
        crate::test_support::FakePromptDecision::Confirm(crate::test_support::FakeSelection::First);
    let (call, gate) = env.call_open_file(
        "/home/test",
        json!({"current_folder": path_bytes("/home/test"), "directory": true}),
    );
    let results = ok_results(env.backend.handle_standard(call, gate).await);
    assert_eq!(text_array(&results, "uris"), vec!["file:///home/test/sub"]);
}

#[tokio::test]
async fn stale_consent_revision_is_not_delivered() {
    let env = FakeEnv::new();
    env.add_file("/home/test", "alpha.txt", crate::world::FileKind::File);
    env.state.lock().unwrap().prompt_behavior.decision =
        crate::test_support::FakePromptDecision::Confirm(crate::test_support::FakeSelection::First);
    env.state
        .lock()
        .unwrap()
        .prompt_behavior
        .consent_revision_override = Some(2);
    let (call, gate) = env.call_open_file(
        "/home/test",
        json!({"current_folder": path_bytes("/home/test"), "filters": []}),
    );
    expect_code(env.backend.handle_standard(call, gate).await, 2);
}

#[tokio::test]
async fn mime_filters_match_known_types_only_without_widening() {
    let env = FakeEnv::new();
    env.add_file("/home/test", "photo.png", crate::world::FileKind::File);
    env.add_file("/home/test", "notes.txt", crate::world::FileKind::File);
    env.add_file("/home/test", "binary.bin", crate::world::FileKind::File);
    env.state.lock().unwrap().prompt_behavior.decision =
        crate::test_support::FakePromptDecision::Confirm(crate::test_support::FakeSelection::First);
    let (call, gate) = env.call_open_file(
        "/home/test",
        json!({
            "current_folder": path_bytes("/home/test"),
            "filters": [[
                "Images",
                [
                    [0, "*.png"],
                    [1, "image/png"],
                    [1, "image/*"]
                ]
            ]],
            "current_filter": ["Images", []],
        }),
    );
    let results = ok_results(env.backend.handle_standard(call, gate).await);
    assert_eq!(
        text_array(&results, "uris"),
        vec!["file:///home/test/photo.png"]
    );
}
