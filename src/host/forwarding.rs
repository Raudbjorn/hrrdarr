//! Native bounded reverse-proxy trust. No client admission or authentication.
use super::{MAX_LIST_BYTES, parse_authority};
use axum::extract::{ConnectInfo, Request};
use ipnet::IpNet;
use serde::Serialize;
use std::{
    collections::BTreeSet,
    net::{IpAddr, SocketAddr},
};

const MAX_NETWORKS: usize = 64;
const MAX_HOPS: usize = 16;
const MAX_HEADER_BYTES: usize = 8192;
const HEADERS: [&str; 3] = ["x-forwarded-for", "x-forwarded-host", "x-forwarded-proto"];

/// Effective attributes for consumers. The socket peer is never overwritten by a header.
#[derive(Clone, Debug, Serialize)]
pub struct EffectiveRequestContext {
    pub transport_peer: Option<SocketAddr>,
    pub client_ip: Option<IpAddr>,
    pub scheme: String,
    pub authority: Option<String>,
    pub forwarded_hops: usize,
    #[serde(skip)]
    pub(crate) trusted_peer: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct TrustedNetworks(Vec<IpNet>);
impl TrustedNetworks {
    pub(super) fn parse(value: Option<&str>) -> Result<Self, &'static str> {
        let value = value.unwrap_or("");
        if value.len() > MAX_LIST_BYTES {
            return Err("trusted_networks_limit_exceeded");
        }
        if value.bytes().any(|b| b.is_ascii_control()) {
            return Err("invalid_trusted_network");
        }
        let mut networks = BTreeSet::new();
        if !value.trim_matches(' ').is_empty() {
            for (index, entry) in value.split(',').enumerate() {
                if index >= MAX_NETWORKS {
                    return Err("trusted_networks_limit_exceeded");
                }
                let entry = entry.trim_matches(' ');
                let network = if entry.contains('/') {
                    entry
                        .parse::<IpNet>()
                        .map_err(|_| "invalid_trusted_network")?
                } else {
                    IpNet::from(
                        entry
                            .parse::<IpAddr>()
                            .map_err(|_| "invalid_trusted_network")?,
                    )
                };
                let network = match network.addr() {
                    IpAddr::V6(address) if address.to_ipv4_mapped().is_some() => {
                        let prefix = network
                            .prefix_len()
                            .checked_sub(96)
                            .ok_or("invalid_trusted_network")?;
                        IpNet::new(normalize_ip(IpAddr::V6(address)), prefix)
                            .map_err(|_| "invalid_trusted_network")?
                    }
                    _ => network,
                };
                networks.insert(network.trunc());
            }
        }
        Ok(Self(networks.into_iter().collect()))
    }
    pub(super) fn enabled(&self) -> bool {
        !self.0.is_empty()
    }
    pub(super) fn probe_peer(&self) -> Option<IpAddr> {
        self.0.first().map(|network| network.addr())
    }
    pub(super) fn strings(&self) -> Vec<String> {
        self.0.iter().map(ToString::to_string).collect()
    }
    fn trusts(&self, ip: IpAddr) -> bool {
        let ip = normalize_ip(ip);
        self.0.iter().any(|network| network.contains(&ip))
    }

