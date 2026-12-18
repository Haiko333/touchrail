//! `touchrail config`: a local web page to see and edit the config.
//!
//! The page can write commands that the daemon will run, so the server only listens on
//! 127.0.0.1, every API call carries a random token, and requests naming another host
//! (DNS rebinding) or coming from another origin are refused. It stops a few seconds
//! after the page is closed.

pub mod save;

use crate::config::{self, Config};
use crate::exec::{self, Env, Exec, Plan};
use serde_json::{Value, json};
use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Request, Response, Server};

const PAGE: &str = include_str!("index.html");
const FONT: &[u8] = include_bytes!("font.woff2");
const MAX_BODY: u64 = 256 * 1024;
const TOKEN_SLOT: &str = "__TOUCHRAIL_TOKEN__";
/// The page pings every 2 s; without a ping for this long, it was closed.
const IDLE: Duration = Duration::from_secs(12);
/// Time to open the page in the first place.
const FIRST_OPEN: Duration = Duration::from_secs(180);

fn token() -> Result<String, String> {
    let mut bytes = [0u8; 24];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| format!("/dev/urandom: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Equal strings, compared in constant time so the token cannot be guessed byte by byte.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

fn header<'a>(req: &'a Request, name: &str) -> Option<&'a str> {
    req.headers()
        .iter()
        .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name))
        .map(|h| h.value.as_str())
}

/// Who may talk to the server: only this machine, under its own address.
struct Guard {
    port: u16,
    token: String,
}

impl Guard {
    // Only 127.0.0.1: "localhost" may resolve to ::1, where another program could listen.
    fn host_ok(&self, host: Option<&str>) -> bool {
        host.is_some_and(|h| h == format!("127.0.0.1:{}", self.port))
    }

    fn origin_ok(&self, origin: Option<&str>) -> bool {
        origin.is_none_or(|o| o == format!("http://127.0.0.1:{}", self.port))
    }

    fn token_ok(&self, given: Option<&str>) -> bool {
        given.is_some_and(|t| same(t, &self.token))
    }
}

/// The page words it in the user's language from the kind and the detail.
fn exec_json(e: &Exec) -> Value {
    let (kind, detail) = match e {
        Exec::Keys(k) => ("key", exec::keys_name(k)),
        Exec::Cmd(c) => ("cmd", c.clone()),
        Exec::Unavailable(why) => ("unavailable", why.clone()),
    };
    json!({ "kind": kind, "detail": detail })
}

fn plan_json(plan: &Plan) -> Value {
    let opt = |e: &Option<Exec>| e.as_ref().map(exec_json);
    json!({
        "zones": plan.zones.iter().map(|z| json!({
            "up": exec_json(&z.up), "down": exec_json(&z.down),
            "tap": opt(&z.tap), "hold": opt(&z.hold), "swipe_in": opt(&z.swipe_in),
        })).collect::<Vec<_>>(),
        "corners": plan.corners.iter().map(|c| json!({
            "tap": opt(&c.tap), "hold": opt(&c.hold), "double_tap": opt(&c.double_tap),
        })).collect::<Vec<_>>(),
    })
}

/// How every built-in action would run here, for the page's menus.
fn actions_json(env: &Env) -> Value {
    use crate::catalog::{OnceAction as O, PairAction as P};
    let pairs: serde_json::Map<String, Value> = P::ALL
        .into_iter()
        .map(|a| {
            let (up, down) = a.ways(env.desktop);
            let (up, down) = (exec::resolve(env, up), exec::resolve(env, down));
            (
                a.name().to_string(),
                json!({ "up": exec_json(&up), "down": exec_json(&down) }),
            )
        })
        .collect();
    let onces: serde_json::Map<String, Value> = O::ALL
        .into_iter()
        .map(|a| {
            let name = serde_json::to_value(a).ok();
            let name = name
                .as_ref()
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            (name, exec_json(&exec::resolve(env, a.way())))
        })
        .collect();
    json!({ "pair": pairs, "once": onces })
}

/// Apps a rail can be for: open windows first (their names are exact), then installed ones.
fn apps_json(env: &Env) -> Value {
    let open = crate::focus::open_apps(env.desktop);
    let installed = crate::focus::installed_apps()
        .into_iter()
        .filter(|a| !open.iter().any(|o| o.eq_ignore_ascii_case(&a.id)));
    let open = open
        .iter()
        .map(|id| json!({ "id": id, "name": id, "open": true }));
    let installed = installed.map(|a| json!({ "id": a.id, "name": a.name, "open": false }));
    Value::Array(open.chain(installed).collect())
}

