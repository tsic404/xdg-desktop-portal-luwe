#![allow(unused)]

use std::collections::HashMap;
use std::process::Stdio;

use serde_json::json;
use tokio::io::AsyncBufReadExt;
use zbus::message::Message;
use zbus::zvariant::{Array, ObjectPath, OwnedValue, Value};
use zbus::Connection;

use crate::backend::{Interface, ResultValue, StandardResults, StreamOut};
use crate::dbus::{self, options_to_json, results_to_dbus, value_to_json};
use crate::protocol::{Counter, Id};
use crate::test_support::{FakeEnv, FakePromptDecision, FakeSelection};
use crate::world::{Clock, InputReadback, ResourceState};
use crate::{BACKEND_BUS_NAME, BACKEND_OBJECT_PATH};

const SC_SESSION: &str = "/org/freedesktop/portal/desktop/session/1_500/sc";
const RD_SESSION: &str = "/org/freedesktop/portal/desktop/session/1_500/rd";

struct TestBus {
    child: tokio::process::Child,
    address: String,
}

impl Drop for TestBus {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

async fn start_bus() -> TestBus {
    let mut child = tokio::process::Command::new("dbus-daemon")
        .arg("--session")
        .arg("--nofork")
        .arg("--print-address=1")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("dbus-daemon is required for D-Bus interface tests");
    let stdout = child.stdout.take().expect("dbus address pipe");
    let mut reader = tokio::io::BufReader::new(stdout);
    let mut line = String::new();
    reader.read_line(&mut line).await.expect("read bus address");
    let address = line.trim().to_string();
    assert!(
        address.starts_with("unix:"),
        "unexpected bus address: {address}"
    );
    TestBus { child, address }
}

async fn connect(address: &str) -> Connection {
    zbus::connection::Builder::address(address)
        .expect("valid bus address")
        .build()
        .await
        .expect("connect to private bus")
}

async fn setup() -> (TestBus, Connection, std::sync::Arc<FakeEnv>, Connection) {
    let bus = start_bus().await;
    let client = connect(&bus.address).await;
    let frontend = client.unique_name().unwrap().to_string();
    let env = FakeEnv::new_for_frontend(&frontend);
    let server = connect(&bus.address).await;
    dbus::serve(server, env.backend.clone())
        .await
        .expect("serve standard portal backend");
    let anchor = connect(&bus.address).await;
    (bus, client, env, anchor)
}

fn empty_options() -> HashMap<String, OwnedValue> {
    HashMap::new()
}

fn options(entries: Vec<(&str, OwnedValue)>) -> HashMap<String, OwnedValue> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect()
}

fn path_bytes(path: &str) -> OwnedValue {
    let mut bytes = path.as_bytes().to_vec();
    bytes.push(0);
    OwnedValue::try_from(Value::Array(Array::from(bytes))).expect("byte array")
}

async fn call_impl<T>(
    client: &Connection,
    interface: &str,
    method: &str,
    body: &T,
) -> zbus::Result<Message>
where
    T: serde::Serialize + zbus::zvariant::DynamicType,
{
    client
        .call_method(
            Some(BACKEND_BUS_NAME),
            BACKEND_OBJECT_PATH,
            Some(interface),
            method,
            body,
        )
        .await
}

async fn call_at<T>(
    client: &Connection,
    path: &str,
    interface: &str,
    method: &str,
    body: &T,
) -> zbus::Result<Message>
where
    T: serde::Serialize + zbus::zvariant::DynamicType,
{
    client
        .call_method(Some(BACKEND_BUS_NAME), path, Some(interface), method, body)
        .await
}

async fn expect_response(reply: zbus::Result<Message>) -> (u32, HashMap<String, OwnedValue>) {
    reply
        .expect("D-Bus method reply")
        .body()
        .deserialize::<(u32, HashMap<String, OwnedValue>)>()
        .expect("portal response body")
}

async fn get_property(
    client: &Connection,
    interface: &str,
    property: &str,
) -> zbus::Result<OwnedValue> {
    call_impl(
        client,
        "org.freedesktop.DBus.Properties",
        "Get",
        &(interface, property),
    )
    .await?
    .body()
    .deserialize::<OwnedValue>()
}