    pub(super) fn resolve(
        &self,
        request: &mut Request,
        authority: Option<String>,
        native_tls: bool,
    ) -> Result<EffectiveRequestContext, &'static str> {
        let peer = request
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map(|peer| peer.0);
        let mut context = EffectiveRequestContext {
            transport_peer: peer,
            client_ip: peer.map(|peer| normalize_ip(peer.ip())),
            scheme: if native_tls { "https" } else { "http" }.into(),
            authority,
            forwarded_hops: 0,
            trusted_peer: false,
        };
        if !self.enabled() {
            return Ok(context);
        }
        let peer = peer.ok_or("transport_peer_unavailable")?;
        if self.trusts(peer.ip()) {
            context.trusted_peer = true;
            self.apply_headers(request, &mut context)?;
        }
        // Consumers use the typed context, never an attacker-controlled unconsumed prefix.
        // Original-* headers are not a source of authority and are not synthesized here.
        let untrusted_headers: Vec<_> = request
            .headers()
            .keys()
            .filter(|name| {
                let name = name.as_str();
                name == "forwarded"
                    || name.starts_with("x-forwarded-")
                    || name.starts_with("x-original-")
            })
            .cloned()
            .collect();
        for name in untrusted_headers {
            request.headers_mut().remove(name);
        }
        Ok(context)
    }

    fn apply_headers(
        &self,
        request: &Request,
        context: &mut EffectiveRequestContext,
    ) -> Result<(), &'static str> {
        let invalid = "invalid_forwarded_headers";
        let has_rfc7239 = request.headers().contains_key("forwarded");
        let has_x_headers = HEADERS
            .iter()
            .any(|name| request.headers().contains_key(*name));
        if has_rfc7239 && has_x_headers {
            return Err(invalid);
        }
        if has_rfc7239 {
            return self.apply_rfc7239(request, context);
        }
        let mut byte_count = 0usize;
        let mut lists = Vec::with_capacity(3);
        for name in HEADERS {
            let mut headers = request.headers().get_all(name).iter();
            let value = headers.next();
            if headers.next().is_some() {
                return Err(invalid);
            }
            let values = match value {
                None => None,
                Some(value) => {
                    byte_count += value.as_bytes().len();
                    if byte_count > MAX_HEADER_BYTES {
                        return Err(invalid);
                    }
                    let value = value.to_str().map_err(|_| invalid)?;
                    if value.bytes().any(|b| b.is_ascii_control()) {
                        return Err(invalid);
                    }
                    let mut values = Vec::new();
                    for (index, item) in value.split(',').enumerate() {
                        if index >= MAX_HOPS {
                            return Err(invalid);
                        }
                        let item = item.trim_matches(' ');
                        if item.is_empty() {
                            return Err(invalid);
                        }
                        values.push(item);
                    }
                    Some(values)
                }
            };
            lists.push(values);
        }
        let Some(addresses) = &lists[0] else {
            return if lists[1].is_some() || lists[2].is_some() {
                Err(invalid)
            } else {
                Ok(())
            };
        };
        if lists[1..]
            .iter()
            .flatten()
            .any(|list| list.len() != 1 && list.len() != addresses.len())
        {
            return Err(invalid);
        }
        let addresses: Vec<_> = addresses
            .iter()
            .map(|value| parse_address(value).ok_or(invalid))
            .collect::<Result<_, _>>()?;
        let hosts = lists[1]
            .as_ref()
            .map(|list| {
                list.iter()
                    .map(|value| parse_authority(value).map(format_authority).ok_or(invalid))
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?;
        let schemes = lists[2]
            .as_ref()
            .map(|list| {
                list.iter()
                    .map(|value| match *value {
                        "http" | "https" => Ok(*value),
                        _ => Err(invalid),
                    })
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?;
        for index in (0..addresses.len()).rev() {
            let Some(current) = context.client_ip else {
                return Err(invalid);
            };
            if !self.trusts(current) {
                break;
            }
            context.client_ip = Some(addresses[index]);
            if let Some(hosts) = &hosts {
                context.authority = Some(hosts[if hosts.len() == 1 { 0 } else { index }].clone());
            }
            if let Some(schemes) = &schemes {
                context.scheme = schemes[if schemes.len() == 1 { 0 } else { index }].into();
            }
            context.forwarded_hops += 1;
        }
        Ok(())
    }

    fn apply_rfc7239(
        &self,
        request: &Request,
        context: &mut EffectiveRequestContext,
    ) -> Result<(), &'static str> {
        let invalid = "invalid_forwarded_headers";
        let mut byte_count = 0usize;
        let mut hops = Vec::new();
        for value in request.headers().get_all("forwarded") {
            byte_count += value.as_bytes().len();
            if byte_count > MAX_HEADER_BYTES {
                return Err(invalid);
            }
            let text = value.to_str().map_err(|_| invalid)?;
            if text.bytes().any(|b| b.is_ascii_control()) {
                return Err(invalid);
            }
            parse_rfc7239_header(text, &mut hops)?;
        }
        if hops.is_empty() {
            return Err(invalid);
        }
        let mut selected: Option<&Rfc7239Hop> = None;
        for hop in hops.iter().rev() {
            let Some(current) = context.client_ip else {
                return Err(invalid);
            };
            if !self.trusts(current) {
                break;
            }
            context.client_ip = Some(hop.client_ip);
            selected = Some(hop);
            context.forwarded_hops += 1;
        }
        // Take authority and scheme only from the final consumed hop (falling back to the
        // pre-forwarding request values when omitted) so an inner proxy hop cannot leak its
        // own host or proto onto an outer hop that did not report them.
        if let Some(hop) = selected {
            if let Some(host) = &hop.authority {
                context.authority = Some(host.clone());
            }
            if let Some(proto) = hop.scheme {
                context.scheme = proto.into();
            }
        }
        Ok(())
    }
}

struct Rfc7239Hop {
    client_ip: IpAddr,
    authority: Option<String>,
    scheme: Option<&'static str>,
}

fn is_tchar(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

fn parse_rfc7239_header(input: &str, out: &mut Vec<Rfc7239Hop>) -> Result<(), &'static str> {
    let invalid = "invalid_forwarded_headers";
    let bytes = input.as_bytes();
    let mut pos = 0usize;
    loop {
        while pos < bytes.len() && bytes[pos] == b' ' {
            pos += 1;
        }
        if pos >= bytes.len() || out.len() >= MAX_HOPS {
            return Err(invalid);
        }
        let hop = parse_rfc7239_element(bytes, &mut pos)?;
        out.push(hop);
        while pos < bytes.len() && bytes[pos] == b' ' {
            pos += 1;
        }
        if pos == bytes.len() {
            return Ok(());
        }
        if bytes[pos] != b',' {
            return Err(invalid);
        }
        pos += 1;
    }
}

fn parse_rfc7239_element(bytes: &[u8], pos: &mut usize) -> Result<Rfc7239Hop, &'static str> {
    let invalid = "invalid_forwarded_headers";
    let mut seen_for = None;
    let mut seen_host = None;
    let mut seen_proto = None;
    let mut seen_by = false;
    let mut seen_names = BTreeSet::new();
    let mut pairs = 0usize;
    loop {
        while *pos < bytes.len() && bytes[*pos] == b' ' {
            *pos += 1;
        }
        let name_start = *pos;
        while *pos < bytes.len() && is_tchar(bytes[*pos]) {
            *pos += 1;
        }
        if *pos == name_start || *pos >= bytes.len() || bytes[*pos] != b'=' {
            return Err(invalid);
        }
        let name = std::str::from_utf8(&bytes[name_start..*pos])
            .map_err(|_| invalid)?
            .to_ascii_lowercase();
        if !seen_names.insert(name.clone()) {
            return Err(invalid);
        }
        *pos += 1;
        let value = parse_rfc7239_value(bytes, pos)?;
        pairs += 1;
        match name.as_str() {
            "for" => {
                let ip = parse_rfc7239_for(&value).ok_or(invalid)?;
                seen_for = Some(ip);
            }
            "host" => {
                let authority = parse_authority(&value)
                    .map(format_authority)
                    .ok_or(invalid)?;
                seen_host = Some(authority);
            }
            "proto" => {
                let scheme = if value.eq_ignore_ascii_case("http") {
                    "http"
                } else if value.eq_ignore_ascii_case("https") {
                    "https"
                } else {
                    return Err(invalid);
                };
                seen_proto = Some(scheme);
            }
            "by" => {
                if seen_by || value.is_empty() || value.len() > 64 {
                    return Err(invalid);
                }
                seen_by = true;
            }
            _ => {
                if value.len() > 256 {
                    return Err(invalid);
                }
            }
        }
        while *pos < bytes.len() && bytes[*pos] == b' ' {
            *pos += 1;
        }
        if *pos == bytes.len() || bytes[*pos] == b',' {
            break;
        }
        if bytes[*pos] != b';' {
            return Err(invalid);
        }
        *pos += 1;
    }
    if pairs == 0 {
        return Err(invalid);
    }
    let client_ip = seen_for.ok_or(invalid)?;
    Ok(Rfc7239Hop {
        client_ip,
        authority: seen_host,
        scheme: seen_proto,
    })
}

