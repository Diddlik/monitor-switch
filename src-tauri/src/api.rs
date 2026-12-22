//! Lokale HTTP-API. Der Vertrag steht in `docs/api.md`.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use tiny_http::{Method, Request, Server, StatusCode};

use crate::app_core::Core;
use crate::desktop::DesktopAccess;
use crate::monitor::{MonitorAccess, MonitorError};

const PREFIX: &str = "/api/v1";
const MAX_BODY: u64 = 16 * 1024;
const WORKERS: usize = 4;
const BIND_RETRIES: u32 = 10;
const BIND_PAUSE: Duration = Duration::from_millis(50);

/// Wird nach jeder Änderung aufgerufen, damit Fenster und Tray sie zeigen.
pub type Changed = Arc<dyn Fn() + Send + Sync>;

pub struct ApiServer {
    server: Arc<Server>,
    workers: Vec<JoinHandle<()>>,
}

impl ApiServer {
    pub fn start<A, D>(core: Arc<Core<A, D>>, port: u16, changed: Changed) -> Result<Self, String>
    where
        A: MonitorAccess + 'static,
        D: DesktopAccess + 'static,
    {
        // Nur 127.0.0.1: Aus dem Netzwerk ist die API nicht erreichbar.
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let server = Arc::new(bind(address)?);
        let workers = (0..WORKERS)
            .map(|_| {
                let (server, core) = (Arc::clone(&server), Arc::clone(&core));
                let changed = Arc::clone(&changed);
                std::thread::spawn(move || {
                    // `unblock` beim Beenden liefert einen Fehler und endet die Schleife.
                    while let Ok(request) = server.recv() {
                        respond(request, &core, &changed);
                    }
                })
            })
            .collect();
        Ok(Self { server, workers })
    }

    #[cfg(test)]
    fn port(&self) -> u16 {
        self.server.server_addr().to_ip().unwrap().port()
    }
}

