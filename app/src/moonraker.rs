use crate::{
    locale::{tr, tr_with},
    printer::{Printer, Update, subscription},
    settings::Endpoint,
    state::{Link, Request, Save, Shared},
};
use serde::{Deserialize, de::IgnoredAny};
use serde_json::value::RawValue;
use std::{
    borrow::Cow,
    io::{self, ErrorKind},
    net::{TcpStream, ToSocketAddrs},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use tungstenite::{
    HandshakeError, Message, WebSocket, client::client_with_config, protocol::WebSocketConfig,
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const READ_TIMEOUT: Duration = Duration::from_millis(250);
const PING_INTERVAL: Duration = Duration::from_secs(5);
const SILENCE_LIMIT: Duration = Duration::from_secs(20);
const RETRY_DELAY: Duration = Duration::from_secs(3);
/// Internal RAM is scarce on the device; desktop debug builds need far more stack.
const STACK_SIZE: usize = if cfg!(target_os = "espidf") {
    16 * 1024
} else {
    1024 * 1024
};

const SERVER_INFO: u64 = 1;
const SUBSCRIBE: u64 = 2;
const LIST_OBJECTS: u64 = 3;
/// The name Mainsail shows at the top left, and the hostname for when there is none.
const PRINTER_NAME: u64 = 4;
const PRINTER_INFO: u64 = 5;
/// Requests from the user count up from here.
const FIRST_REQUEST: u64 = 100;

/// Keeps the connection running; dropping it ends the connection.
pub struct Client(Arc<AtomicBool>);

impl Drop for Client {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub fn start(endpoint: Endpoint, shared: Shared) -> io::Result<Client> {
    let stop = Arc::new(AtomicBool::new(false));
    let stopped = stop.clone();
    thread::Builder::new()
        .name("moonraker".into())
        .stack_size(STACK_SIZE)
        .spawn(move || run(&endpoint, &shared, &stopped))?;
    Ok(Client(stop))
}

fn run(endpoint: &Endpoint, shared: &Shared, stop: &AtomicBool) {
    while !stop.load(Ordering::Relaxed) {
        let error = match connect(endpoint).and_then(|socket| session(socket, shared, stop)) {
            Ok(()) => return,
            Err(error) => error,
        };
        if stop.load(Ordering::Relaxed) {
            return;
        }
        log::warn!("Moonraker: {error}; retrying");
        {
            let mut state = shared.lock();
            let (link, printer) = state.live();
            *link = Link::Failed(error);
            *printer = Printer::default();
            if !state.is_simulating() {
                state.busy_lanes.clear();
            }
            if state.save == Save::Running && !state.is_simulating() {
                state.save = Save::Failed(tr("e_lost").into());
            }
        }
        let retry = Instant::now() + RETRY_DELAY;
        while Instant::now() < retry && !stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(100));
        }
    }
}

fn connect(endpoint: &Endpoint) -> Result<WebSocket<TcpStream>, String> {
    let addresses = (endpoint.host.as_str(), endpoint.port)
        .to_socket_addrs()
        .map_err(|_| tr_with("e_find", &endpoint.host))?;
    let mut stream = None;
    for address in addresses {
        if let Ok(connected) = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
            stream = Some(connected);
            break;
        }
    }
    let stream = stream.ok_or_else(|| {
        tr_with(
            "e_reach",
            format_args!("{}:{}", endpoint.host, endpoint.port),
        )
    })?;
    let configure = |read| {
        stream.set_read_timeout(Some(read))?;
        stream.set_write_timeout(Some(CONNECT_TIMEOUT))?;
        stream.set_nodelay(true)
    };
    configure(CONNECT_TIMEOUT).map_err(|error| error.to_string())?;
    // The defaults reserve 128 KB buffers and allow 64 MB messages.
    let config = WebSocketConfig::default()
        .read_buffer_size(4 * 1024)
        .write_buffer_size(0)
        .max_write_buffer_size(16 * 1024)
        .max_message_size(Some(64 * 1024))
        .max_frame_size(Some(64 * 1024));
    let (socket, _) =
        client_with_config(endpoint.url(), stream, Some(config)).map_err(|error| match error {
            HandshakeError::Interrupted(_) => tr("e_handshake").to_owned(),
            HandshakeError::Failure(tungstenite::Error::Http(response)) => {
                tr_with("e_http", response.status().as_u16())
            }
            HandshakeError::Failure(_) => tr("e_not_server").to_owned(),
        })?;
    // Not through a clone of the stream: ESP-IDF can't duplicate sockets.
    socket
        .get_ref()
        .set_read_timeout(Some(READ_TIMEOUT))
        .map_err(|error| error.to_string())?;
    Ok(socket)
}