fn state(path: &Path, env: &Env) -> Value {
    // Looking must not write anything: without a file, show the defaults; Apply creates it.
    let loaded = if path.exists() {
        config::load(path)
    } else {
        Config::parse(config::DEFAULT_CONFIG)
    };
    let (cfg, error) = match loaded {
        Ok(cfg) => (Some(cfg), None),
        Err(e) => (None, Some(e)),
    };
    let pad = cfg
        .as_ref()
        .and_then(|c| crate::device::find(c.device.as_deref()).ok().flatten())
        .map(|p| json!({ "name": p.name }));
    json!({
        "path": path,
        "config": cfg,
        "configError": error,
        "plan": cfg.as_ref().map(|c| plan_json(&Plan::new(c, env))),
        "actions": actions_json(env),
        "apps": apps_json(env),
        "env": {
            // Desktops touchrail does not know by name are left unnamed.
            "desktop": (env.desktop != crate::catalog::Desktop::Other).then(|| env.desktop.name()),
            "boundKeys": env.bound_media_keys(),
            "appRails": crate::focus::knows_focus(env.desktop),
            "fullscreen": crate::focus::knows_fullscreen(env.desktop),
        },
        "daemon": {
            "running": matches!(crate::lock(), Ok(None)),
            "service": crate::doctor::systemctl("is-active"),
        },
        "touchpad": pad,
        // Readable keyboards: none means rails cannot be ignored while typing.
        "keyboards": crate::device::keyboards().len(),
    })
}

fn respond(req: Request, status: u16, ctype: &str, body: impl Into<Vec<u8>>) {
    let mut res = Response::from_data(body.into()).with_status_code(status);
    for (k, v) in [
        ("Content-Type", ctype),
        ("Cache-Control", "no-store"),
        ("X-Content-Type-Options", "nosniff"),
        ("Referrer-Policy", "no-referrer"),
        (
            "Content-Security-Policy",
            "default-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; \
             img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        ),
    ] {
        if let Ok(h) = Header::from_bytes(k.as_bytes(), v.as_bytes()) {
            res.add_header(h);
        }
    }
    let _ = req.respond(res);
}

fn json_reply(req: Request, status: u16, v: &Value) {
    respond(req, status, "application/json", v.to_string());
}

fn read_config(req: &mut Request) -> Result<Config, String> {
    let mut body = Vec::new();
    req.as_reader()
        .take(MAX_BODY + 1)
        .read_to_end(&mut body)
        .map_err(|e| e.to_string())?;
    if body.len() as u64 > MAX_BODY {
        return Err("request too large".into());
    }
    let cfg: Config = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    cfg.validate()?;
    Ok(cfg)
}

/// A page only we can read that sends the browser to `url`, in XDG_RUNTIME_DIR.
fn write_opener(url: &str) -> Option<std::path::PathBuf> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let dir = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty())?;
    let file = std::path::Path::new(&dir).join("touchrail-config.html");
    let _ = std::fs::remove_file(&file);
    let html = format!(
        "<!doctype html><meta charset=utf-8><meta name=referrer content=no-referrer>\
         <meta http-equiv=refresh content=\"0;url={url}\"><title>touchrail config</title>"
    );
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW)
        .open(&file)
        .and_then(|mut f| f.write_all(html.as_bytes()))
        .ok()?;
    Some(file)
}

