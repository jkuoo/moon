//! JSON-RPC 2.0 over stdio, one JSON object per line, as the Agent Client Protocol uses it.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

#[derive(Debug)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(-32602, message)
    }
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(-32603, message)
    }
}

struct Forget<'a> {
    rpc: &'a Rpc,
    id: u64,
}

impl Drop for Forget<'_> {
    fn drop(&mut self) {
        self.rpc.pending.lock().unwrap().remove(&self.id);
    }
}

pub struct Rpc {
    out: mpsc::UnboundedSender<String>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>,
    next_id: AtomicU64,
}

impl Rpc {
    /// Returns the handle and the queue of lines to write to stdout, in order.
    pub fn new() -> (Self, mpsc::UnboundedReceiver<String>) {
        let (out, rx) = mpsc::unbounded_channel();
        (Self { out, pending: Mutex::new(HashMap::new()), next_id: AtomicU64::new(1) }, rx)
    }

    fn send(&self, message: Value) {
        let _ = self.out.send(message.to_string());
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    pub fn respond(&self, id: &Value, result: Value) {
        self.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    pub fn respond_error(&self, id: &Value, error: &RpcError) {
        self.send(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": error.code, "message": error.message },
        }));
    }

    /// Sends a request to the client and waits for its answer.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        // If the caller stops waiting (the turn was cancelled), forget the request.
        let _forget = Forget { rpc: self, id };
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        rx.await.unwrap_or_else(|_| Err("the client went away".into()))
    }

    /// Tells the task that writes to the client that nothing more will be sent.
    pub fn end(&self) {
        let _ = self.out.send(String::new());
    }

    /// The client is gone: everyone still waiting for an answer gets an error.
    pub fn close(&self) {
        self.pending.lock().unwrap().clear();
    }

    /// Routes a response from the client to whoever is waiting for it.
    pub fn resolve(&self, message: &Value) {
        // Our ids are numbers; accept one echoed back as text too.
        let id = message.get("id").and_then(|id| id.as_u64().or_else(|| id.as_str()?.parse().ok()));
        let Some(id) = id else { return };
        let Some(tx) = self.pending.lock().unwrap().remove(&id) else { return };
        let result = match message.get("error") {
            Some(error) if !error.is_null() => Err(error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("the client reported an error")
                .to_owned()),
            _ => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
        };
        let _ = tx.send(result);
    }
}