#[derive(Deserialize)]
struct Incoming<'a> {
    id: Option<u64>,
    #[serde(borrow)]
    method: Option<Cow<'a, str>>,
    #[serde(borrow)]
    params: Option<&'a RawValue>,
    #[serde(borrow)]
    result: Option<&'a RawValue>,
    error: Option<RpcError>,
}

#[derive(Deserialize)]
struct RpcError {
    #[serde(default)]
    code: i64,
    #[serde(default)]
    message: String,
}

#[derive(Deserialize)]
struct DatabaseItem {
    value: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct PrinterInfo {
    hostname: String,
}

#[derive(Deserialize)]
struct ServerInfo {
    klippy_state: String,
}

#[derive(Deserialize)]
struct Subscription<'a> {
    #[serde(borrow)]
    status: Update<'a>,
}

#[derive(Deserialize)]
struct ObjectList {
    objects: Vec<String>,
}

/// Quotes a G-code parameter where needed.
fn argument(value: &str) -> String {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"_-#.".contains(&byte);
    if value.bytes().all(plain) {
        value.to_owned()
    } else {
        serde_json::to_string(value).unwrap_or_default()
    }
}

fn motion_script(request: &Request) -> Option<String> {
    match request {
        Request::Home => Some("G28".into()),
        Request::Jog {
            axis,
            direction,
            step,
        } => {
            let distance = match step {
                crate::printer::JogStep::Tenth => "0.1",
                crate::printer::JogStep::One => "1",
                crate::printer::JogStep::Five => "5",
                crate::printer::JogStep::Ten => "10",
            };
            let sign = match direction {
                crate::printer::JogDirection::Negative => "-",
                crate::printer::JogDirection::Positive => "",
            };
            let feed = if *axis == crate::printer::Axis::Z {
                600
            } else {
                6000
            };
            Some(format!(
                "SAVE_GCODE_STATE NAME=MOONDASH_JOG\nG21\nG91\nG1 {}{}{distance} F{feed}\nRESTORE_GCODE_STATE NAME=MOONDASH_JOG",
                axis.letter(),
                sign
            ))
        }
        Request::Level(leveling) => Some(leveling.command().into()),
        _ => None,
    }
}

#[cfg(test)]
mod motion_tests {
    use super::*;
    use crate::printer::{Axis, JogDirection, JogStep, Leveling};

    #[test]
    fn motion_scripts_use_fixed_steps_and_preserve_gcode_state() {
        assert_eq!(motion_script(&Request::Home).as_deref(), Some("G28"));
        assert_eq!(
            motion_script(&Request::Jog {
                axis: Axis::Z,
                direction: JogDirection::Negative,
                step: JogStep::Tenth,
            })
            .as_deref(),
            Some(
                "SAVE_GCODE_STATE NAME=MOONDASH_JOG\nG21\nG91\nG1 Z-0.1 F600\nRESTORE_GCODE_STATE NAME=MOONDASH_JOG"
            )
        );
        assert_eq!(
            motion_script(&Request::Jog {
                axis: Axis::X,
                direction: JogDirection::Positive,
                step: JogStep::Ten,
            })
            .as_deref(),
            Some(
                "SAVE_GCODE_STATE NAME=MOONDASH_JOG\nG21\nG91\nG1 X10 F6000\nRESTORE_GCODE_STATE NAME=MOONDASH_JOG"
            )
        );
        assert_eq!(
            motion_script(&Request::Level(Leveling::BedMesh)).as_deref(),
            Some("BED_MESH_CALIBRATE")
        );
    }
}

