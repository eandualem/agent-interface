//! A page reached over a browser endpoint Agent Interface Core gives the owner,
//! `ws://127.0.0.1:<port>/devtools/browser/<token>`. Core's proxy serves
//! no `/json/*` listing and no page endpoint, so the client lists the
//! browser's pages with `Target.getTargets` and attaches to one with
//! `Target.attachToTarget` in flat mode: Chrome then answers and sends the
//! page's events on the same connection, each marked with the attachment's
//! session, and the client marks every message to the page with it.

use std::time::Instant;

use serde_json::Value;
use tungstenite::Message;

use super::{ANSWER, Connected, Found, IDLE, Line, Over, first_page, found, local, sizes};

/// The port and path of a browser endpoint on this machine's loopback, with
/// a token that can lead nowhere else, such as Chrome's hyphenated browser
/// id; none for any other address.
pub(crate) fn parse(endpoint: &str) -> Option<(u16, &str)> {
    let rest = endpoint.strip_prefix("ws://127.0.0.1:")?;
    let (port, path) = rest.split_once('/')?;
    let token = path.strip_prefix("devtools/browser/")?;
    let port = port.parse().ok()?;
    (!token.is_empty()
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'))
    .then_some((port, &rest[rest.len() - path.len() - 1..]))
}

/// Connect to `endpoint` and attach to the page `hint`, else its first page;
/// with `strict`, to `hint` only, which is [`Found::Gone`] once the browser
/// no longer lists it.
pub(super) fn attach(endpoint: &str, hint: Option<&str>, strict: bool) -> Found {
    match connect(endpoint, hint, strict) {
        Some(Ok(connected)) => Found::Connected(Box::new(connected)),
        Some(Err(Gone)) => Found::Gone,
        None => Found::Unreachable,
    }
}

/// The page named strictly is not listed.
struct Gone;

fn connect(endpoint: &str, hint: Option<&str>, strict: bool) -> Option<Result<Connected, Gone>> {
    let (port, path) = parse(endpoint)?;
    let stream = local(port)?;
    stream.set_nodelay(true).ok()?;
    let url = format!("ws://127.0.0.1:{port}{path}");
    let (mut socket, _) =
        tungstenite::client::client_with_config(url, Line::new(stream), Some(sizes())).ok()?;
    socket.get_ref().stream.set_read_timeout(Some(IDLE)).ok()?;
    let until = Instant::now() + ANSWER;
    let mut ask = |id: u64, method: &str, params: Value| {
        let message = serde_json::json!({"id": id, "method": method, "params": params});
        socket.send(Message::text(message.to_string())).ok()?;
        loop {
            if Instant::now() >= until {
                return None;
            }
            match socket.read() {
                Ok(Message::Text(text)) => {
                    let answer: Value = serde_json::from_str(&text).ok()?;
                    if answer.get("id").and_then(Value::as_u64) == Some(id)
                        && answer.get("sessionId").is_none()
                    {
                        return answer.get("result").cloned();
                    }
                }
                Ok(Message::Close(_)) => return None,
                Ok(_) => {}
                Err(tungstenite::Error::Io(error))
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(_) => return None,
            }
        }
    };
    let listed = pages(&ask(1, "Target.getTargets", serde_json::json!({}))?)?;
    let listed_hint = hint
        .filter(|hint| found(&listed, hint).is_some())
        .map(str::to_owned);
    let target = match listed_hint {
        Some(target) => target,
        None if strict => return Some(Err(Gone)),
        None => first_page(&listed)?,
    };
    let attached = ask(
        2,
        "Target.attachToTarget",
        serde_json::json!({"targetId": target, "flatten": true}),
    )?;
    let session = attached
        .get("sessionId")?
        .as_str()
        .filter(|session| !session.is_empty())?
        .to_owned();
    Some(Ok(Connected {
        socket,
        over: Over::Browser { session },
        target,
    }))
}

/// The pages in an answer to `Target.getTargets`, as `/json/list` names
/// their fields: a worker or frame is never watched, even when named.
fn pages(result: &Value) -> Option<Vec<Value>> {
    let infos = result.get("targetInfos")?.as_array()?;
    Some(
        infos
            .iter()
            .filter(|info| info.get("type").and_then(Value::as_str) == Some("page"))
            .map(|info| {
                serde_json::json!({
                    "id": info.get("targetId"),
                    "type": info.get("type"),
                    "url": info.get("url"),
                    "title": info.get("title"),
                })
            })
            .collect(),
    )
}

/// Where a message from Chrome belongs.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Routed {
    /// It is the page's: an answer or event in its session, or any message
    /// on the page's own endpoint.
    Page,
    /// The browser's answer to a listing: the page's address and title.
    Listed(Option<String>, Option<String>),
    /// The page closed or its attachment ended.
    Detached,
    /// Anything else the browser sends.
    Other,
}