fn parse_rfc7239_value(bytes: &[u8], pos: &mut usize) -> Result<String, &'static str> {
    let invalid = "invalid_forwarded_headers";
    if *pos >= bytes.len() {
        return Err(invalid);
    }
    if bytes[*pos] == b'"' {
        *pos += 1;
        let mut out = String::new();
        while *pos < bytes.len() {
            let b = bytes[*pos];
            *pos += 1;
            if b == b'"' {
                return Ok(out);
            }
            if b == b'\\' {
                if *pos >= bytes.len() {
                    return Err(invalid);
                }
                let escaped = bytes[*pos];
                *pos += 1;
                if !(0x20..=0x7e).contains(&escaped) {
                    return Err(invalid);
                }
                out.push(escaped as char);
            } else if (0x20..=0x7e).contains(&b) {
                out.push(b as char);
            } else {
                return Err(invalid);
            }
        }
        Err(invalid)
    } else {
        let start = *pos;
        while *pos < bytes.len() && is_tchar(bytes[*pos]) {
            *pos += 1;
        }
        if *pos == start {
            return Err(invalid);
        }
        std::str::from_utf8(&bytes[start..*pos])
            .map(str::to_owned)
            .map_err(|_| invalid)
    }
}

/// RFC 7239 Section 6: IPv4 (`192.0.2.1` or `192.0.2.1:4711`) or bracketed IPv6 (`[2001:db8::1]`
/// or `[2001:db8::1]:4711`). Bare unbracketed IPv6, `unknown`, and obfuscated `_node` fail closed.
fn parse_rfc7239_for(value: &str) -> Option<IpAddr> {
    if value.len() > 64 || value.contains('%') {
        return None;
    }
    if let Ok(ip) = value.parse::<std::net::Ipv4Addr>() {
        return Some(IpAddr::V4(ip));
    }
    if let Ok(addr) = value.parse::<std::net::SocketAddrV4>() {
        return Some(IpAddr::V4(*addr.ip()));
    }
    if value.starts_with('[') {
        return parse_address(value);
    }
    None
}