/// Sends the user's requests and remembers those with a visible result.
#[derive(Default)]
struct Requests {
    sent: u64,
    lanes: Vec<(u64, String)>,
    /// The last save, and the text to show if it fails instead of Klipper's.
    save: Option<(u64, Option<&'static str>)>,
}

impl Requests {
    fn send(
        &mut self,
        socket: &mut WebSocket<TcpStream>,
        shared: &Shared,
        request: Request,
    ) -> Result<(), String> {
        log::info!("request: {request:?}");
        let script = |script: String| {
            (
                "printer.gcode.script",
                serde_json::json!({ "script": script }).to_string(),
            )
        };
        let mut lane = None;
        let mut save = None;
        let mut lane_script = |command: &str, kind, name: String| {
            let line = format!("{command} LANE={}", argument(&name));
            lane = Some((name, kind));
            script(line)
        };
        let motion = motion_script(&request);
        let (method, params) = match request {
            Request::Pause => ("printer.print.pause", "{}".into()),
            Request::Resume => ("printer.print.resume", "{}".into()),
            Request::Cancel => ("printer.print.cancel", "{}".into()),
            Request::StartPrint(file) => (
                "printer.print.start",
                serde_json::json!({ "filename": file }).to_string(),
            ),
            Request::RestartFirmware => ("printer.firmware_restart", "{}".into()),
            Request::Heat { heater, target } => script(format!(
                "SET_HEATER_TEMPERATURE HEATER={heater} TARGET={target}"
            )),
            Request::Speed(percent) => script(format!("M220 S{percent}")),
            Request::Home | Request::Jog { .. } | Request::Level(_) => {
                script(motion.expect("motion request has a script"))
            }
            Request::Macro(name) => script(name),
            Request::Fan(object, percent) => script(match object.strip_prefix("fan_generic ") {
                Some(name) => format!(
                    "SET_FAN_SPEED FAN={name} SPEED={:.2}",
                    f64::from(percent) / 100.0
                ),
                None => format!("M106 S{}", (percent * 255 + 50) / 100),
            }),
            Request::Flow(percent) => script(format!("M221 S{percent}")),
            Request::PressureAdvance(thousandths) => script(format!(
                "SET_PRESSURE_ADVANCE ADVANCE={:.3}",
                f64::from(thousandths) / 1000.0
            )),
            Request::Acceleration(value) => script(format!("SET_VELOCITY_LIMIT ACCEL={value}")),
            Request::LoadLane(name) => lane_script("TOOL_LOAD", "load", name),
            Request::UnloadLane(name) => lane_script("TOOL_UNLOAD", "unload", name),
            Request::EjectLane(name) => lane_script("LANE_UNLOAD", "eject", name),
            Request::EditLane {
                lane,
                material,
                color,
                weight,
            } => {
                save = Some(None);
                let lane = argument(&lane);
                let mut lines = Vec::new();
                if !material.is_empty() {
                    let material = argument(&material);
                    lines.push(format!("SET_MATERIAL LANE={lane} MATERIAL={material}"));
                }
                lines.push(format!("SET_COLOR LANE={lane} COLOR={color:06X}"));
                if let Some(weight) = weight {
                    lines.push(format!("SET_WEIGHT LANE={lane} WEIGHT={weight}"));
                }
                script(lines.join("\n"))
            }
            Request::MapLane(lane, tool) => script(format!(
                "SET_MAP LANE={} MAP={}",
                argument(&lane),
                argument(&tool)
            )),
            Request::SetRunout(lane, runout) => {
                save = Some(Some(tr("afc_spool_error")));
                script(format!(
                    "SET_RUNOUT LANE={} RUNOUT={}",
                    argument(&lane),
                    argument(&runout)
                ))
            }
        };
        let id = FIRST_REQUEST + self.sent;
        self.sent += 1;
        if let Some((lane, kind)) = lane {
            shared.lock().busy_lanes.push((lane.clone(), kind));
            self.lanes.push((id, lane));
        }
        if let Some(text) = save {
            self.save = Some((id, text));
        }
        call(socket, id, method, &params)
    }

