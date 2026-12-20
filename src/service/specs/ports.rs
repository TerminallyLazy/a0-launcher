//! Dynamic ports are resolved once before creation, so later restarts keep
//! using the same bindings. Replacements prefer ports Docker actually used.
use super::super::{dashboard::array, error, text};
use anyhow::{Result, ensure};
use serde_json::{Map, Value, json};
use std::{
    collections::HashSet,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
};
use tokio::net::{TcpListener, UdpSocket};

fn port(s: &str) -> Option<u16> {
    let raw = s.trim();
    if raw.is_empty() {
        return Some(0);
    }
    if let Ok(n) = raw.parse::<u16>() {
        return Some(n);
    }

    // Preserve the previous Number() input syntax without passing raw tokens
    // to Docker. Every accepted form is emitted as a decimal u16.
    let radix = match raw.as_bytes() {
        [b'0', b'x' | b'X', ..] => Some(16),
        [b'0', b'o' | b'O', ..] => Some(8),
        [b'0', b'b' | b'B', ..] => Some(2),
        _ => None,
    };
    if let Some(radix) = radix {
        let digits = &raw[2..];
        if digits.starts_with('+') {
            return None;
        }
        return u16::from_str_radix(digits, radix).ok();
    }
    let n = raw.parse::<f64>().ok()?;
    (n.fract() == 0. && (0.0..=65535.).contains(&n)).then_some(n as u16)
}

fn number(v: &Value) -> u16 {
    v.as_u64()
        .and_then(|n| u16::try_from(n).ok())
        .or_else(|| v.as_str().and_then(port))
        .unwrap_or(0)
}

pub(in crate::service) fn parse_ports(input: &str) -> Result<Value> {
    let fail = |message| error("INVALID_PORT_MAPPINGS", message);
    let mut mappings = Vec::new();
    let mut seen = HashSet::new();
    for token in input
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
    {
        ensure!(mappings.len() < 12, fail("Too many port mappings."));
        let (host, container) = token
            .split_once(':')
            .ok_or_else(|| fail("Use host:container for each port mapping."))?;
        let host = port(host).ok_or_else(|| fail("Invalid host port in mapping."))?;
        let container = match container.split_once('/') {
            Some((s, proto)) if proto.eq_ignore_ascii_case("tcp") => s,
            _ => container,
        };
        let container = port(container)
            .filter(|p| *p > 0)
            .ok_or_else(|| fail("Invalid container port in mapping."))?;
        ensure!(
            seen.insert(container),
            fail("Duplicate container port mapping.")
        );
        mappings.push(
            json!({"hostPort":host,"containerPort":container,"key":format!("{container}/tcp")}),
        );
    }
    if mappings.is_empty() {
        mappings.push(json!({"hostPort":0,"containerPort":80,"key":"80/tcp"}));
    }
    Ok(Value::Array(mappings))
}

fn key(raw: &str) -> Option<(u16, String)> {
    let (raw, proto) = raw.trim().split_once('/')?;
    if !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let container = raw.parse::<u16>().ok().filter(|n| *n != 0)?;
    let proto = proto.to_ascii_lowercase();
    if !matches!(proto.as_str(), "tcp" | "udp") {
        return None;
    }
    Some((container, format!("{container}/{proto}")))
}

fn mapping_key(row: &Value) -> Option<(u16, String)> {
    let container = number(&row["containerPort"]);
    if container == 0 {
        return None;
    }
    match text(&row["key"]) {
        "" => Some((container, format!("{container}/tcp"))),
        raw => key(raw).filter(|(n, _)| *n == container),
    }
}

