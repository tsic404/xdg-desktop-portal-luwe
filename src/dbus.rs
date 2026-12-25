//! Standard `org.freedesktop.impl.portal.*` D-Bus surface.

use std::collections::HashMap;
use std::sync::Arc;

use zbus::message::Header;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{interface, Connection};

use crate::backend::{
    Interface, PortalBackend, RequestGate, ResultValue, StandardCall, StandardOutcome,
    StandardResults,
};
use crate::{BACKEND_BUS_NAME, BACKEND_OBJECT_PATH};

pub struct Gateway {
    pub backend: Arc<PortalBackend>,
    pub conn: Connection,
}

pub struct RequestObject {
    pub backend: Arc<PortalBackend>,
    pub handle: String,
    pub gate: Arc<RequestGate>,
    pub sender: String,
}

#[interface(name = "org.freedesktop.impl.portal.Request")]
impl RequestObject {
    async fn close(&self, #[zbus(header)] header: Header<'_>) -> zbus::fdo::Result<()> {
        if header.sender().map(|sender| sender.to_string()) != Some(self.sender.clone()) {
            return Err(zbus::fdo::Error::AccessDenied(
                "request belongs to another caller".into(),
            ));
        }
        let _ = self.backend.close_request(&self.handle).await;
        self.gate.close();
        Ok(())
    }

    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        2
    }
}

pub struct SessionObject {
    pub backend: Arc<PortalBackend>,
    pub handle: String,
    pub conn: Connection,
    pub owner_sender: String,
}

#[interface(name = "org.freedesktop.impl.portal.Session")]
impl SessionObject {
    async fn close(&self, #[zbus(header)] header: Header<'_>) -> zbus::fdo::Result<()> {
        if header.sender().map(|sender| sender.to_string()) != Some(self.owner_sender.clone()) {
            return Err(zbus::fdo::Error::AccessDenied(
                "session belongs to another caller".into(),
            ));
        }
        let _ = self.backend.close_session(&self.handle).await;
        let _ = self
            .conn
            .emit_signal(
                None::<&str>,
                self.handle.as_str(),
                "org.freedesktop.impl.portal.Session",
                "Closed",
                &(),
            )
            .await;
        let conn = self.conn.clone();
        let handle = self.handle.clone();
        tokio::spawn(async move {
            let _ = conn
                .object_server()
                .remove::<SessionObject, _>(handle.as_str())
                .await;
        });
        Ok(())
    }

    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        2
    }
}

pub struct FileChooserIface {
    pub gateway: Arc<Gateway>,
}

#[interface(name = "org.freedesktop.impl.portal.FileChooser")]
impl FileChooserIface {
    async fn open_file(
        &self,
        #[zbus(header)] header: Header<'_>,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        title: String,
        options: HashMap<String, OwnedValue>,
    ) -> (u32, HashMap<String, OwnedValue>) {
        let _ = title;
        dispatch_request(
            &self.gateway,
            Interface::FileChooser,
            "OpenFile",
            &header,
            handle,
            app_id,
            None,
            Some(parent_window),
            options,
        )
        .await
    }

    async fn save_file(
        &self,
        #[zbus(header)] header: Header<'_>,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        title: String,
        options: HashMap<String, OwnedValue>,
    ) -> (u32, HashMap<String, OwnedValue>) {
        let _ = title;
        dispatch_request(
            &self.gateway,
            Interface::FileChooser,
            "SaveFile",
            &header,
            handle,
            app_id,
            None,
            Some(parent_window),
            options,
        )
        .await
    }

    async fn save_files(
        &self,
        #[zbus(header)] header: Header<'_>,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        title: String,
        options: HashMap<String, OwnedValue>,
    ) -> (u32, HashMap<String, OwnedValue>) {
        let _ = title;
        dispatch_request(
            &self.gateway,
            Interface::FileChooser,
            "SaveFiles",
            &header,
            handle,
            app_id,
            None,
            Some(parent_window),
            options,
        )
        .await
    }
}

pub struct ScreenshotIface {
    pub gateway: Arc<Gateway>,
}

