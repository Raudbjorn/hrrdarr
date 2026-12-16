//! Movie catalog reads under the Radarr mount.
use super::*;
use axum::extract::{Path, RawQuery, State};
use std::collections::BTreeMap;

pub(super) mod alttitle;

const MAX_ITEMS: i64 = 64;
const MAX_BYTES: usize = 8 * 1024 * 1024;

fn invalid() -> Failure {
    Failure(StatusCode::BAD_REQUEST)
}
fn unavailable() -> Failure {
    Failure(StatusCode::SERVICE_UNAVAILABLE)
}
fn positive(raw: &str) -> Result<i32> {
    let id = parse_id(raw)?;
    if id <= 0 {
        return Err(invalid());
    }
    Ok(id)
}
fn detail(path: Option<Path<String>>) -> Result<Option<i32>> {
    path.map(|Path(raw)| positive(&raw)).transpose()
}

#[derive(Default)]
struct Selectors(BTreeMap<String, Vec<String>>);
impl Selectors {
    fn new(RawQuery(raw): RawQuery) -> Result<Self> {
        let mut q = Self::default();
        let raw = raw.unwrap_or_default();
        if raw.len() > 8192 {
            return Err(invalid());
        }
        for (k, v) in url::form_urlencoded::parse(raw.as_bytes()) {
            q.0.entry(k.into_owned()).or_default().push(v.into_owned());
        }
        Ok(q)
    }
    fn single(&mut self, key: &str) -> Result<Option<String>> {
        match self.0.remove(key) {
            None => Ok(None),
            Some(mut values) if values.len() == 1 => Ok(values.pop()),
            _ => Err(invalid()),
        }
    }
    fn finish(self) -> Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(invalid())
        }
    }
}

#[derive(Default)]
struct Output {
    items: Vec<Value>,
    bytes: usize,
}
impl Output {
    fn push(&mut self, mut v: Value) -> Result<()> {
        if let Some(map) = v.as_object_mut() {
            map.retain(|_, value| !value.is_null());
        }
        self.bytes += serde_json::to_vec(&v).map_err(|_| unavailable())?.len() + 1;
        if self.bytes + 2 > MAX_BYTES || self.items.len() >= MAX_ITEMS as usize {
            return Err(unavailable());
        }
        self.items.push(v);
        Ok(())
    }
    fn finish(mut self, id: Option<i32>) -> Result {
        Ok(Json(if id.is_some() {
            self.items.pop().ok_or_else(missing)?
        } else {
            Value::Array(self.items)
        }))
    }
}