fn host_ip(input: &Value, fallback: &'static str) -> &'static str {
    match text(input).trim() {
        "0.0.0.0" => "0.0.0.0",
        "localhost" | "127.0.0.1" => "127.0.0.1",
        "::1" | "[::1]" => "::1",
        _ => fallback,
    }
}

fn from_bindings(bindings: &Value, live: bool) -> Vec<Value> {
    let mut mappings = Vec::new();
    let Some(table) = bindings.as_object() else {
        return mappings;
    };
    for (raw, items) in table {
        let Some((container, key)) = key(raw) else {
            continue;
        };
        let rows = array(items);
        let rows = if !live && rows.is_empty() {
            &[Value::Null]
        } else {
            rows
        };
        for row in rows {
            let host = number(&row["HostPort"]);
            if live && host == 0 {
                continue;
            }
            mappings.push(json!({"hostPort":host,"containerPort":container,"key":key,
                "hostIp":host_ip(&row["HostIp"],"127.0.0.1")}));
        }
    }
    mappings
}

pub(in crate::service) fn replacement_mappings(inspect: &Value) -> Value {
    let live = from_bindings(&inspect["NetworkSettings"]["Ports"], true);
    Value::Array(if live.is_empty() {
        from_bindings(&inspect["HostConfig"]["PortBindings"], false)
    } else {
        live
    })
}

pub(in crate::service) fn first_port(ports: &Value, key: &str) -> u16 {
    array(&ports[key])
        .iter()
        .map(|row| number(&row["HostPort"]))
        .find(|n| *n != 0)
        .unwrap_or(0)
}

async fn allocate(reserved: &mut HashSet<u16>, host: &str, udp: bool) -> Result<u16> {
    let loopback = if host == "::1" {
        IpAddr::V6(Ipv6Addr::LOCALHOST)
    } else {
        IpAddr::V4(Ipv4Addr::LOCALHOST)
    };
    let fail = || error("NO_OPEN_PORT", "Unable to find an open host port.");
    for _ in 0..50 {
        let address = if udp {
            UdpSocket::bind((loopback, 0))
                .await
                .map_err(|_| fail())?
                .local_addr()
        } else {
            TcpListener::bind((loopback, 0))
                .await
                .map_err(|_| fail())?
                .local_addr()
        }
        .map_err(|_| fail())?;
        if address.port() != 0 && reserved.insert(address.port()) {
            return Ok(address.port());
        }
    }
    Err(fail())
}

pub(in crate::service) async fn settle(mappings: &Value, options: &Value) -> Result<Value> {
    let rows = array(mappings);
    let mut reserved: HashSet<_> = array(&options["reservedHostPorts"])
        .iter()
        .map(number)
        .chain(rows.iter().map(|m| number(&m["hostPort"])))
        .collect();
    let fallback = host_ip(&options["hostIp"], "127.0.0.1");
    let mut results = Vec::new();
    for row in rows {
        let Some((container, key)) = mapping_key(row) else {
            continue;
        };
        let ip = host_ip(&row["hostIp"], fallback);
        let mut host = number(&row["hostPort"]);
        if host == 0 {
            host = allocate(&mut reserved, ip, key.ends_with("/udp")).await?;
        }
        results.push(json!({"key":key,"containerPort":container,"hostPort":host,"hostIp":ip}));
    }
    Ok(Value::Array(results))
}

pub(in crate::service) async fn settle_bindings(ports: &Value, options: &Value) -> Result<Value> {
    let mappings = Value::Array(from_bindings(ports, false));
    Ok(bindings(&settle(&mappings, options).await?))
}

pub(in crate::service) fn bindings(mappings: &Value) -> Value {
    let mut table = Map::new();
    for row in array(mappings) {
        let Some((_, key)) = mapping_key(row) else {
            continue;
        };
        let target = table.entry(key).or_insert_with(|| Value::Array(Vec::new()));
        if let Some(bindings) = target.as_array_mut() {
            bindings.push(json!({"HostPort":number(&row["hostPort"]).to_string(),
                        "HostIp":host_ip(&row["hostIp"],"127.0.0.1")}));
        }
    }
    Value::Object(table)
}

pub(in crate::service) fn exposure(mappings: &Value) -> Value {
    let ports = bindings(mappings);
    let mut exposed = json!({});
    if let Some(table) = ports.as_object() {
        for key in table.keys() {
            exposed[key] = json!({});
        }
    }
    json!({"exposedPorts":exposed,"portBindings":ports})
}

pub(in crate::service) fn preferred_ui(mappings: &Value) -> Value {
    let rows = array(mappings);
    for preferred in [80, 7860, 3000, 8080, 5000, 9000, 9001, 9002] {
        if let Some(row) = rows
            .iter()
            .find(|row| number(&row["containerPort"]) == preferred)
        {
            return row.clone();
        }
    }
    rows.iter()
        .find(|row| number(&row["containerPort"]) != 22)
        .or_else(|| rows.first())
        .cloned()
        .unwrap_or_default()
}
