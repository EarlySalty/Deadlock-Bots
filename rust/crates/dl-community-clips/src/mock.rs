//! Deterministic in-process fixture adapter. Never sends network requests.
use crate::contract::*;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Mutex};
use uuid::Uuid;

pub struct MockAdapter {
    tenant: Snowflake,
    fixture: Value,
    receipts: Mutex<HashMap<Uuid, (bool, Value)>>,
}
impl MockAdapter {
    pub fn new() -> Result<Self, Error> {
        let fixture: Value = serde_json::from_str(include_str!("../fixtures/v1.json"))
            .map_err(|_| Error::Storage)?;
        let grant: Grant =
            serde_json::from_value(fixture["grant"].clone()).map_err(|_| Error::Storage)?;
        Ok(Self {
            tenant: grant.guild_id,
            fixture,
            receipts: Mutex::new(HashMap::new()),
        })
    }
    fn event(&self, event: Event, publish: bool) -> Result<Value, Error> {
        event.validate(&self.tenant)?;
        if publish {
            let id = event
                .payload
                .get("publication_id")
                .and_then(Value::as_str)
                .and_then(|v| Uuid::parse_str(v).ok());
            if id.is_none()
                || event
                    .payload
                    .get("lease_generation")
                    .and_then(Value::as_u64)
                    .is_none()
            {
                return Err(Error::Invalid);
            }
        } else {
            let _: Source =
                serde_json::from_value(event.payload.clone()).map_err(|_| Error::Invalid)?;
        }
        let mut receipts = self.receipts.lock().map_err(|_| Error::Storage)?;
        let body = serde_json::to_value(&event).map_err(|_| Error::Invalid)?;
        if let Some((kind, previous)) = receipts.get(&event.event_id) {
            if *kind != publish || *previous != body {
                return Err(Error::Rights);
            }
            return Ok(json!({"accepted":true,"duplicate":true}));
        }
        receipts.insert(event.event_id, (publish, body));
        Ok(json!({"accepted":true,"duplicate":false}))
    }
    fn list(&self, guild: Snowflake, index: usize) -> Result<Value, Error> {
        if guild != self.tenant {
            return Err(Error::NotFound);
        }
        Ok(self.fixture["internal"][index]["response"].clone())
    }
}
#[async_trait::async_trait]
impl AdapterPort for MockAdapter {
    async fn source_events(&self, event: Event) -> Result<Value, Error> {
        self.event(event, false)
    }
    async fn publish_results(&self, event: Event) -> Result<Value, Error> {
        self.event(event, true)
    }
    async fn sources(&self, guild: Snowflake) -> Result<Value, Error> {
        self.list(guild, 0)
    }
    async fn publish_jobs(&self, guild: Snowflake) -> Result<Value, Error> {
        self.list(guild, 1)
    }
}
