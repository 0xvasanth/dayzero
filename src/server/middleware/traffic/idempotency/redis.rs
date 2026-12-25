//! Answers kept in Redis, which all copies of the app share.

use std::sync::LazyLock;
use std::time::Duration;

use async_trait::async_trait;
use redis::Script;

use crate::Result;
use crate::clients::Clients;
use crate::server::middleware::traffic::StoreError;
use crate::server::middleware::traffic::idempotency::{Kept, LONGEST_KEEP, State, Store};
use crate::server::middleware::traffic::redis::Shared;

static BEGIN: LazyLock<Script> = LazyLock::new(|| Script::new(include_str!("begin.lua")));
static SETTLE: LazyLock<Script> = LazyLock::new(|| Script::new(include_str!("settle.lua")));

/// Keys expire by themselves. One that Redis evicts is forgotten, so give it enough memory.
pub(super) struct OnRedis(Shared);

impl OnRedis {
    pub fn new(clients: &Clients) -> Result<Option<Self>> {
        Ok(Shared::new(clients, "idempotency")?.map(Self))
    }
}

fn millis(duration: Duration) -> Vec<u8> {
    let millis = duration.min(LONGEST_KEEP).as_millis().max(1);
    millis.to_string().into_bytes()
}

#[async_trait]
impl Store for OnRedis {
    async fn begin(
        &self,
        key: &str,
        fingerprint: &str,
        token: &str,
        hold: Duration,
    ) -> Result<State, StoreError> {
        let args = vec![fingerprint.into(), token.into(), millis(hold)];
        let (state, head, body): (String, Vec<u8>, Vec<u8>) = self.0.run(&BEGIN, key, args).await?;
        Ok(match state.as_str() {
            "started" => State::Started,
            "running" => State::InProgress,
            "mismatch" => State::Mismatch,
            _ => {
                let (status, headers) = serde_json::from_slice(&head)
                    .map_err(|_| StoreError("the kept answer is not readable".into()))?;
                State::Done(Kept {
                    status,
                    headers,
                    body: body.into(),
                })
            }
        })
    }

    async fn finish(
        &self,
        key: &str,
        token: &str,
        answer: Kept,
        keep: Duration,
    ) -> Result<(), StoreError> {
        let head = serde_json::to_vec(&(answer.status, &answer.headers))
            .map_err(|error| StoreError(error.to_string()))?;
        let args = vec![token.into(), millis(keep), head, answer.body.to_vec()];
        self.0.run(&SETTLE, key, args).await
    }

    async fn release(&self, key: &str, token: &str) -> Result<(), StoreError> {
        self.0.run(&SETTLE, key, vec![token.into()]).await
    }
}