/// Where `text` belongs, on a connection in the page's `session` (none on
/// the page's own endpoint) to the page `target`, with `listing` the id of
/// a listing awaiting its answer.
pub(super) fn route(
    text: &str,
    session: Option<&str>,
    target: &str,
    listing: Option<u64>,
) -> Routed {
    let Some(session) = session else {
        return Routed::Page;
    };
    let Ok(message) = serde_json::from_str::<Value>(text) else {
        return Routed::Other;
    };
    match message.get("sessionId").and_then(Value::as_str) {
        Some(own) if own == session => return Routed::Page,
        Some(_) => return Routed::Other,
        None => {}
    }
    let id = message.get("id").and_then(Value::as_u64);
    if listing.is_some() && id == listing {
        if message.get("error").is_some() {
            // The page is no longer there to list.
            return Routed::Detached;
        }
        let info = &message["result"]["targetInfo"];
        let text = |key: &str| {
            info.get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_owned)
        };
        return Routed::Listed(text("url"), text("title"));
    }
    if id.is_some() && message.get("error").is_some() {
        // Chrome refuses a request in a session it no longer holds without
        // naming the session: the page's request was refused.
        return Routed::Page;
    }
    let params = &message["params"];
    match message.get("method").and_then(Value::as_str) {
        Some("Target.detachedFromTarget")
            if params.get("sessionId").and_then(Value::as_str) == Some(session) =>
        {
            Routed::Detached
        }
        Some("Target.targetDestroyed")
            if params.get("targetId").and_then(Value::as_str) == Some(target) =>
        {
            Routed::Detached
        }
        _ => Routed::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_loopback_browser_endpoint_with_a_plain_token_is_used() {
        assert_eq!(
            parse("ws://127.0.0.1:53188/devtools/browser/9b3e07c1"),
            Some((53188, "/devtools/browser/9b3e07c1"))
        );
        // Chrome names its browser with a hyphenated id.
        assert_eq!(
            parse("ws://127.0.0.1:53121/devtools/browser/6a1f0b2c-7d3e-4f59-8a1b-2c3d4e5f6a7b"),
            Some((
                53121,
                "/devtools/browser/6a1f0b2c-7d3e-4f59-8a1b-2c3d4e5f6a7b"
            ))
        );
        for refused in [
            "ws://10.0.0.2:53188/devtools/browser/x",
            "ws://127.0.0.1:53188/devtools/page/x",
            "ws://127.0.0.1:53188/devtools/browser/",
            "ws://127.0.0.1:53188/devtools/browser/../json/list",
            "ws://127.0.0.1:port/devtools/browser/x",
            "wss://127.0.0.1:53188/devtools/browser/x",
            "ws://localhost:53188/devtools/browser/x",
            "ws://127.0.0.1:53188/devtools/browser/x?y",
        ] {
            assert_eq!(parse(refused), None, "{refused}");
        }
    }

    /// The endpoint of a browser with the pages A and B and a worker, which
    /// sends `event` once a client has attached.
    fn browser(event: &'static str) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut socket) = tungstenite::accept(stream.unwrap()) else {
                    continue;
                };
                while let Ok(Message::Text(text)) = socket.read() {
                    let asked: Value = serde_json::from_str(&text).unwrap();
                    let result = match asked["method"].as_str() {
                        Some("Target.getTargets") => serde_json::json!({"targetInfos": [
                            {"targetId": "A", "type": "page"},
                            {"targetId": "W", "type": "service_worker"},
                            {"targetId": "B", "type": "page"},
                        ]}),
                        _ => serde_json::json!({"sessionId": "S"}),
                    };
                    let answer = serde_json::json!({"id": asked["id"], "result": result});
                    let _ = socket.send(Message::text(answer.to_string()));
                    if asked["method"] == "Target.attachToTarget" && !event.is_empty() {
                        let _ = socket.send(Message::text(event));
                    }
                }
            }
        });
        format!("ws://127.0.0.1:{port}/devtools/browser/test")
    }

    #[test]
    fn a_frame_larger_than_16_mib_arrives() {
        let large = "x".repeat((16 << 20) + 1).leak();
        let Found::Connected(mut connected) = attach(&browser(large), None, false) else {
            panic!("the fake browser is reachable");
        };
        let until = Instant::now() + std::time::Duration::from_secs(10);
        let came = loop {
            match connected.socket.read() {
                Err(tungstenite::Error::Io(_)) if Instant::now() < until => {}
                came => break came.unwrap(),
            }
        };
        assert_eq!(came.len(), large.len());
    }

    #[test]
    fn a_page_named_strictly_is_never_swapped_for_another() {
        let endpoint = browser("");
        let target = |hint, strict| match attach(&endpoint, hint, strict) {
            Found::Connected(connected) => Some(connected.target),
            Found::Gone => None,
            Found::Unreachable => panic!("the fake browser is reachable"),
        };
        assert_eq!(target(Some("B"), true), Some("B".to_owned()));
        assert_eq!(target(Some("GONE"), true), None);
        assert_eq!(target(Some("W"), true), None, "a worker is no page");
        assert_eq!(target(Some("GONE"), false), Some("A".to_owned()));
    }
}