#[interface(name = "org.freedesktop.impl.portal.Screenshot")]
impl ScreenshotIface {
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property, name = "AvailableTargets")]
    fn available_targets(&self) -> u32 {
        2
    }

    async fn screenshot(
        &self,
        #[zbus(header)] header: Header<'_>,
        handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        options: HashMap<String, OwnedValue>,
    ) -> (u32, HashMap<String, OwnedValue>) {
        dispatch_request(
            &self.gateway,
            Interface::Screenshot,
            "Screenshot",
            &header,
            handle,
            app_id,
            None,
            Some(parent_window),
            options,
        )
        .await
    }

    async fn pick_color(
        &self,
        #[zbus(header)] _header: Header<'_>,
        _handle: OwnedObjectPath,
        _app_id: String,
        _parent_window: String,
        _options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<(u32, HashMap<String, OwnedValue>)> {
        Err(zbus::fdo::Error::NotSupported(
            "color picking is not offered".into(),
        ))
    }
}

pub struct ScreenCastIface {
    pub gateway: Arc<Gateway>,
}

#[interface(name = "org.freedesktop.impl.portal.ScreenCast")]
impl ScreenCastIface {
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        6
    }

    #[zbus(property, name = "AvailableSourceTypes")]
    fn available_source_types(&self) -> u32 {
        2
    }

    #[zbus(property, name = "AvailableCursorModes")]
    fn available_cursor_modes(&self) -> u32 {
        1
    }

    async fn create_session(
        &self,
        #[zbus(header)] header: Header<'_>,
        handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
        app_id: String,
        options: HashMap<String, OwnedValue>,
    ) -> (u32, HashMap<String, OwnedValue>) {
        let owner_sender = header.sender().map(|sender| sender.to_string());
        let reply = dispatch_request(
            &self.gateway,
            Interface::ScreenCast,
            "CreateSession",
            &header,
            handle,
            app_id,
            Some(session_handle.clone()),
            None,
            options,
        )
        .await;
        if reply.0 == 0 {
            let exported = match owner_sender {
                Some(owner_sender) => {
                    export_session(&self.gateway, session_handle.as_str(), owner_sender).await
                }
                None => false,
            };
            if !exported {
                let _ = self
                    .gateway
                    .backend
                    .close_session(session_handle.as_str())
                    .await;
                return (2, HashMap::new());
            }
        }
        reply
    }

    async fn select_sources(
        &self,
        #[zbus(header)] header: Header<'_>,
        handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
        app_id: String,
        options: HashMap<String, OwnedValue>,
    ) -> (u32, HashMap<String, OwnedValue>) {
        dispatch_request(
            &self.gateway,
            Interface::ScreenCast,
            "SelectSources",
            &header,
            handle,
            app_id,
            Some(session_handle),
            None,
            options,
        )
        .await
    }

    async fn start(
        &self,
        #[zbus(header)] header: Header<'_>,
        handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        options: HashMap<String, OwnedValue>,
    ) -> (u32, HashMap<String, OwnedValue>) {
        dispatch_request(
            &self.gateway,
            Interface::ScreenCast,
            "Start",
            &header,
            handle,
            app_id,
            Some(session_handle),
            Some(parent_window),
            options,
        )
        .await
    }
}

pub struct RemoteDesktopIface {
    pub gateway: Arc<Gateway>,
}

#[interface(name = "org.freedesktop.impl.portal.RemoteDesktop")]
impl RemoteDesktopIface {
    #[zbus(property, name = "version")]
    fn version(&self) -> u32 {
        2
    }

    #[zbus(property, name = "AvailableDeviceTypes")]
    fn available_device_types(&self) -> u32 {
        7
    }

    async fn create_session(
        &self,
        #[zbus(header)] header: Header<'_>,
        handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
        app_id: String,
        options: HashMap<String, OwnedValue>,
    ) -> (u32, HashMap<String, OwnedValue>) {
        let owner_sender = header.sender().map(|sender| sender.to_string());
        let reply = dispatch_request(
            &self.gateway,
            Interface::RemoteDesktop,
            "CreateSession",
            &header,
            handle,
            app_id,
            Some(session_handle.clone()),
            None,
            options,
        )
        .await;
        if reply.0 == 0 {
            let exported = match owner_sender {
                Some(owner_sender) => {
                    export_session(&self.gateway, session_handle.as_str(), owner_sender).await
                }
                None => false,
            };
            if !exported {
                let _ = self
                    .gateway
                    .backend
                    .close_session(session_handle.as_str())
                    .await;
                return (2, HashMap::new());
            }
        }
        reply
    }