pub fn run(path: &Path) -> Result<(), String> {
    let server = Server::http("127.0.0.1:0").map_err(|e| format!("cannot start the page: {e}"))?;
    let port = server
        .server_addr()
        .to_ip()
        .map(|a| a.port())
        .ok_or("cannot read the page's port")?;
    let guard = Guard {
        port,
        token: token()?,
    };
    // Command lines are readable by every user in /proc, so the opened link only carries a
    // one-time code. Its first use swaps it for the real token, placed in the page.
    let mut nonce = Some(token()?);
    let url = format!(
        "http://127.0.0.1:{port}/?n={}",
        nonce.as_deref().unwrap_or_default()
    );
    // xdg-open and the browser get a private file's path, not the link: command lines are
    // readable by every user in /proc, files in XDG_RUNTIME_DIR only by us.
    let opener = write_opener(&url);
    println!("touchrail config: {url}");
    println!("It stops when you close the page (or press Ctrl+C).");
    if let Some(file) = &opener {
        let _ = crate::action::command("xdg-open")
            .arg(file)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
    let forget_opener = || {
        if let Some(file) = &opener {
            let _ = std::fs::remove_file(file);
        }
    };

    let mut env = exec::detect();
    // The fingers on the pad, followed from the daemon once the page first asks.
    let mut live: Option<std::sync::Arc<std::sync::Mutex<Option<String>>>> = None;
    let started = Instant::now();
    let mut last_ping: Option<Instant> = None;
    loop {
        let idle = match last_ping {
            Some(t) => t.elapsed() > IDLE,
            None => started.elapsed() > FIRST_OPEN,
        };
        if idle {
            forget_opener();
            println!("touchrail config: page closed, stopping.");
            return Ok(());
        }
        let Some(mut req) = server
            .recv_timeout(Duration::from_secs(1))
            .map_err(|e| e.to_string())?
        else {
            continue;
        };
        if !guard.host_ok(header(&req, "Host")) {
            respond(req, 403, "text/plain", "wrong host");
            continue;
        }
        let url = req.url().to_string();
        let (route, query) = url.split_once('?').unwrap_or((&url, ""));
        let method = req.method().clone();
        if method == Method::Get && route == "/" {
            let given = query.split('&').find_map(|kv| kv.strip_prefix("n="));
            let fresh = matches!((given, &nonce), (Some(g), Some(n)) if same(g, n));
            // The page itself holds nothing secret; only the first visit gets the token.
            let page = if fresh {
                nonce = None;
                forget_opener();
                last_ping = Some(Instant::now());
                PAGE.replace(TOKEN_SLOT, &guard.token)
            } else {
                PAGE.replace(TOKEN_SLOT, "")
            };
            respond(req, 200, "text/html; charset=utf-8", page);
            continue;
        }
        if method == Method::Get && route == "/font.woff2" {
            respond(req, 200, "font/woff2", FONT);
            continue;
        }
        let api_ok = guard.token_ok(header(&req, "X-Touchrail-Token"))
            && guard.origin_ok(header(&req, "Origin"))
            && (method == Method::Get
                || header(&req, "Content-Type").is_some_and(|c| c.starts_with("application/json")));
        if !api_ok {
            respond(req, 403, "text/plain", "forbidden");
            continue;
        }
        last_ping = Some(Instant::now());
        match (method, route) {
            (Method::Get, "/api/state") => json_reply(req, 200, &state(path, &env)),
            (Method::Get, "/api/live") => {
                let latest = live.get_or_insert_with(|| {
                    let latest = std::sync::Arc::default();
                    crate::live::follow(std::sync::Arc::clone(&latest));
                    latest
                });
                let line = latest.lock().unwrap_or_else(|e| e.into_inner()).clone();
                // `null` when the daemon is not running: the page then draws no finger.
                let v = line.and_then(|l| serde_json::from_str::<Value>(&l).ok());
                json_reply(req, 200, &json!({ "live": v }));
            }
            (Method::Post, "/api/ping") => respond(req, 204, "text/plain", ""),
            (Method::Post, "/api/check") => match read_config(&mut req) {
                Ok(cfg) => json_reply(
                    req,
                    200,
                    &json!({ "ok": true, "plan": plan_json(&Plan::new(&cfg, &env)) }),
                ),
                Err(e) => json_reply(req, 200, &json!({ "ok": false, "error": e })),
            },
            (Method::Post, "/api/apply") => {
                let result = read_config(&mut req).and_then(|cfg| save::write(path, &cfg));
                match result {
                    Ok(()) => {
                        let reloaded = save::reload_daemon();
                        env = exec::detect();
                        json_reply(
                            req,
                            200,
                            &json!({ "ok": true, "reloaded": reloaded, "state": state(path, &env) }),
                        );
                    }
                    Err(e) => json_reply(req, 200, &json!({ "ok": false, "error": e })),
                }
            }
            _ => respond(req, 404, "text/plain", "not found"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard() -> Guard {
        Guard {
            port: 4242,
            token: "a1b2".into(),
        }
    }

    #[test]
    fn only_this_machine_under_its_own_address() {
        let g = guard();
        assert!(g.host_ok(Some("127.0.0.1:4242")));
        assert!(
            !g.host_ok(Some("localhost:4242")),
            "may be ::1, another listener"
        );
        assert!(!g.host_ok(Some("evil.example:4242")), "DNS rebinding");
        assert!(!g.host_ok(Some("127.0.0.1:80")) && !g.host_ok(None));
    }

    #[test]
    fn other_sites_cannot_call_the_api() {
        let g = guard();
        assert!(g.origin_ok(None) && g.origin_ok(Some("http://127.0.0.1:4242")));
        assert!(!g.origin_ok(Some("https://evil.example")));
        assert!(!g.origin_ok(Some("http://127.0.0.1:4243")));
    }

    #[test]
    fn token_must_match_exactly() {
        let g = guard();
        assert!(g.token_ok(Some("a1b2")));
        assert!(!g.token_ok(Some("a1b3")) && !g.token_ok(Some("a1b")) && !g.token_ok(None));
    }

    #[test]
    fn the_page_has_one_slot_for_the_token() {
        assert_eq!(PAGE.matches(TOKEN_SLOT).count(), 1);
    }

    #[test]
    fn tokens_are_random_and_long() {
        let (a, b) = (token().unwrap(), token().unwrap());
        assert_eq!(a.len(), 48);
        assert_ne!(a, b);
    }
}