pub(super) fn format_authority((host, port): (String, Option<u16>)) -> String {
    match port {
        Some(port) => format!("{host}:{port}"),
        None => host,
    }
}
fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(ip) => ip
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(ip)),
        _ => ip,
    }
}
fn parse_address(value: &str) -> Option<IpAddr> {
    if value.len() > 64 || value.contains('%') {
        return None;
    }
    value
        .parse::<IpAddr>()
        .ok()
        .or_else(|| {
            value
                .parse::<SocketAddr>()
                .ok()
                .map(|endpoint| endpoint.ip())
        })
        .or_else(|| {
            value
                .strip_prefix('[')?
                .strip_suffix(']')?
                .parse::<std::net::Ipv6Addr>()
                .ok()
                .map(IpAddr::V6)
        })
        .map(normalize_ip)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn network_bounds_and_mapped_identity() {
        let nets =
            TrustedNetworks::parse(Some("192.0.2.5/24, ::ffff:192.0.2.0/120, 2001:db8::9/64"))
                .unwrap();
        assert_eq!(nets.strings(), ["192.0.2.0/24", "2001:db8::/64"]);
        assert!(nets.trusts("::ffff:192.0.2.1".parse().unwrap()));
        assert!(!nets.trusts("192.0.3.1".parse().unwrap()));
        assert!(
            !TrustedNetworks::parse(Some("::/0"))
                .unwrap()
                .trusts("::ffff:192.0.2.1".parse().unwrap())
        );
        assert!(
            !TrustedNetworks::parse(None)
                .unwrap()
                .trusts("127.0.0.1".parse().unwrap())
        );
        for invalid in [
            "::ffff:192.0.2.1/95",
            "127.1",
            "localhost",
            "127.0.0.1,",
            "127.0.0.1\n",
            "127.0.0.1/33",
            "::1/129",
            "[::1]",
            "fe80::1%eth0",
        ] {
            assert!(TrustedNetworks::parse(Some(invalid)).is_err(), "{invalid}");
        }
        assert!(
            TrustedNetworks::parse(Some(&vec!["127.0.0.1"; MAX_NETWORKS + 1].join(","))).is_err()
        );
        assert_eq!(
            parse_address("[::ffff:192.0.2.1]:1234"),
            Some("192.0.2.1".parse().unwrap())
        );
    }

    #[test]
    fn rfc7239_parser_validates_syntax_quoting_and_bounds() {
        let mut hops = Vec::new();
        parse_rfc7239_header(
            r#"for=198.51.100.1;host="external.example:443";proto=HTTPS;by=10.0.0.1, FOR="[2001:db8::1]:8443";Host="[::1]:443";Proto="http""#,
            &mut hops,
        )
        .unwrap();
        assert_eq!(hops.len(), 2);
        assert_eq!(hops[0].client_ip, "198.51.100.1".parse::<IpAddr>().unwrap());
        assert_eq!(hops[0].authority.as_deref(), Some("external.example:443"));
        assert_eq!(hops[0].scheme, Some("https"));
        assert_eq!(hops[1].client_ip, "2001:db8::1".parse::<IpAddr>().unwrap());
        assert_eq!(hops[1].authority.as_deref(), Some("[::1]:443"));
        assert_eq!(hops[1].scheme, Some("http"));

        for invalid in [
            "",
            "for=203.0.113.1,",
            ",for=203.0.113.1",
            "for=203.0.113.1,,for=10.0.0.1",
            "proto=https;host=external.example",
            "for=unknown",
            "for=_hidden",
            "for=2001:db8::1",
            r#"for="2001:db8::1""#,
            "for=203.0.113.1;for=10.0.0.1",
            "for=203.0.113.1;proto=ftp",
            r#"for="203.0.113.1"#,
            "for=203.0.113.1;",
            "for = 203.0.113.1",
            r#"for="[fe80::1%eth0]""#,
        ] {
            let mut out = Vec::new();
            assert!(
                parse_rfc7239_header(invalid, &mut out).is_err(),
                "{invalid}"
            );
        }
    }
}