    async fn select_devices(
        &self,
        #[zbus(header)] header: Header<'_>,
        handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
        app_id: String,
        options: HashMap<String, OwnedValue>,
    ) -> (u32, HashMap<String, OwnedValue>) {
        dispatch_request(
            &self.gateway,
            Interface::RemoteDesktop,
            "SelectDevices",
            &header,
            handle,
            app_id,
            Some(session_handle),
            None,
            options,
        )
        .await
    }

    async fn start(
        &self,
        #[zbus(header)] header: Header<'_>,
        handle: OwnedObjectPath,
        session_handle: OwnedObjectPath,
        app_id: String,
        parent_window: String,
        options: HashMap<String, OwnedValue>,
    ) -> (u32, HashMap<String, OwnedValue>) {
        dispatch_request(
            &self.gateway,
            Interface::RemoteDesktop,
            "Start",
            &header,
            handle,
            app_id,
            Some(session_handle),
            Some(parent_window),
            options,
        )
        .await
    }

    #[zbus(name = "ConnectToEIS")]
    async fn connect_to_eis(
        &self,
        #[zbus(header)] header: Header<'_>,
        session_handle: OwnedObjectPath,
        app_id: String,
        options: HashMap<String, OwnedValue>,
    ) -> zbus::fdo::Result<zbus::zvariant::Fd<'static>> {
        let sender = header
            .sender()
            .map(|name| name.to_string())
            .ok_or_else(|| zbus::fdo::Error::Failed("missing caller".into()))?;
        let call = StandardCall {
            interface: Interface::RemoteDesktop,
            method: "ConnectToEIS".into(),
            dispatch_serial: header.primary().serial_num().get(),
            sender,
            app_id,
            handle: String::new(),
            session: Some(session_handle.as_str().to_string()),
            parent_window: None,
            options: options_to_json(&options),
            input_event: None,
        };
        match self.gateway.backend.connect_to_eis(call).await {
            StandardOutcome::Fd(fd) => Ok(zbus::zvariant::Fd::from(fd)),
            _ => Err(zbus::fdo::Error::Failed("not authorized".into())),
        }
    }

    async fn notify_pointer_motion(
        &self,
        #[zbus(header)] header: Header<'_>,
        session_handle: OwnedObjectPath,
        options: HashMap<String, OwnedValue>,
        dx: f64,
        dy: f64,
    ) -> zbus::fdo::Result<()> {
        let mut body = options_to_json(&options);
        if let Some(object) = body.as_object_mut() {
            object.insert("dx".into(), serde_json::json!(dx));
            object.insert("dy".into(), serde_json::json!(dy));
        }
        dispatch_notify(
            &self.gateway,
            &header,
            "NotifyPointerMotion",
            session_handle.as_str(),
            body,
        )
        .await
    }

    async fn notify_pointer_motion_absolute(
        &self,
        #[zbus(header)] header: Header<'_>,
        session_handle: OwnedObjectPath,
        options: HashMap<String, OwnedValue>,
        stream: u32,
        x: f64,
        y: f64,
    ) -> zbus::fdo::Result<()> {
        let mut body = options_to_json(&options);
        if let Some(object) = body.as_object_mut() {
            object.insert("stream".into(), serde_json::json!(stream));
            object.insert("x".into(), serde_json::json!(x));
            object.insert("y".into(), serde_json::json!(y));
        }
        dispatch_notify(
            &self.gateway,
            &header,
            "NotifyPointerMotionAbsolute",
            session_handle.as_str(),
            body,
        )
        .await
    }

    async fn notify_pointer_button(
        &self,
        #[zbus(header)] header: Header<'_>,
        session_handle: OwnedObjectPath,
        options: HashMap<String, OwnedValue>,
        button: i32,
        state: u32,
    ) -> zbus::fdo::Result<()> {
        let mut body = options_to_json(&options);
        if let Some(object) = body.as_object_mut() {
            object.insert("button".into(), serde_json::json!(button));
            object.insert("state".into(), serde_json::json!(state));
        }
        dispatch_notify(
            &self.gateway,
            &header,
            "NotifyPointerButton",
            session_handle.as_str(),
            body,
        )
        .await
    }

    async fn notify_pointer_axis(
        &self,
        #[zbus(header)] header: Header<'_>,
        session_handle: OwnedObjectPath,
        options: HashMap<String, OwnedValue>,
        dx: f64,
        dy: f64,
    ) -> zbus::fdo::Result<()> {
        let mut body = options_to_json(&options);
        if let Some(object) = body.as_object_mut() {
            object.insert("dx".into(), serde_json::json!(dx));
            object.insert("dy".into(), serde_json::json!(dy));
        }
        dispatch_notify(
            &self.gateway,
            &header,
            "NotifyPointerAxis",
            session_handle.as_str(),
            body,
        )
        .await
    }

    async fn notify_pointer_axis_discrete(
        &self,
        #[zbus(header)] header: Header<'_>,
        session_handle: OwnedObjectPath,
        options: HashMap<String, OwnedValue>,
        axis: u32,
        steps: i32,
    ) -> zbus::fdo::Result<()> {
        let mut body = options_to_json(&options);
        if let Some(object) = body.as_object_mut() {
            object.insert("axis".into(), serde_json::json!(axis));
            object.insert("steps".into(), serde_json::json!(steps));
        }
        dispatch_notify(
            &self.gateway,
            &header,
            "NotifyPointerAxisDiscrete",
            session_handle.as_str(),
            body,
        )
        .await
    }

    async fn notify_keyboard_keycode(
        &self,
        #[zbus(header)] header: Header<'_>,
        session_handle: OwnedObjectPath,
        options: HashMap<String, OwnedValue>,
        keycode: i32,
        state: u32,
    ) -> zbus::fdo::Result<()> {
        let mut body = options_to_json(&options);
        if let Some(object) = body.as_object_mut() {
            object.insert("keycode".into(), serde_json::json!(keycode));
            object.insert("state".into(), serde_json::json!(state));
        }
        dispatch_notify(
            &self.gateway,
            &header,
            "NotifyKeyboardKeycode",
            session_handle.as_str(),
            body,
        )
        .await
    }

    async fn notify_keyboard_keysym(
        &self,
        #[zbus(header)] header: Header<'_>,
        session_handle: OwnedObjectPath,
        options: HashMap<String, OwnedValue>,
        keysym: i32,
        state: u32,
    ) -> zbus::fdo::Result<()> {
        let mut body = options_to_json(&options);
        if let Some(object) = body.as_object_mut() {
            object.insert("keysym".into(), serde_json::json!(keysym));
            object.insert("state".into(), serde_json::json!(state));
        }
        dispatch_notify(
            &self.gateway,
            &header,
            "NotifyKeyboardKeysym",
            session_handle.as_str(),
            body,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn notify_touch_down(
        &self,
        #[zbus(header)] header: Header<'_>,
        session_handle: OwnedObjectPath,
        options: HashMap<String, OwnedValue>,
        stream: u32,
        slot: u32,
        x: f64,
        y: f64,
    ) -> zbus::fdo::Result<()> {
        let mut body = options_to_json(&options);
        if let Some(object) = body.as_object_mut() {
            object.insert("stream".into(), serde_json::json!(stream));
            object.insert("slot".into(), serde_json::json!(slot));
            object.insert("x".into(), serde_json::json!(x));
            object.insert("y".into(), serde_json::json!(y));
        }
        dispatch_notify(
            &self.gateway,
            &header,
            "NotifyTouchDown",
            session_handle.as_str(),
            body,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn notify_touch_motion(
        &self,
        #[zbus(header)] header: Header<'_>,
        session_handle: OwnedObjectPath,
        options: HashMap<String, OwnedValue>,
        stream: u32,
        slot: u32,
        x: f64,
        y: f64,
    ) -> zbus::fdo::Result<()> {
        let mut body = options_to_json(&options);
        if let Some(object) = body.as_object_mut() {
            object.insert("stream".into(), serde_json::json!(stream));
            object.insert("slot".into(), serde_json::json!(slot));
            object.insert("x".into(), serde_json::json!(x));
            object.insert("y".into(), serde_json::json!(y));
        }
        dispatch_notify(
            &self.gateway,
            &header,
            "NotifyTouchMotion",
            session_handle.as_str(),
            body,
        )
        .await
    }

    async fn notify_touch_up(
        &self,
        #[zbus(header)] header: Header<'_>,
        session_handle: OwnedObjectPath,
        options: HashMap<String, OwnedValue>,
        slot: u32,
    ) -> zbus::fdo::Result<()> {
        let mut body = options_to_json(&options);
        if let Some(object) = body.as_object_mut() {
            object.insert("slot".into(), serde_json::json!(slot));
        }
        dispatch_notify(
            &self.gateway,
            &header,
            "NotifyTouchUp",
            session_handle.as_str(),
            body,
        )
        .await
    }
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_request(
    gateway: &Arc<Gateway>,
    interface: Interface,
    method: &str,
    header: &Header<'_>,
    handle: OwnedObjectPath,
    app_id: String,
    session: Option<OwnedObjectPath>,
    parent_window: Option<String>,
    options: HashMap<String, OwnedValue>,
) -> (u32, HashMap<String, OwnedValue>) {
    let Some(sender) = header.sender() else {
        return (2, HashMap::new());
    };
    let sender = sender.to_string();
    let handle_text = handle.as_str().to_string();
    let gate = RequestGate::new();
    if !gateway
        .backend
        .register_request(&handle_text, gate.clone())
        .await
    {
        return (2, HashMap::new());
    }
    let request = RequestObject {
        backend: gateway.backend.clone(),
        handle: handle_text.clone(),
        gate: gate.clone(),
        sender: sender.clone(),
    };
    let inserted = matches!(
        gateway
            .conn
            .object_server()
            .at(handle.as_str(), request)
            .await,
        Ok(true)
    );
    if !inserted {
        gateway.backend.unregister_request(&handle_text).await;
        return (2, HashMap::new());
    }
    let _ = gateway
        .conn
        .emit_signal(
            None::<&str>,
            handle.as_str(),
            "org.freedesktop.impl.portal.Request",
            "Created",
            &(),
        )
        .await;
    let call = StandardCall {
        interface,
        method: method.to_string(),
        dispatch_serial: header.primary().serial_num().get(),
        sender,
        app_id,
        handle: handle_text.clone(),
        session: session.map(|path| path.as_str().to_string()),
        parent_window,
        options: options_to_json(&options),
        input_event: None,
    };
    let outcome = gateway.backend.handle_standard(call, gate).await;
    let _ = gateway
        .conn
        .object_server()
        .remove::<RequestObject, _>(handle.as_str())
        .await;
    gateway.backend.unregister_request(&handle_text).await;
    match outcome {
        StandardOutcome::Response { code, results } => (code, results_to_dbus(results)),
        StandardOutcome::Closed => (1, HashMap::new()),
        StandardOutcome::Fd(_) => (2, HashMap::new()),
    }
}

async fn dispatch_notify(
    gateway: &Arc<Gateway>,
    header: &Header<'_>,
    method: &str,
    session_handle: &str,
    body: serde_json::Value,
) -> zbus::fdo::Result<()> {
    let sender = header
        .sender()
        .map(|name| name.to_string())
        .ok_or_else(|| zbus::fdo::Error::Failed("missing caller".into()))?;
    let call = StandardCall {
        interface: Interface::RemoteDesktop,
        method: method.to_string(),
        dispatch_serial: header.primary().serial_num().get(),
        sender,
        app_id: String::new(),
        handle: String::new(),
        session: Some(session_handle.to_string()),
        parent_window: None,
        options: serde_json::json!({}),
        input_event: Some(body),
    };
    match gateway.backend.notify_input(call, method).await {
        StandardOutcome::Response { code: 0, .. } => Ok(()),
        _ => Err(zbus::fdo::Error::Failed("input event rejected".into())),
    }
}

async fn export_session(gateway: &Arc<Gateway>, path: &str, owner_sender: String) -> bool {
    let session = SessionObject {
        backend: gateway.backend.clone(),
        handle: path.to_string(),
        conn: gateway.conn.clone(),
        owner_sender,
    };
    let inserted = matches!(
        gateway.conn.object_server().at(path, session).await,
        Ok(true)
    );
    if inserted {
        let _ = gateway
            .conn
            .emit_signal(
                None::<&str>,
                path,
                "org.freedesktop.impl.portal.Session",
                "Created",
                &(),
            )
            .await;
    }
    inserted
}

pub(crate) fn options_to_json(options: &HashMap<String, OwnedValue>) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    for (key, value) in options {
        map.insert(key.clone(), value_to_json(value));
    }
    serde_json::Value::Object(map)
}

pub(crate) fn value_to_json(value: &Value<'_>) -> serde_json::Value {
    match value {
        Value::Bool(value) => serde_json::json!(value),
        Value::U8(value) => serde_json::json!(value),
        Value::U16(value) => serde_json::json!(value),
        Value::U32(value) => serde_json::json!(value),
        Value::U64(value) => serde_json::json!(value),
        Value::I16(value) => serde_json::json!(value),
        Value::I32(value) => serde_json::json!(value),
        Value::I64(value) => serde_json::json!(value),
        Value::F64(value) => serde_json::json!(value),
        Value::Str(value) => serde_json::json!(value.as_str()),
        Value::ObjectPath(value) => serde_json::json!(value.as_str()),
        Value::Signature(value) => serde_json::json!(value.to_string()),
        Value::Array(array) => {
            serde_json::Value::Array(array.inner().iter().map(value_to_json).collect())
        }
        Value::Dict(dict) => {
            let mut map = serde_json::Map::new();
            for (key, value) in dict.iter() {
                let key_text = match key {
                    Value::Str(text) => text.as_str().to_string(),
                    other => other.to_string(),
                };
                map.insert(key_text, value_to_json(value));
            }
            serde_json::Value::Object(map)
        }
        Value::Structure(structure) => {
            serde_json::Value::Array(structure.fields().iter().map(value_to_json).collect())
        }
        Value::Value(inner) => value_to_json(inner),
        _ => serde_json::Value::Null,
    }
}

pub(crate) fn results_to_dbus(results: StandardResults) -> HashMap<String, OwnedValue> {
    let mut map = HashMap::new();
    for (key, value) in results.values {
        let zvariant_value = match value {
            ResultValue::Text(text) => Value::from(text),
            ResultValue::Bool(value) => Value::from(value),
            ResultValue::U32(value) => Value::from(value),
            ResultValue::TextArray(values) => Value::from(values),
            ResultValue::ChoicePairs(values) => Value::from(values),
            ResultValue::Streams(streams) => {
                let streams: Vec<(u32, HashMap<String, OwnedValue>)> = streams
                    .into_iter()
                    .map(|stream| {
                        let mut properties: HashMap<String, OwnedValue> = HashMap::new();
                        properties.insert(
                            "source_type".to_string(),
                            OwnedValue::try_from(Value::from(stream.source_type))
                                .expect("source_type value"),
                        );
                        (stream.node, properties)
                    })
                    .collect();
                Value::from(streams)
            }
        };
        if let Ok(owned) = zvariant_value.try_to_owned() {
            map.insert(key, owned);
        }
    }
    map
}

pub async fn serve(conn: Connection, backend: Arc<PortalBackend>) -> zbus::Result<()> {
    let gateway = Arc::new(Gateway {
        backend,
        conn: conn.clone(),
    });
    conn.object_server()
        .at(
            BACKEND_OBJECT_PATH,
            FileChooserIface {
                gateway: gateway.clone(),
            },
        )
        .await?;
    conn.object_server()
        .at(
            BACKEND_OBJECT_PATH,
            ScreenshotIface {
                gateway: gateway.clone(),
            },
        )
        .await?;
    conn.object_server()
        .at(
            BACKEND_OBJECT_PATH,
            ScreenCastIface {
                gateway: gateway.clone(),
            },
        )
        .await?;
    conn.object_server()
        .at(
            BACKEND_OBJECT_PATH,
            RemoteDesktopIface {
                gateway: gateway.clone(),
            },
        )
        .await?;
    conn.request_name(BACKEND_BUS_NAME).await?;
    Ok(())
}
