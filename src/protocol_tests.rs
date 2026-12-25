use serde_json::json;

use crate::protocol::*;

fn sample_context() -> Context {
    Context {
        login: Ref {
            kind: "login".into(),
            id: Id::new_random(),
            generation: Id::new_random(),
        },
        domain: Ref {
            kind: "domain".into(),
            id: Id::new_random(),
            generation: Id::new_random(),
        },
        seat: Ref {
            kind: "seat".into(),
            id: Id::new_random(),
            generation: Id::new_random(),
        },
        attachment_generation: Id::new_random(),
    }
}

fn sample_effect() -> EffectKey {
    EffectKey {
        request: RequestKey {
            route: Route {
                context: sample_context(),
                bus_instance: Id::new_random(),
                frontend: ":1.42".into(),
                portal_generation: Id::new_random(),
                backend_role_instance: Id::new_random(),
            },
            sender: ":1.500".into(),
            request: "/org/freedesktop/portal/desktop/request/1_500/req".into(),
            session: Some("/org/freedesktop/portal/desktop/session/1_500/ses".into()),
        },
        grant: Id::new_random(),
    }
}

#[test]
fn ids_require_thirty_two_lowercase_hex_characters() {
    let id = Id::new_random();
    assert_eq!(Id::parse(id.as_str()).unwrap(), id);
    assert!(Id::parse("0123456789abcdef0123456789abcdef").is_ok());
    assert!(Id::parse("0123456789ABCDEF0123456789abcdef").is_err());
    assert!(Id::parse("short").is_err());
    assert!(Id::parse("0123456789abcdef0123456789abcdeg").is_err());
}

#[test]
fn counters_reject_leading_zeros_and_revisions_start_at_one() {
    assert_eq!(Counter::parse("0").unwrap().get(), 0);
    assert_eq!(Counter::parse("42").unwrap().get(), 42);
    assert!(Counter::parse("").is_err());
    assert!(Counter::parse("01").is_err());
    assert!(Counter::parse("1a").is_err());
    assert!(Counter::parse("18446744073709551616").is_err());
    assert!(Counter::parse("0").unwrap().non_zero().is_err());
    assert_eq!(Counter::parse("1").unwrap().non_zero().unwrap().get(), 1);
}

#[test]
fn paths_and_labels_follow_the_shared_private_channel_rules() {
    assert!(validate_unix_path("/run/luwe/portal/backend.sock").is_ok());
    assert!(validate_unix_path("relative/path").is_err());
    assert!(validate_unix_path("/run/../secret").is_err());
    assert!(validate_unix_path(&format!("/{}", "a".repeat(108))).is_err());
    assert!(validate_unix_path("/run/with\0nul").is_err());
    assert!(validate_label("Window A").is_ok());
    assert!(validate_label("").is_err());
    assert!(validate_label("bad\nlabel").is_err());
    assert!(validate_label(&"x".repeat(257)).is_err());
    assert!(validate_unique_name(":1.42").is_ok());
    assert!(validate_unique_name("org.example.App").is_err());
    assert!(validate_unique_name(":bad name").is_err());
    assert!(validate_dbus_path("/org/freedesktop/portal/desktop").is_ok());
    assert!(validate_dbus_path("/").is_ok());
    assert!(validate_dbus_path("/bad//path").is_err());
    assert!(validate_dbus_path("/bad/path/").is_err());
    assert!(validate_dbus_path(&format!("/{}", "a".repeat(1024))).is_err());
}

#[test]
fn parent_window_only_accepts_the_standard_empty_wayland_and_x11_forms() {
    assert!(validate_parent_window("").is_ok());
    assert!(validate_parent_window("wayland:42").is_ok());
    assert!(validate_parent_window("x11:1a2b").is_ok());
    assert!(validate_parent_window("wayland:").is_err());
    assert!(validate_parent_window("x11:xyz").is_err());
    assert!(validate_parent_window("gnome:1").is_err());
    assert!(validate_parent_window(&"a".repeat(1025)).is_err());
}