fn queue_origin(
    env: &FakeEnv,
    interface: Interface,
    method: &str,
    handle: &str,
    session: Option<&str>,
    parent: Option<&str>,
) {
    let call = env.new_call(interface, method, handle, session, parent, json!({}));
    env.queue_wildcard_origin(&call);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn standard_impl_properties_match_the_published_versions() {
    let (_bus, client, _env, _server) = setup().await;
    assert_eq!(
        u32::try_from(
            get_property(&client, "org.freedesktop.impl.portal.Screenshot", "version")
                .await
                .unwrap()
        )
        .unwrap(),
        3
    );
    assert_eq!(
        u32::try_from(
            get_property(
                &client,
                "org.freedesktop.impl.portal.Screenshot",
                "AvailableTargets"
            )
            .await
            .unwrap()
        )
        .unwrap(),
        2
    );
    assert_eq!(
        u32::try_from(
            get_property(&client, "org.freedesktop.impl.portal.ScreenCast", "version")
                .await
                .unwrap()
        )
        .unwrap(),
        6
    );
    assert_eq!(
        u32::try_from(
            get_property(
                &client,
                "org.freedesktop.impl.portal.ScreenCast",
                "AvailableSourceTypes"
            )
            .await
            .unwrap()
        )
        .unwrap(),
        2
    );
    assert_eq!(
        u32::try_from(
            get_property(
                &client,
                "org.freedesktop.impl.portal.ScreenCast",
                "AvailableCursorModes"
            )
            .await
            .unwrap()
        )
        .unwrap(),
        1
    );
    assert_eq!(
        u32::try_from(
            get_property(
                &client,
                "org.freedesktop.impl.portal.RemoteDesktop",
                "version"
            )
            .await
            .unwrap()
        )
        .unwrap(),
        2
    );
    assert_eq!(
        u32::try_from(
            get_property(
                &client,
                "org.freedesktop.impl.portal.RemoteDesktop",
                "AvailableDeviceTypes"
            )
            .await
            .unwrap()
        )
        .unwrap(),
        7
    );
    assert!(get_property(
        &client,
        "org.freedesktop.impl.portal.FileChooser",
        "version"
    )
    .await
    .is_err());
    let pick = call_impl(
        &client,
        "org.freedesktop.impl.portal.Screenshot",
        "PickColor",
        &(
            ObjectPath::try_from("/org/freedesktop/portal/desktop/request/1_500/color").unwrap(),
            "org.example.App",
            "wayland:1",
            empty_options(),
        ),
    )
    .await;
    assert!(pick.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn file_chooser_and_screenshot_dbus_calls_deliver_selected_results() {
    let (_bus, client, env, _server) = setup().await;
    env.add_file("/home/test", "alpha.txt", crate::world::FileKind::File);

    queue_origin(
        &env,
        Interface::FileChooser,
        "OpenFile",
        "/org/freedesktop/portal/desktop/request/1_500/open",
        None,
        Some("wayland:1"),
    );
    let open = expect_response(
        call_impl(
            &client,
            "org.freedesktop.impl.portal.FileChooser",
            "OpenFile",
            &(
                ObjectPath::try_from("/org/freedesktop/portal/desktop/request/1_500/open").unwrap(),
                "org.example.App",
                "wayland:1",
                "Open",
                options(vec![
                    ("current_folder", path_bytes("/home/test")),
                    ("multiple", OwnedValue::from(false)),
                    ("directory", OwnedValue::from(false)),
                ]),
            ),
        )
        .await,
    )
    .await;
    assert_eq!(open.0, 0);
    let uris = open.1.get("uris").expect("uris result");
    let uris = Vec::<String>::try_from(uris.clone()).unwrap();
    assert_eq!(uris, vec!["file:///home/test/alpha.txt"]);
    assert!(!bool::try_from(open.1.get("writable").unwrap().clone()).unwrap());

    queue_origin(
        &env,
        Interface::Screenshot,
        "Screenshot",
        "/org/freedesktop/portal/desktop/request/1_500/shot",
        None,
        Some("wayland:1"),
    );
    let shot = expect_response(
        call_impl(
            &client,
            "org.freedesktop.impl.portal.Screenshot",
            "Screenshot",
            &(
                ObjectPath::try_from("/org/freedesktop/portal/desktop/request/1_500/shot").unwrap(),
                "org.example.App",
                "wayland:1",
                options(vec![("target", OwnedValue::from(2u32))]),
            ),
        )
        .await,
    )
    .await;
    assert_eq!(shot.0, 0);
    assert_eq!(
        String::try_from(shot.1.get("uri").unwrap().clone()).unwrap(),
        "file:///fake/still-1.png"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_lifecycle_and_request_close_roundtrip_over_dbus() {
    let (_bus, client, env, other_client) = setup().await;
    let _indicator = env.add_indicator().await;
    queue_origin(
        &env,
        Interface::ScreenCast,
        "CreateSession",
        "/org/freedesktop/portal/desktop/request/1_500/create",
        Some(SC_SESSION),
        None,
    );
    let created = expect_response(
        call_impl(
            &client,
            "org.freedesktop.impl.portal.ScreenCast",
            "CreateSession",
            &(
                ObjectPath::try_from("/org/freedesktop/portal/desktop/request/1_500/create")
                    .unwrap(),
                ObjectPath::try_from(SC_SESSION).unwrap(),
                "org.example.App",
                empty_options(),
            ),
        )
        .await,
    )
    .await;
    assert_eq!(created.0, 0);
    let session_version = call_at(
        &client,
        SC_SESSION,
        "org.freedesktop.DBus.Properties",
        "Get",
        &("org.freedesktop.impl.portal.Session", "version"),
    )
    .await
    .unwrap()
    .body()
    .deserialize::<OwnedValue>()
    .unwrap();
    assert_eq!(u32::try_from(session_version).unwrap(), 2);

    queue_origin(
        &env,
        Interface::ScreenCast,
        "SelectSources",
        "/org/freedesktop/portal/desktop/request/1_500/select",
        Some(SC_SESSION),
        None,
    );
    let selected = expect_response(
        call_impl(
            &client,
            "org.freedesktop.impl.portal.ScreenCast",
            "SelectSources",
            &(
                ObjectPath::try_from("/org/freedesktop/portal/desktop/request/1_500/select")
                    .unwrap(),
                ObjectPath::try_from(SC_SESSION).unwrap(),
                "org.example.App",
                options(vec![("types", OwnedValue::from(2u32))]),
            ),
        )
        .await,
    )
    .await;
    assert_eq!(selected.0, 0);
    queue_origin(
        &env,
        Interface::ScreenCast,
        "Start",
        "/org/freedesktop/portal/desktop/request/1_500/start",
        Some(SC_SESSION),
        Some("wayland:1"),
    );
    let started = expect_response(
        call_impl(
            &client,
            "org.freedesktop.impl.portal.ScreenCast",
            "Start",
            &(
                ObjectPath::try_from("/org/freedesktop/portal/desktop/request/1_500/start")
                    .unwrap(),
                ObjectPath::try_from(SC_SESSION).unwrap(),
                "org.example.App",
                "wayland:1",
                empty_options(),
            ),
        )
        .await,
    )
    .await;
    assert_eq!(started.0, 0);
    assert_eq!(
        started
            .1
            .get("persist_mode")
            .and_then(|value| u32::try_from(value).ok()),
        Some(0)
    );
    assert!(started.1.contains_key("streams"));
    assert_eq!(env.state.lock().unwrap().capture_starts.len(), 1);
    assert!(call_at(
        &other_client,
        SC_SESSION,
        "org.freedesktop.impl.portal.Session",
        "Close",
        &(),
    )
    .await
    .is_err());
    assert!(!env.backend.state.lock().await.sessions[SC_SESSION].closed);
    call_at(
        &client,
        SC_SESSION,
        "org.freedesktop.impl.portal.Session",
        "Close",
        &(),
    )
    .await
    .unwrap();
    assert!(env.backend.state.lock().await.sessions[SC_SESSION].closed);
    assert!(env
        .backend
        .state
        .lock()
        .await
        .effects
        .values()
        .all(|effect| effect.revoked));

    env.state.lock().unwrap().prompt_behavior.decision = FakePromptDecision::Never;
    queue_origin(
        &env,
        Interface::Screenshot,
        "Screenshot",
        "/org/freedesktop/portal/desktop/request/1_500/close",
        None,
        Some("wayland:1"),
    );
    let close_client = client.clone();
    let prompts_before = env.state.lock().unwrap().open_prompt_calls.len();
    let call = tokio::spawn(async move {
        let handle =
            ObjectPath::try_from("/org/freedesktop/portal/desktop/request/1_500/close").unwrap();
        close_client
            .call_method(
                Some(BACKEND_BUS_NAME),
                BACKEND_OBJECT_PATH,
                Some("org.freedesktop.impl.portal.Screenshot"),
                "Screenshot",
                &(handle, "org.example.App", "wayland:1", empty_options()),
            )
            .await
    });
    for _ in 0..200 {
        if env.state.lock().unwrap().open_prompt_calls.len() > prompts_before {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(2)).await;
    }
    let request_version = call_at(
        &client,
        "/org/freedesktop/portal/desktop/request/1_500/close",
        "org.freedesktop.DBus.Properties",
        "Get",
        &("org.freedesktop.impl.portal.Request", "version"),
    )
    .await
    .unwrap()
    .body()
    .deserialize::<OwnedValue>()
    .unwrap();
    assert_eq!(u32::try_from(request_version).unwrap(), 2);
    assert!(call_at(
        &other_client,
        "/org/freedesktop/portal/desktop/request/1_500/close",
        "org.freedesktop.impl.portal.Request",
        "Close",
        &(),
    )
    .await
    .is_err());
    assert!(env.state.lock().unwrap().cancel_prompt_calls.is_empty());
    call_at(
        &client,
        "/org/freedesktop/portal/desktop/request/1_500/close",
        "org.freedesktop.impl.portal.Request",
        "Close",
        &(),
    )
    .await
    .unwrap();
    let closed_reply = call.await.unwrap().unwrap();
    let (code, _results): (u32, HashMap<String, OwnedValue>) =
        closed_reply.body().deserialize().unwrap();
    assert_eq!(code, 1);
    assert!(!env.state.lock().unwrap().cancel_prompt_calls.is_empty());
    assert!(env
        .state
        .lock()
        .unwrap()
        .capture_starts
        .iter()
        .all(|capture| capture.request.kind != crate::protocol::EffectKind::Still));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn combined_remote_desktop_session_and_input_events_roundtrip_over_dbus() {
    let (_bus, client, env, _server) = setup().await;
    let _indicator = env.add_indicator().await;
    env.state.lock().unwrap().prompt_behavior.decision =
        FakePromptDecision::Confirm(FakeSelection::All);

    queue_origin(
        &env,
        Interface::RemoteDesktop,
        "CreateSession",
        "/org/freedesktop/portal/desktop/request/1_500/rd_create",
        Some(RD_SESSION),
        None,
    );
    let created = expect_response(
        call_impl(
            &client,
            "org.freedesktop.impl.portal.RemoteDesktop",
            "CreateSession",
            &(
                ObjectPath::try_from("/org/freedesktop/portal/desktop/request/1_500/rd_create")
                    .unwrap(),
                ObjectPath::try_from(RD_SESSION).unwrap(),
                "org.example.App",
                empty_options(),
            ),
        )
        .await,
    )
    .await;
    assert_eq!(created.0, 0);
    queue_origin(
        &env,
        Interface::RemoteDesktop,
        "SelectDevices",
        "/org/freedesktop/portal/desktop/request/1_500/rd_devices",
        Some(RD_SESSION),
        None,
    );
    let devices = expect_response(
        call_impl(
            &client,
            "org.freedesktop.impl.portal.RemoteDesktop",
            "SelectDevices",
            &(
                ObjectPath::try_from("/org/freedesktop/portal/desktop/request/1_500/rd_devices")
                    .unwrap(),
                ObjectPath::try_from(RD_SESSION).unwrap(),
                "org.example.App",
                options(vec![("types", OwnedValue::from(7u32))]),
            ),
        )
        .await,
    )
    .await;
    assert_eq!(devices.0, 0);
    queue_origin(
        &env,
        Interface::ScreenCast,
        "SelectSources",
        "/org/freedesktop/portal/desktop/request/1_500/rd_sources",
        Some(RD_SESSION),
        None,
    );
    let sources = expect_response(
        call_impl(
            &client,
            "org.freedesktop.impl.portal.ScreenCast",
            "SelectSources",
            &(
                ObjectPath::try_from("/org/freedesktop/portal/desktop/request/1_500/rd_sources")
                    .unwrap(),
                ObjectPath::try_from(RD_SESSION).unwrap(),
                "org.example.App",
                options(vec![("types", OwnedValue::from(2u32))]),
            ),
        )
        .await,
    )
    .await;
    assert_eq!(sources.0, 0);
    queue_origin(
        &env,
        Interface::RemoteDesktop,
        "Start",
        "/org/freedesktop/portal/desktop/request/1_500/rd_start",
        Some(RD_SESSION),
        Some("wayland:1"),
    );
    let start = expect_response(
        call_impl(
            &client,
            "org.freedesktop.impl.portal.RemoteDesktop",
            "Start",
            &(
                ObjectPath::try_from("/org/freedesktop/portal/desktop/request/1_500/rd_start")
                    .unwrap(),
                ObjectPath::try_from(RD_SESSION).unwrap(),
                "org.example.App",
                "wayland:1",
                empty_options(),
            ),
        )
        .await,
    )
    .await;
    assert_eq!(start.0, 0);
    assert_eq!(
        u32::try_from(start.1.get("devices").unwrap().clone()).unwrap(),
        7
    );
    assert!(!bool::try_from(start.1.get("clipboard_enabled").unwrap().clone()).unwrap());
    assert!(!start.1.contains_key("persist_mode"));
    assert!(start.1.contains_key("streams"));

    let eis_reply = call_impl(
        &client,
        "org.freedesktop.impl.portal.RemoteDesktop",
        "ConnectToEIS",
        &(
            ObjectPath::try_from(RD_SESSION).unwrap(),
            "org.example.App",
            empty_options(),
        ),
    )
    .await
    .expect("ConnectToEIS reply");
    assert_eq!(eis_reply.body().signature().to_string(), "h");
    assert_eq!(env.state.lock().unwrap().eis_calls.len(), 1);

    env.state.lock().unwrap().input_gate_readback = InputReadback {
        state: ResourceState::Active,
        proof: None,
    };
    env.state.lock().unwrap().input_target_readback = InputReadback {
        state: ResourceState::Active,
        proof: None,
    };

    let session = ObjectPath::try_from(RD_SESSION).unwrap();
    assert!(call_impl(
        &client,
        "org.freedesktop.impl.portal.RemoteDesktop",
        "NotifyPointerMotion",
        &(session.clone(), empty_options(), 1.0f64, 2.0f64),
    )
    .await
    .unwrap()
    .body()
    .is_empty());
    assert!(call_impl(
        &client,
        "org.freedesktop.impl.portal.RemoteDesktop",
        "NotifyPointerMotionAbsolute",
        &(session.clone(), empty_options(), 1u32, 2.0f64, 3.0f64),
    )
    .await
    .is_ok());
    assert!(call_impl(
        &client,
        "org.freedesktop.impl.portal.RemoteDesktop",
        "NotifyPointerButton",
        &(session.clone(), empty_options(), 1i32, 1u32),
    )
    .await
    .is_ok());
    assert!(call_impl(
        &client,
        "org.freedesktop.impl.portal.RemoteDesktop",
        "NotifyPointerAxis",
        &(session.clone(), empty_options(), 1.0f64, 0.0f64),
    )
    .await
    .is_ok());
    assert!(call_impl(
        &client,
        "org.freedesktop.impl.portal.RemoteDesktop",
        "NotifyPointerAxisDiscrete",
        &(session.clone(), empty_options(), 0u32, 1i32),
    )
    .await
    .is_ok());
    assert!(call_impl(
        &client,
        "org.freedesktop.impl.portal.RemoteDesktop",
        "NotifyKeyboardKeycode",
        &(session.clone(), empty_options(), 30i32, 1u32),
    )
    .await
    .is_ok());
    assert!(call_impl(
        &client,
        "org.freedesktop.impl.portal.RemoteDesktop",
        "NotifyKeyboardKeysym",
        &(session.clone(), empty_options(), 97i32, 1u32),
    )
    .await
    .is_ok());
    assert!(call_impl(
        &client,
        "org.freedesktop.impl.portal.RemoteDesktop",
        "NotifyTouchDown",
        &(session.clone(), empty_options(), 1u32, 0u32, 2.0f64, 3.0f64),
    )
    .await
    .is_ok());
    assert!(call_impl(
        &client,
        "org.freedesktop.impl.portal.RemoteDesktop",
        "NotifyTouchMotion",
        &(session.clone(), empty_options(), 1u32, 0u32, 4.0f64, 5.0f64),
    )
    .await
    .is_ok());
    assert!(call_impl(
        &client,
        "org.freedesktop.impl.portal.RemoteDesktop",
        "NotifyTouchUp",
        &(session.clone(), empty_options(), 0u32),
    )
    .await
    .is_ok());
    assert_eq!(env.state.lock().unwrap().submitted_inputs.len(), 10);
    assert!(env
        .state
        .lock()
        .unwrap()
        .submitted_inputs
        .iter()
        .all(|submitted| submitted.event.get("session").is_none()));

    call_at(
        &client,
        RD_SESSION,
        "org.freedesktop.impl.portal.Session",
        "Close",
        &(),
    )
    .await
    .unwrap();
    assert!(env.backend.state.lock().await.sessions[RD_SESSION].closed);
}

#[test]
fn option_and_result_conversions_cover_the_standard_variant_shapes() {
    let mut values = HashMap::new();
    values.insert("bool".to_string(), OwnedValue::from(true));
    values.insert("u8".to_string(), OwnedValue::from(8u8));
    values.insert("u16".to_string(), OwnedValue::from(16u16));
    values.insert("u32".to_string(), OwnedValue::from(32u32));
    values.insert("u64".to_string(), OwnedValue::from(64u64));
    values.insert("i16".to_string(), OwnedValue::from(-16i16));
    values.insert("i32".to_string(), OwnedValue::from(-32i32));
    values.insert("i64".to_string(), OwnedValue::from(-64i64));
    values.insert("f64".to_string(), OwnedValue::from(1.5f64));
    values.insert(
        "str".to_string(),
        OwnedValue::from(zbus::zvariant::Str::from("text")),
    );
    values.insert(
        "path".to_string(),
        OwnedValue::try_from(Value::ObjectPath(
            ObjectPath::try_from("/org/freedesktop/portal/desktop").unwrap(),
        ))
        .unwrap(),
    );
    values.insert(
        "sig".to_string(),
        OwnedValue::try_from(Value::Signature(
            "a{sv}".parse::<zbus::zvariant::Signature>().unwrap(),
        ))
        .unwrap(),
    );
    values.insert(
        "array".to_string(),
        OwnedValue::try_from(Value::Array(Array::from(vec![1u32, 2u32]))).unwrap(),
    );
    values.insert(
        "inner".to_string(),
        OwnedValue::try_from(Value::Value(Box::new(Value::from("inner")))).unwrap(),
    );
    let json = options_to_json(&values);
    assert_eq!(json["bool"], true);
    assert_eq!(json["u8"], 8);
    assert_eq!(json["u16"], 16);
    assert_eq!(json["u32"], 32);
    assert_eq!(json["u64"], 64);
    assert_eq!(json["i16"], -16);
    assert_eq!(json["i32"], -32);
    assert_eq!(json["i64"], -64);
    assert_eq!(json["f64"], 1.5);
    assert_eq!(json["str"], "text");
    assert_eq!(json["path"], "/org/freedesktop/portal/desktop");
    assert_eq!(json["sig"], "a{sv}");
    assert_eq!(json["array"], json!([1, 2]));
    assert_eq!(json["inner"], "inner");

    let results = StandardResults::new()
        .text("text", "value")
        .boolean("bool", true)
        .u32("u32", 4)
        .text_array("array", vec!["a".to_string(), "b".to_string()])
        .choice_pairs("choices", vec![("key".to_string(), "value".to_string())])
        .streams(
            "streams",
            vec![StreamOut {
                node: 101,
                source_type: 2,
            }],
        );
    let dbus = results_to_dbus(results);
    assert_eq!(String::try_from(dbus["text"].clone()).unwrap(), "value");
    assert!(bool::try_from(dbus["bool"].clone()).unwrap());
    assert_eq!(u32::try_from(dbus["u32"].clone()).unwrap(), 4);
    assert_eq!(
        Vec::<String>::try_from(dbus["array"].clone()).unwrap(),
        vec!["a", "b"]
    );
    assert!(dbus.contains_key("choices"));
    assert!(dbus.contains_key("streams"));
}
