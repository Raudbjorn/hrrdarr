//! Values that later migrations append to rows written by an older schema. Upgrade tests
//! compare whole rows; a migration that adds a column to one of these tables extends it here.
use libsql::Value;

/// 0266: no extra languages, no failed-download rules, and both rejections off.
pub(crate) fn provider_scopes(rows: &mut [Vec<Value>]) {
    for row in rows {
        row.extend([
            Value::Text("[]".into()),
            Value::Text("[]".into()),
            Value::Integer(0),
            Value::Integer(0),
        ]);
    }
}

/// 0268: episodes keep the aired order and have no DVD mapping.
/// 0271: cast remains unknown until the next metadata refresh.
pub(crate) fn series(rows: &mut [Vec<Value>]) {
    for row in rows {
        row.extend([Value::Text("aired".into()), Value::Null, Value::Null]);
    }
}