#[test]
fn basename_rejects_paths_dots_and_control_bytes() {
    assert!(validate_basename("report.txt").is_ok());
    assert!(validate_basename("").is_err());
    assert!(validate_basename(".").is_err());
    assert!(validate_basename("..").is_err());
    assert!(validate_basename("a/b").is_err());
    assert!(validate_basename("a\0b").is_err());
    assert!(validate_basename(&"a".repeat(256)).is_err());
}

#[test]
fn context_route_and_request_keys_validate_their_kinds_and_shapes() {
    let mut context = sample_context();
    assert!(context.validate().is_ok());
    context.login.kind = "seat".into();
    assert!(context.validate().is_err());

    let effect = sample_effect();
    assert!(effect.validate().is_ok());
    assert!(effect.request.clone().validate(true).is_ok());

    let mut missing_session = effect.request.clone();
    missing_session.session = None;
    assert!(missing_session.validate(true).is_err());
    assert!(missing_session.validate(false).is_ok());

    let mut bad_frontend = effect.request.route.clone();
    bad_frontend.frontend = "org.example.App".into();
    assert!(bad_frontend.validate().is_err());
    assert!(!bad_frontend.same_binding(&effect.request.route));
}

#[test]
fn availability_is_explicitly_bound_or_unavailable() {
    let endpoint = Endpoint {
        socket_path: "/run/luwe/portal/backend.sock".into(),
        generation: Id::new_random(),
    };
    let bound: Availability<Endpoint> = Availability::Bound {
        value: endpoint.clone(),
    };
    assert_eq!(bound.available(), Some(&endpoint));
    let unavailable: Availability<Endpoint> = Availability::Unavailable {
        reason: Reason::NotReady,
    };
    assert!(unavailable.available().is_none());
    let text = serde_json::to_string(&unavailable).unwrap();
    assert!(text.contains("\"state\":\"unavailable\""));
    let parsed: Availability<Endpoint> = serde_json::from_str(&text).unwrap();
    assert!(parsed.available().is_none());
}

#[test]
fn prompt_choices_are_validated_per_kind() {
    let window = WindowKey {
        window: Ref {
            kind: "window".into(),
            id: Id::new_random(),
            generation: Id::new_random(),
        },
        host_generation: Id::new_random(),
    };
    let file_choice = PromptChoice {
        item: Id::new_random(),
        label: "a.txt".into(),
        window: None,
        device: None,
    };
    assert!(validate_choices(PromptKind::File, std::slice::from_ref(&file_choice)).is_ok());
    let mut bad_file = file_choice.clone();
    bad_file.window = Some(window.clone());
    assert!(validate_choices(PromptKind::File, &[bad_file]).is_err());

    let capture_choice = PromptChoice {
        item: Id::new_random(),
        label: "Window A".into(),
        window: Some(window.clone()),
        device: None,
    };
    assert!(validate_choices(
        PromptKind::Screenshot,
        std::slice::from_ref(&capture_choice)
    )
    .is_ok());
    assert!(validate_choices(PromptKind::Video, std::slice::from_ref(&capture_choice)).is_ok());
    let mut bad_capture = capture_choice.clone();
    bad_capture.device = Some(1);
    assert!(validate_choices(PromptKind::Video, &[bad_capture]).is_err());

    let input_choice = PromptChoice {
        item: Id::new_random(),
        label: "Keyboard".into(),
        window: Some(window.clone()),
        device: Some(1),
    };
    assert!(validate_choices(PromptKind::Input, std::slice::from_ref(&input_choice)).is_ok());
    let mut bad_bit = input_choice.clone();
    bad_bit.device = Some(8);
    assert!(validate_choices(PromptKind::Input, &[bad_bit]).is_err());
    let mut other_window = input_choice.clone();
    other_window.item = Id::new_random();
    other_window.label = "Pointer".into();
    other_window.window = Some(WindowKey {
        window: Ref {
            kind: "window".into(),
            id: Id::new_random(),
            generation: Id::new_random(),
        },
        host_generation: Id::new_random(),
    });
    assert!(validate_choices(PromptKind::Input, &[input_choice.clone(), other_window]).is_err());
    let mut duplicate_item = input_choice.clone();
    duplicate_item.device = Some(2);
    duplicate_item.label = "Pointer".into();
    assert!(validate_choices(PromptKind::Input, &[input_choice.clone(), duplicate_item]).is_err());
    let mut duplicate_label = input_choice;
    duplicate_label.item = Id::new_random();
    assert!(validate_choices(
        PromptKind::Input,
        &[duplicate_label.clone(), duplicate_label]
    )
    .is_err());
}