impl Drop for ApiServer {
    fn drop(&mut self) {
        for _ in &self.workers {
            self.server.unblock();
        }
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

/// Ein gerade beendeter Server gibt den Port erst kurz danach frei.
fn bind(address: SocketAddr) -> Result<Server, String> {
    let mut attempt = 0;
    loop {
        match Server::http(address) {
            Ok(server) => return Ok(server),
            Err(error) if attempt == BIND_RETRIES => return Err(error.to_string()),
            Err(_) => attempt += 1,
        }
        std::thread::sleep(BIND_PAUSE);
    }
}

struct Failure {
    status: u16,
    code: &'static str,
    message: String,
}

impl Failure {
    fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }
}

impl From<MonitorError> for Failure {
    fn from(error: MonitorError) -> Self {
        let status = match error {
            MonitorError::InvalidValue(_) => 400,
            MonitorError::NotFound(_) => 404,
            MonitorError::LastActiveMonitor | MonitorError::NotSupported(_) => 409,
            MonitorError::MonitorUnreachable(_)
            | MonitorError::InputNotConfirmed { .. }
            | MonitorError::NoNvapi(_) => 503,
            MonitorError::Enumeration(_) | MonitorError::Desktop(_) | MonitorError::Settings(_) => {
                500
            }
        };
        Self::new(status, error.code(), error.to_string())
    }
}

type Reply = Result<Value, Failure>;

fn respond<A: MonitorAccess, D: DesktopAccess>(
    mut request: Request,
    core: &Core<A, D>,
    changed: &Changed,
) {
    let (status, body) = match handle(&mut request, core, changed) {
        Ok(value) => (200, value),
        Err(f) => (
            f.status,
            json!({ "error": { "code": f.code, "message": f.message } }),
        ),
    };
    let _ = send(request, status, &body.to_string());
}

/// Schließt die Verbindung nach jeder Antwort. `tiny_http` hielte sie sonst offen,
/// und nach einem Neustart der API bliebe die nächste Anfrage darüber ohne Antwort.
/// Den Kopf `Connection` lässt es nicht setzen, deshalb wird von Hand geschrieben.
fn send(request: Request, status: u16, body: &str) -> std::io::Result<()> {
    let reason = StatusCode(status).default_reason_phrase();
    let mut writer = request.into_writer();
    write!(
        writer,
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: application/json; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    )?;
    writer.flush()
}

fn header<'a>(request: &'a Request, name: &'static str) -> Option<&'a str> {
    request
        .headers()
        .iter()
        .find(|h| h.field.equiv(name))
        .map(|h| h.value.as_str())
}

/// Vergleicht ohne vorzeitigen Abbruch, damit die Dauer nichts verrät.
fn same_key(given: &str, expected: &str) -> bool {
    given.len() == expected.len()
        && given
            .bytes()
            .zip(expected.bytes())
            .fold(0, |diff, (a, b)| diff | (a ^ b))
            == 0
}

fn body<T: for<'de> Deserialize<'de>>(request: &mut Request) -> Result<T, Failure> {
    let mut bytes = Vec::new();
    request
        .as_reader()
        .take(MAX_BODY + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| Failure::new(400, "invalid_value", e.to_string()))?;
    if bytes.len() as u64 > MAX_BODY {
        return Err(Failure::new(400, "invalid_value", "body too large"));
    }
    serde_json::from_slice(&bytes).map_err(|e| Failure::new(400, "invalid_value", e.to_string()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MonitorPatch {
    input: Option<u8>,
    brightness: Option<u16>,
    contrast: Option<u16>,
    volume: Option<u16>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DesktopBody {
    active: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AutomationBody {
    paused: bool,
}

fn handle<A: MonitorAccess, D: DesktopAccess>(
    request: &mut Request,
    core: &Core<A, D>,
    changed: &Changed,
) -> Reply {
    // Schützt vor Webseiten, die einen eigenen Namen auf 127.0.0.1 zeigen lassen.
    let host = header(request, "Host").unwrap_or_default();
    let host = host.rsplit_once(':').map_or(host, |(name, _)| name);
    if host != "127.0.0.1" && !host.eq_ignore_ascii_case("localhost") {
        return Err(Failure::new(403, "forbidden_host", "host not allowed"));
    }
    let key = core.settings.get().api.key;
    let given = header(request, "Authorization").and_then(|v| v.strip_prefix("Bearer "));
    if key.is_empty() || !given.is_some_and(|given| same_key(given, &key)) {
        return Err(Failure::new(401, "unauthorized", "missing or wrong key"));
    }

    let method = request.method().clone();
    let url = request.url().to_string();
    let path = url.split('?').next().unwrap_or_default();
    let unknown = || Failure::new(404, "not_found", "unknown path");
    let path = path.strip_prefix(PREFIX).ok_or_else(unknown)?;
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();

    match (&method, parts.as_slice()) {
        (Method::Get, ["monitors"]) => monitors(core),
        (Method::Get, ["monitors", id]) => monitor(core, id),
        (Method::Patch, ["monitors", id]) => {
            let patch: MonitorPatch = body(request)?;
            let result = apply_patch(core, id, &patch);
            changed();
            result?;
            monitor(core, id)
        }
        (Method::Put, ["monitors", id, "desktop"]) => {
            let DesktopBody { active } = body(request)?;
            let result = core.run(|core| core.set_desktop_active(id, active));
            changed();
            result?;
            monitor(core, id)
        }
        (Method::Post, ["desktop", "activate-all"]) => {
            let result = core.run(|core| core.desktop.activate_all());
            changed();
            result?;
            monitors(core)
        }
        (Method::Get, ["automation"]) => Ok(json!({ "paused": core.automation.is_paused() })),
        (Method::Put, ["automation"]) => {
            let AutomationBody { paused } = body(request)?;
            core.automation.set_paused(paused);
            changed();
            Ok(json!({ "paused": core.automation.is_paused() }))
        }
        (
            _,
            ["monitors"]
            | ["monitors", _]
            | ["monitors", _, "desktop"]
            | ["desktop", "activate-all"]
            | ["automation"],
        ) => Err(Failure::new(
            405,
            "method_not_allowed",
            "method not allowed for this path",
        )),
        _ => Err(unknown()),
    }
}

fn monitors<A: MonitorAccess, D: DesktopAccess>(core: &Core<A, D>) -> Reply {
    Ok(json!(core.run(|core| core.read_monitors())?))
}

fn monitor<A: MonitorAccess, D: DesktopAccess>(core: &Core<A, D>, id: &str) -> Reply {
    core.run(|core| core.read_monitors())?
        .into_iter()
        .find(|m| m.id == id)
        .map(|m| json!(m))
        .ok_or_else(|| Failure::new(404, "not_found", format!("monitor not found: {id}")))
}

/// Prüft erst alle Werte und schreibt dann. Der Eingang kommt zuletzt, weil
/// der Monitor direkt danach kurz nicht antwortet.
fn apply_patch<A: MonitorAccess, D: DesktopAccess>(
    core: &Core<A, D>,
    id: &str,
    patch: &MonitorPatch,
) -> Result<(), Failure> {
    let values = [patch.brightness, patch.contrast, patch.volume];
    if patch.input.is_none() && values.iter().all(Option::is_none) {
        return Err(Failure::new(400, "invalid_value", "nothing to change"));
    }
    if values.iter().flatten().any(|v| *v > 100) {
        return Err(Failure::new(
            400,
            "invalid_value",
            "values go from 0 to 100",
        ));
    }
    core.run(|core| {
        if let Some(input) = patch.input {
            core.monitors.check_input(id, input)?;
        }
        if let Some(value) = patch.brightness {
            core.monitors.set_brightness(id, value)?;
        }
        if let Some(value) = patch.contrast {
            core.monitors.set_contrast(id, value)?;
        }
        if let Some(value) = patch.volume {
            core.monitors.set_volume(id, value)?;
        }
        if let Some(input) = patch.input {
            core.set_input(id, input)?;
        }
        Ok::<_, MonitorError>(())
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_core::tests::Bench;
    use std::net::TcpStream;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct Client {
        bench: Bench,
        server: ApiServer,
        key: String,
        changes: Arc<AtomicU32>,
    }

    impl Client {
        fn new() -> Self {
            let bench = Bench::new(0x0F);
            let changes = Arc::new(AtomicU32::new(0));
            let counter = Arc::clone(&changes);
            let changed: Changed = Arc::new(move || {
                counter.fetch_add(1, Ordering::SeqCst);
            });
            let server = ApiServer::start(Arc::clone(&bench.core), 0, changed).unwrap();
            let key = bench.core.settings.get().api.key;
            Self {
                bench,
                server,
                key,
                changes,
            }
        }

        fn raw(&self, method: &str, path: &str, headers: &str, body: &str) -> (u16, Value) {
            let mut stream = TcpStream::connect(("127.0.0.1", self.server.port())).unwrap();
            write!(
                stream,
                "{method} {path} HTTP/1.1\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            let mut text = String::new();
            stream.read_to_string(&mut text).unwrap();
            assert!(!text.to_lowercase().contains("access-control"));
            assert!(text.contains("\r\nConnection: close\r\n"));
            let status = text.split(' ').nth(1).unwrap().parse().unwrap();
            let json = text.split("\r\n\r\n").nth(1).unwrap();
            let start = json.find(['{', '[']).unwrap();
            let end = json.rfind(['}', ']']).unwrap();
            (status, serde_json::from_str(&json[start..=end]).unwrap())
        }

        fn call(&self, method: &str, path: &str, body: &str) -> (u16, Value) {
            let headers = format!(
                "Host: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\n",
                self.server.port(),
                self.key
            );
            self.raw(method, &format!("{PREFIX}{path}"), &headers, body)
        }

        fn error(&self, method: &str, path: &str, body: &str) -> (u16, String) {
            let (status, json) = self.call(method, path, body);
            assert!(json["error"]["message"].is_string());
            (status, json["error"]["code"].as_str().unwrap().to_string())
        }
    }

    #[test]
    fn requires_key_and_local_host() {
        let c = Client::new();
        let path = "/api/v1/monitors";
        let (status, json) = c.raw("GET", path, "Host: localhost\r\n", "");
        assert_eq!(
            (status, &json["error"]["code"]),
            (401, &json!("unauthorized"))
        );
        let wrong = "Host: localhost\r\nAuthorization: Bearer wrong\r\n";
        assert_eq!(c.raw("GET", path, wrong, "").0, 401);
        for host in [
            "Host: evil.example\r\n",
            "Host: 127.0.0.1.evil.example\r\n",
            "",
        ] {
            let headers = format!("{host}Authorization: Bearer {}\r\n", c.key);
            let (status, json) = c.raw("GET", path, &headers, "");
            assert_eq!(
                (status, &json["error"]["code"]),
                (403, &json!("forbidden_host"))
            );
        }
        let good = format!("Host: LOCALHOST:1\r\nAuthorization: Bearer {}\r\n", c.key);
        assert_eq!(c.raw("GET", path, &good, "").0, 200);
    }

    #[test]
    fn renewed_key_works_at_once() {
        let mut c = Client::new();
        let new = c.bench.core.settings.renew_key().unwrap().api.key;
        assert_eq!(c.call("GET", "/automation", "").0, 401);
        c.key = new;
        assert_eq!(c.call("GET", "/automation", "").0, 200);
    }

    #[test]
    fn lists_monitors_as_documented() {
        let c = Client::new();
        let (status, list) = c.call("GET", "/monitors", "");
        assert_eq!((status, list.as_array().unwrap().len()), (200, 2));
        let (status, msi) = c.call("GET", "/monitors/MSI3CD7", "");
        assert_eq!(status, 200);
        assert_eq!(msi["name"], "MPG271QX OLED");
        assert_eq!(msi["desktopActive"], true);
        assert_eq!(msi["input"], json!({"code": 15, "name": "DisplayPort"}));
        assert_eq!(
            msi["inputs"][1],
            json!({"code": 16, "name": "USB-C", "isPc": false})
        );
        assert_eq!(msi["inputs"][0]["isPc"], true);
        assert_eq!(msi["refreshRateHz"], 360.0);
        assert!(msi["usageHours"].is_null());
        assert_eq!(c.changes.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn switching_the_input_applies_the_rule() {
        let c = Client::new();
        let (status, msi) = c.call(
            "PATCH",
            "/monitors/MSI3CD7",
            r#"{"input":16,"brightness":30}"#,
        );
        assert_eq!(status, 200);
        assert_eq!(msi["input"]["code"], 16);
        assert_eq!(msi["brightness"], 30);
        assert_eq!(msi["desktopActive"], false);
        assert_eq!(c.changes.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn invalid_values_change_nothing() {
        let c = Client::new();
        for body in [
            r#"{"brightness":101}"#,
            r#"{"brightness":-1}"#,
            r#"{"brightness":20,"input":1}"#,
            r#"{"unknown":1}"#,
            "{}",
            "broken",
            "",
        ] {
            let error = c.error("PATCH", "/monitors/MSI3CD7", body);
            assert_eq!(error, (400, "invalid_value".to_string()), "{body}");
        }
        let long = format!(r#"{{"brightness":{}1}}"#, " ".repeat(20_000));
        assert_eq!(c.error("PATCH", "/monitors/MSI3CD7", &long).0, 400);
        assert_eq!(c.call("GET", "/monitors/MSI3CD7", "").1["brightness"], 10);
    }

    #[test]
    fn unknown_things_are_not_found() {
        let c = Client::new();
        let not_found = (404, "not_found".to_string());
        assert_eq!(c.error("GET", "/monitors/XXX", ""), not_found);
        assert_eq!(
            c.error("PATCH", "/monitors/XXX", r#"{"volume":1}"#),
            not_found
        );
        assert_eq!(c.error("GET", "/nothing", ""), not_found);
        assert_eq!(
            c.error("DELETE", "/monitors", ""),
            (405, "method_not_allowed".to_string())
        );
    }

    #[test]
    fn turns_monitors_off_and_on_but_never_the_last_one() {
        let c = Client::new();
        let (status, msi) = c.call("PUT", "/monitors/MSI3CD7/desktop", r#"{"active":false}"#);
        assert_eq!((status, &msi["desktopActive"]), (200, &json!(false)));
        assert!(msi["refreshRateHz"].is_null());
        assert_eq!(
            c.error("PUT", "/monitors/GSM9E80/desktop", r#"{"active":false}"#),
            (409, "last_active_monitor".to_string())
        );
        let (status, list) = c.call("POST", "/desktop/activate-all", "");
        assert_eq!(status, 200);
        assert!(list
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["desktopActive"] == true));
    }

    #[test]
    fn pauses_the_automation() {
        let c = Client::new();
        assert_eq!(c.call("GET", "/automation", "").1, json!({"paused": false}));
        let (status, json) = c.call("PUT", "/automation", r#"{"paused":true}"#);
        assert_eq!((status, json), (200, json!({"paused": true})));
        assert!(c.bench.core.automation.is_paused());
    }

    #[test]
    fn silent_monitor_is_reported() {
        let c = Client::new();
        c.bench.show(None);
        assert_eq!(
            c.error("PATCH", "/monitors/MSI3CD7", r#"{"input":16}"#),
            (503, "monitor_unreachable".to_string())
        );
        assert_eq!(c.call("GET", "/monitors/MSI3CD7", "").1["reachable"], false);
    }

    #[test]
    fn busy_port_is_an_error_and_a_stopped_server_frees_it() {
        let c = Client::new();
        let port = c.server.port();
        let changed: Changed = Arc::new(|| {});
        let core = Arc::clone(&c.bench.core);
        assert!(ApiServer::start(Arc::clone(&core), port, Arc::clone(&changed)).is_err());
        drop(c.server);
        assert!(ApiServer::start(core, port, changed).is_ok());
    }
}
