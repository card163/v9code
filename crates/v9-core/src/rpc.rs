//! JSON-RPC 2.0 framing as ACP uses it: one JSON object per line.

use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), data: None }
    }
    pub fn method_not_found(method: &str) -> Self {
        Self::new(-32601, format!("method not found: {method}"))
    }
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(-32603, message)
    }
    fn to_value(&self) -> Value {
        let mut v = json!({"code": self.code, "message": self.message});
        if let Some(d) = &self.data {
            v["data"] = d.clone();
        }
        v
    }
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (code {})", self.message, self.code)
    }
}

impl std::error::Error for RpcError {}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Request { id: Value, method: String, params: Value },
    Notification { method: String, params: Value },
    Response { id: Value, result: Result<Value, RpcError> },
}

impl Msg {
    pub fn parse(line: &str) -> Result<Msg, String> {
        let v: Value = serde_json::from_str(line).map_err(|e| format!("invalid JSON: {e}"))?;
        Self::from_value(v)
    }

    pub fn from_value(v: Value) -> Result<Msg, String> {
        let obj = v.as_object().ok_or("not a JSON object")?;
        let method = obj.get("method").and_then(Value::as_str).map(String::from);
        let id = obj.get("id").filter(|i| !i.is_null()).cloned();
        let params = obj.get("params").cloned().unwrap_or(Value::Null);
        match (method, id) {
            (Some(method), Some(id)) => Ok(Msg::Request { id, method, params }),
            (Some(method), None) => Ok(Msg::Notification { method, params }),
            (None, Some(id)) => {
                let result = match obj.get("error") {
                    Some(e) => Err(RpcError {
                        code: e.get("code").and_then(Value::as_i64).unwrap_or(-32603),
                        message: e.get("message").and_then(Value::as_str).unwrap_or("error").into(),
                        data: e.get("data").cloned(),
                    }),
                    None => Ok(obj.get("result").cloned().unwrap_or(Value::Null)),
                };
                Ok(Msg::Response { id, result })
            }
            (None, None) => Err("neither a method nor an id".into()),
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            Msg::Request { id, method, params } => {
                json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
            }
            Msg::Notification { method, params } => {
                json!({"jsonrpc": "2.0", "method": method, "params": params})
            }
            Msg::Response { id, result: Ok(r) } => json!({"jsonrpc": "2.0", "id": id, "result": r}),
            Msg::Response { id, result: Err(e) } => {
                json!({"jsonrpc": "2.0", "id": id, "error": e.to_value()})
            }
        }
    }

    pub fn to_line(&self) -> String {
        self.to_value().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_every_shape() {
        for line in [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1}}"#,
            r#"{"jsonrpc":"2.0","method":"session/update","params":{"x":1}}"#,
            r#"{"jsonrpc":"2.0","id":"a","result":{"ok":true}}"#,
            r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32603,"message":"boom"}}"#,
        ] {
            let msg = Msg::parse(line).unwrap();
            assert_eq!(Msg::parse(&msg.to_line()).unwrap(), msg, "{line}");
        }
    }

    #[test]
    fn classifies_messages() {
        assert!(matches!(Msg::parse(r#"{"id":1,"method":"m"}"#), Ok(Msg::Request { .. })));
        assert!(matches!(Msg::parse(r#"{"method":"m"}"#), Ok(Msg::Notification { .. })));
        assert!(matches!(
            Msg::parse(r#"{"id":1,"error":{"code":1,"message":"x"}}"#),
            Ok(Msg::Response { result: Err(_), .. })
        ));
        assert!(Msg::parse("[]").is_err());
        assert!(Msg::parse("nope").is_err());
    }
}