    /// Takes the answer to a request. Returns whether an error still has to be shown.
    fn finished(&mut self, shared: &Shared, id: u64, error: Option<&str>) -> bool {
        if let Some(index) = self.lanes.iter().position(|(sent, _)| *sent == id) {
            let (_, lane) = self.lanes.remove(index);
            let mut state = shared.lock();
            if let Some(index) = state.busy_lanes.iter().position(|(name, _)| *name == lane) {
                state.busy_lanes.remove(index);
            }
        }
        let Some((_, text)) = self.save.take_if(|(sent, _)| *sent == id) else {
            return error.is_some();
        };
        shared.lock().save = match error {
            Some(error) => Save::Failed(text.map_or_else(|| readable(error), Into::into)),
            None => Save::Done,
        };
        false
    }
}

fn send(socket: &mut WebSocket<TcpStream>, message: Message) -> Result<(), String> {
    socket.send(message).map_err(|_| tr("e_lost").to_owned())
}

fn call(
    socket: &mut WebSocket<TcpStream>,
    id: u64,
    method: &str,
    params: &str,
) -> Result<(), String> {
    let text = format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#);
    send(socket, Message::text(text))
}

fn session(
    mut socket: WebSocket<TcpStream>,
    shared: &Shared,
    stop: &AtomicBool,
) -> Result<(), String> {
    call(&mut socket, SERVER_INFO, "server.info", "{}")?;
    call(
        &mut socket,
        PRINTER_NAME,
        "server.database.get_item",
        r#"{"namespace":"mainsail","key":"general.printername"}"#,
    )?;
    let mut requests = Requests::default();
    shared.take_requests();
    let mut last_received = Instant::now();
    let mut last_ping = Instant::now();
    let mut stack = usize::MAX;
    while !stop.load(Ordering::Relaxed) {
        for request in shared.take_requests() {
            requests.send(&mut socket, shared, request)?;
        }
        let message = match socket.read() {
            Ok(message) => message,
            Err(tungstenite::Error::Io(error))
                if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
            {
                Message::Pong(Default::default())
            }
            Err(tungstenite::Error::Capacity(_)) => {
                return Err(tr("e_large").into());
            }
            Err(_) => return Err(tr("e_lost").into()),
        };
        let now = Instant::now();
        // An empty pong is also what a read timeout looks like, so it doesn't count;
        // pings carry a payload to tell real answers apart.
        if !matches!(&message, Message::Pong(payload) if payload.is_empty()) {
            last_received = now;
        }
        if now.duration_since(last_received) > SILENCE_LIMIT {
            return Err(tr("e_silent").into());
        }
        if now.duration_since(last_ping) >= PING_INTERVAL {
            last_ping = now;
            let left = crate::stack_left();
            if left < stack {
                stack = left;
                log::info!("Moonraker client: stack {left}");
            }
            send(&mut socket, Message::Ping(vec![1].into()))?;
            // Klipper may come up without a notification reaching us.
            let waiting = {
                let mut state = shared.lock();
                let (link, printer) = state.live();
                *link == Link::Connected
                    && matches!(printer.klippy.as_str(), "startup" | "disconnected")
            };
            if waiting {
                call(&mut socket, SERVER_INFO, "server.info", "{}")?;
            }
        }
        match message {
            Message::Text(text) => handle(&mut socket, shared, &mut requests, &text)?,
            Message::Close(_) => return Err(tr("e_closed").into()),
            _ => {}
        }
    }
    let _ = socket.close(None);
    let _ = socket.flush();
    Ok(())
}

fn handle(
    socket: &mut WebSocket<TcpStream>,
    shared: &Shared,
    requests: &mut Requests,
    text: &str,
) -> Result<(), String> {
    let Ok(incoming) = serde_json::from_str::<Incoming>(text) else {
        return Ok(());
    };
    // Without Mainsail, or with Klipper down, there's just no name.
    if incoming.error.is_some() && matches!(incoming.id, Some(PRINTER_NAME | PRINTER_INFO)) {
        return Ok(());
    }
    let request = incoming.id.filter(|id| *id >= FIRST_REQUEST);
    let show_error = request.is_some_and(|id| {
        let error = incoming.error.as_ref();
        requests.finished(shared, id, error.map(|error| error.message.as_str()))
    });
    if let Some(error) = incoming.error {
        return if error.code == 401 || error.message.eq_ignore_ascii_case("unauthorized") {
            Err(tr("refused").into())
        } else {
            // Such as subscribing while Klipper restarts; the next check tries again.
            log::warn!("Moonraker request failed: {}", error.message);
            if show_error {
                shared.lock().notice = Some(readable(&error.message));
            }
            Ok(())
        };
    }
    match (incoming.id, incoming.method.as_deref()) {
        (Some(SERVER_INFO), _) => {
            let info: ServerInfo = parse(incoming.result)?;
            let connected = info.klippy_state != "disconnected";
            {
                let mut state = shared.lock();
                let (link, printer) = state.live();
                if *link != Link::Connected {
                    log::info!("connected to Moonraker, Klipper is {}", info.klippy_state);
                }
                *link = Link::Connected;
                printer.klippy = info.klippy_state;
            }
            if connected {
                call(socket, LIST_OBJECTS, "printer.objects.list", "{}")?;
                call(socket, PRINTER_INFO, "printer.info", "{}")?;
            }
        }
        (Some(PRINTER_NAME), _) => {
            let item: DatabaseItem = parse(incoming.result)?;
            let name = item
                .value
                .as_ref()
                .and_then(|value| value.as_str())
                .unwrap_or_default();
            let name = name.trim();
            if !name.is_empty() {
                shared.lock().names.mainsail = Some(name.into());
            }
        }
        (Some(PRINTER_INFO), _) => {
            let info: PrinterInfo = parse(incoming.result)?;
            if !info.hostname.is_empty() {
                shared.lock().names.hostname = Some(info.hostname);
            }
        }
        (Some(LIST_OBJECTS), _) => {
            let list: ObjectList = parse(incoming.result)?;
            shared.lock().live().1.set_objects(&list.objects);
            call(
                socket,
                SUBSCRIBE,
                "printer.objects.subscribe",
                &subscription(&list.objects),
            )?;
        }
        (Some(SUBSCRIBE), _) => {
            let subscription: Subscription = parse(incoming.result)?;
            shared.lock().live().1.apply(&subscription.status);
        }
        (None, Some("notify_status_update")) => {
            let (update, _): (Update, IgnoredAny) = parse(incoming.params)?;
            shared.lock().live().1.apply(&update);
        }
        (None, Some("notify_klippy_ready")) => call(socket, SERVER_INFO, "server.info", "{}")?,
        (None, Some(method @ ("notify_klippy_disconnected" | "notify_klippy_shutdown"))) => {
            let klippy = if method.ends_with("shutdown") {
                "shutdown"
            } else {
                "disconnected"
            };
            *shared.lock().live().1 = Printer {
                klippy: klippy.into(),
                ..Default::default()
            };
        }
        _ => {}
    }
    Ok(())
}

/// Klipper's errors arrive as the text of a Python dictionary:
/// {'error': 'WebRequestError', 'message': 'Must home axis first'}
fn readable(message: &str) -> String {
    let text = match message.split_once("'message': ") {
        Some((_, rest)) => rest.trim_end_matches('}').trim_matches(['\'', '"']),
        None => message,
    };
    text.replace("\\n", "\n").trim().to_owned()
}

fn parse<'a, T: Deserialize<'a>>(value: Option<&'a RawValue>) -> Result<T, String> {
    serde_json::from_str(value.map_or("null", RawValue::get)).map_err(|error| {
        log::warn!("unexpected Moonraker data: {error}");
        tr("e_data").into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn wait(shared: &Shared, check: impl Fn(&crate::state::State) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !check(&shared.lock()) {
            assert!(Instant::now() < deadline, "timed out: {:?}", shared.lock());
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn expect(socket: &mut WebSocket<TcpStream>, method: &str) -> serde_json::Value {
        let text = socket.read().unwrap().into_text().unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["method"], method);
        value
    }

    #[test]
    fn follows_a_printer_and_reconnects() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            for round in 0..2 {
                let mut socket = tungstenite::accept(listener.accept().unwrap().0).unwrap();
                expect(&mut socket, "server.info");
                let request = expect(&mut socket, "server.database.get_item");
                assert_eq!(request["params"]["key"], "general.printername");
                // A name set in Mainsail the first time, none the second.
                let name = if round == 0 {
                    r#"{"id":4,"result":{"namespace":"mainsail","key":"general.printername","value":"Voron 2.4"}}"#
                } else {
                    r#"{"id":4,"error":{"code":404,"message":"Key not found"}}"#
                };
                socket
                    .send(Message::text(
                        r#"{"jsonrpc":"2.0","id":1,"result":{"klippy_state":"ready","x":[1]}}"#,
                    ))
                    .unwrap();
                socket.send(Message::text(name)).unwrap();
                expect(&mut socket, "printer.objects.list");
                expect(&mut socket, "printer.info");
                socket
                    .send(Message::text(
                        r#"{"id":3,"result":{"objects":["webhooks","extruder","heater_bed","toolhead","quad_gantry_level"]}}"#,
                    ))
                    .unwrap();
                socket
                    .send(Message::text(r#"{"id":5,"result":{"hostname":"voron"}}"#))
                    .unwrap();
                let request = expect(&mut socket, "printer.objects.subscribe");
                assert!(request["params"]["objects"]["extruder"].is_array());
                assert_eq!(
                    request["params"]["objects"]["toolhead"],
                    serde_json::json!(["max_accel", "homed_axes"])
                );
                for message in [
                    r#"{"id":2,"result":{"eventtime":1.0,"status":{"webhooks":{"state":"ready"},"extruder":{"temperature":200.5,"target":210.0},"heater_bed":{},"toolhead":{"homed_axes":"xyz"}}}}"#,
                    r#"{"method":"notify_proc_stat_update","params":[{"a":1}]}"#,
                    r#"{"method":"notify_status_update","params":[{"extruder":{"temperature":201.5}},2.0]}"#,
                ] {
                    socket.send(Message::text(message)).unwrap();
                }
                if round == 1 {
                    let request = expect(&mut socket, "printer.gcode.script");
                    assert_eq!(request["params"]["script"], "TOOL_LOAD LANE=lane1");
                    let id = &request["id"];
                    socket
                        .send(Message::text(format!(
                            r#"{{"id":{id},"error":{{"code":400,"message":"{{'error': 'WebRequestError', 'message': 'Must home axis first'}}"}}}}"#
                        )))
                        .unwrap();
                    let request = expect(&mut socket, "printer.gcode.script");
                    assert_eq!(
                        request["params"]["script"],
                        "SET_MATERIAL LANE=lane1 MATERIAL=\"PA CF\"\nSET_COLOR LANE=lane1 COLOR=00FF80\nSET_WEIGHT LANE=lane1 WEIGHT=750"
                    );
                    let id = &request["id"];
                    socket
                        .send(Message::text(format!(r#"{{"id":{id},"result":"ok"}}"#)))
                        .unwrap();
                    let request = expect(&mut socket, "printer.gcode.script");
                    assert_eq!(request["params"]["script"], "G28");
                    let id = &request["id"];
                    socket
                        .send(Message::text(format!(r#"{{"id":{id},"result":"ok"}}"#)))
                        .unwrap();
                    let request = expect(&mut socket, "printer.gcode.script");
                    assert_eq!(
                        request["params"]["script"],
                        "SAVE_GCODE_STATE NAME=MOONDASH_JOG\nG21\nG91\nG1 X10 F6000\nRESTORE_GCODE_STATE NAME=MOONDASH_JOG"
                    );
                    let id = &request["id"];
                    socket
                        .send(Message::text(format!(r#"{{"id":{id},"result":"ok"}}"#)))
                        .unwrap();
                    let request = expect(&mut socket, "printer.gcode.script");
                    assert_eq!(request["params"]["script"], "QUAD_GANTRY_LEVEL");
                    let id = &request["id"];
                    socket
                        .send(Message::text(format!(r#"{{"id":{id},"result":"ok"}}"#)))
                        .unwrap();
                }
            }
        });
        let shared = Shared::default();
        let client = start(
            Endpoint::parse(&format!("127.0.0.1:{port}")).unwrap(),
            shared.clone(),
        )
        .unwrap();
        wait(&shared, |state| matches!(state.link, Link::Failed(_)));
        assert_eq!(shared.lock().printer, Printer::default());
        wait(&shared, |state| {
            state.printer.nozzle.temperature == Some(201.5)
        });
        {
            let state = shared.lock();
            assert_eq!(state.link, Link::Connected);
            assert_eq!(state.printer.nozzle.target, 210.0);
            assert_eq!(state.printer.bed.temperature, None);
            assert_eq!(state.names.hostname.as_deref(), Some("voron"));
            // The name from Mainsail wins, also over the second round without one.
            assert_eq!(state.names.best(), Some("Voron 2.4"));
            assert!(state.notice.is_none());
        }
        shared.request(Request::LoadLane("lane1".into()));
        wait(&shared, |state| state.notice.is_some());
        {
            let state = shared.lock();
            assert_eq!(state.notice.as_deref(), Some("Must home axis first"));
            assert!(state.busy_lanes.is_empty());
        }
        shared.request(Request::EditLane {
            lane: "lane1".into(),
            material: "PA CF".into(),
            color: 0x00ff80,
            weight: Some(750),
        });
        wait(&shared, |state| state.save == Save::Done);
        shared.request(Request::Home);
        shared.request(Request::Jog {
            axis: crate::printer::Axis::X,
            direction: crate::printer::JogDirection::Positive,
            step: crate::printer::JogStep::Ten,
        });
        shared.request(Request::Level(crate::printer::Leveling::QuadGantry));
        server.join().unwrap();
        drop(client);
    }
}