#[test]
fn envelopes_roundtrip_and_reject_malformed_shapes() {
    let id = Id::new_random();
    let call = Envelope::Call {
        id: id.clone(),
        op: "read_portal_self".into(),
        args: json!({}),
    };
    let parsed = Envelope::parse(&call.to_json().unwrap()).unwrap();
    assert_eq!(parsed, call);

    let reply = Envelope::Reply {
        id: id.clone(),
        result: Some(json!({"ok": true})),
        error: None,
    };
    assert_eq!(Envelope::parse(&reply.to_json().unwrap()).unwrap(), reply);
    let error = Envelope::Reply {
        id: id.clone(),
        result: None,
        error: Some(Reason::NotReady),
    };
    assert_eq!(Envelope::parse(&error.to_json().unwrap()).unwrap(), error);

    let event = Envelope::Event {
        topic: "portal_shares".into(),
        sequence: Counter::new(1),
        record: json!({"rows": []}),
    };
    assert_eq!(Envelope::parse(&event.to_json().unwrap()).unwrap(), event);
    let resync = Envelope::Resync {
        topic: "portal_shares".into(),
        error: Reason::ResyncRequired,
    };
    assert_eq!(Envelope::parse(&resync.to_json().unwrap()).unwrap(), resync);
    assert_eq!(
        Envelope::parse(&Envelope::Heartbeat.to_json().unwrap()).unwrap(),
        Envelope::Heartbeat
    );

    assert!(Envelope::parse("not json").is_err());
    assert!(Envelope::parse(r#"{"type":"unknown"}"#).is_err());
    assert!(Envelope::parse(&format!(
        r#"{{"type":"reply","id":"{}","result":{{}},"error":"not_ready"}}"#,
        id
    ))
    .is_err());
    assert!(Envelope::parse(&format!(r#"{{"type":"reply","id":"{}"}}"#, id)).is_err());
    assert!(Envelope::parse(
        r#"{"type":"call","id":"0123456789abcdef0123456789abcdef","op":"x","args":[]}"#
    )
    .is_err());
    assert!(Envelope::parse(r#"{"type":"heartbeat","extra":true}"#).is_err());
    assert!(Envelope::parse(r#"{"type":"event","topic":"t","sequence":"0","record":{}}"#).is_err());
    assert!(
        Envelope::parse(r#"{"type":"resync","topic":"t","error":"invalid_argument"}"#).is_err()
    );
    assert!(Envelope::parse(&format!(
        r#"{{"type":"reply","id":"{}","error":"bogus"}}"#,
        id
    ))
    .is_err());
}

#[test]
fn duplicate_json_keys_are_rejected_before_deserialization() {
    assert!(!has_duplicate_keys(r#"{"a":1,"b":{"c":2}}"#));
    assert!(has_duplicate_keys(r#"{"a":1,"a":2}"#));
    assert!(has_duplicate_keys(r#"{"outer":{"x":1,"x":2}}"#));
    assert!(!has_duplicate_keys(r#"{"a":"x\"y","b":[1,2,3]}"#));
    assert!(Envelope::parse(r#"{"type":"heartbeat","type":"heartbeat"}"#).is_err());
    assert!(Envelope::parse(&format!(
        r#"{{"type":"call","id":"{}","id":"{}","op":"x","args":{{}}}}"#,
        Id::new_random(),
        Id::new_random()
    ))
    .is_err());
    let oversized = format!(
        r#"{{"type":"call","id":"{}","op":"x","args":{{"pad":"{}"}}}}"#,
        Id::new_random(),
        "a".repeat(MAX_MESSAGE_BYTES)
    );
    assert_eq!(
        Envelope::parse(&oversized).unwrap_err().reason,
        Reason::ResourceLimit
    );
}

#[test]
fn negotiate_accepts_only_portal_effects_one_point_zero() {
    let ok = negotiate(&json!({
        "schema": PORTAL_EFFECTS_SCHEMA,
        "major": PORTAL_EFFECTS_MAJOR,
        "minor": PORTAL_EFFECTS_MINOR,
    }))
    .unwrap();
    assert_eq!(ok.schema, PORTAL_EFFECTS_SCHEMA);
    assert_eq!(
        negotiate(&json!({"schema": "other", "major": 1, "minor": 0}))
            .unwrap_err()
            .reason,
        Reason::ProtocolMismatch
    );
    assert_eq!(
        negotiate(&json!({"schema": PORTAL_EFFECTS_SCHEMA, "major": 2, "minor": 0}))
            .unwrap_err()
            .reason,
        Reason::ProtocolMismatch
    );
    assert_eq!(
        negotiate(&json!({"schema": PORTAL_EFFECTS_SCHEMA, "major": 1, "minor": 1}))
            .unwrap_err()
            .reason,
        Reason::ProtocolMismatch
    );
    assert_eq!(
        negotiate(&json!({"schema": PORTAL_EFFECTS_SCHEMA, "major": 1}))
            .unwrap_err()
            .reason,
        Reason::InvalidArgument
    );
    assert_eq!(
        negotiate(&json!([])).unwrap_err().reason,
        Reason::InvalidArgument
    );
}

#[test]
fn close_proofs_only_match_the_original_effect_kind_resource_and_generation() {
    let effect = sample_effect();
    let resource = Id::new_random();
    let generation = Id::new_random();
    let proof = CloseProof {
        effect: effect.clone(),
        writer_generation: generation.clone(),
        resource: resource.clone(),
        kind: CloseKind::Capture,
        closed_at_ns: Counter::new(1),
    };
    assert!(proof
        .validate_for(&effect, CloseKind::Capture, &resource, Some(&generation))
        .is_ok());
    assert!(proof
        .validate_for(&effect, CloseKind::Media, &resource, Some(&generation))
        .is_err());
    assert!(proof
        .validate_for(
            &effect,
            CloseKind::Capture,
            &Id::new_random(),
            Some(&generation)
        )
        .is_err());
    assert!(proof
        .validate_for(
            &effect,
            CloseKind::Capture,
            &resource,
            Some(&Id::new_random())
        )
        .is_err());
    let mut other_effect = effect.clone();
    other_effect.grant = Id::new_random();
    assert!(proof
        .validate_for(
            &other_effect,
            CloseKind::Capture,
            &resource,
            Some(&generation)
        )
        .is_err());
}

#[test]
fn reasons_have_stable_wire_names() {
    for reason in [
        Reason::ProtocolMismatch,
        Reason::InvalidArgument,
        Reason::Unsupported,
        Reason::Unauthenticated,
        Reason::AuthorityUnavailable,
        Reason::NotAvailable,
        Reason::NotAuthorized,
        Reason::NotReady,
        Reason::StaleGeneration,
        Reason::StaleRevision,
        Reason::RequestExpired,
        Reason::Revoked,
        Reason::Conflict,
        Reason::ResourceLimit,
        Reason::ResyncRequired,
    ] {
        assert_eq!(Reason::parse(reason.as_str()), Some(reason));
        assert_eq!(
            serde_json::to_string(&reason).unwrap(),
            format!("\"{}\"", reason)
        );
    }
    assert_eq!(Reason::parse("unknown"), None);
}
