use crate::{Bridge, Error, Event, MAX_SAFE_INTEGER, Result, Snapshot, Subscription, instance_id};
use std::time::Duration;

#[derive(Clone, Debug)]
pub enum Update {
    Snapshot(Snapshot),
    Event(Event),
}

/// Reattaches only to the original instance. Reconnects never resend control requests.
pub struct Watcher {
    bridge: Bridge,
    id: String,
    cursor: Option<u64>,
    stream: Option<Subscription>,
    retries: usize,
}
impl Watcher {
    pub fn new(bridge: Bridge, id: impl Into<String>, after: Option<u64>) -> Result<Self> {
        let id = id.into();
        instance_id(&id)?;
        if after.is_some_and(|v| v > MAX_SAFE_INTEGER) {
            return Err(Error::Input("invalid cursor"));
        }
        let retries = if bridge.is_remote() { 5 } else { 0 };
        Ok(Self {
            bridge,
            id,
            cursor: after,
            stream: None,
            retries,
        })
    }
    pub fn with_retries(mut self, retries: usize) -> Self {
        self.retries = retries.min(10);
        self
    }
    pub fn cursor(&self) -> Option<u64> {
        self.cursor
    }
    async fn attach(&mut self) -> Result<Option<Snapshot>> {
        let mut client = self.bridge.connect(&self.id).await?;
        if let Some(cursor) = self.cursor {
            if let Some(stream) = client.subscribe(cursor).await? {
                self.stream = Some(stream);
                return Ok(None);
            }
            client = self.bridge.connect(&self.id).await?;
        }
        // A fresh snapshot must be followed by an accepted subscription before delivery.
        let snapshot = client.history().await?;
        let stream = client
            .subscribe(snapshot.seq)
            .await?
            .ok_or(Error::Protocol("snapshot changed too quickly; retry watch"))?;
        self.stream = Some(stream);
        self.cursor = Some(snapshot.seq);
        Ok(Some(snapshot))
    }
    async fn next_inner(&mut self) -> Result<Update> {
        if self.stream.is_none()
            && let Some(snapshot) = self.attach().await?
        {
            return Ok(Update::Snapshot(snapshot));
        }
        let event = self
            .stream
            .as_mut()
            .ok_or(Error::Closed)?
            .next_event()
            .await?;
        if event.kind == "history.reset" {
            self.cursor = None;
            self.stream = None;
        } else {
            self.cursor = Some(event.seq);
        }
        Ok(Update::Event(event))
    }
    /// Returns the next replacement snapshot or event. No idle timeout.
    /// Drop the watcher to cancel its helper. Retrying after an error is explicit.
    pub async fn next(&mut self) -> Result<Update> {
        for attempt in 0..=self.retries {
            match self.next_inner().await {
                Ok(update) => return Ok(update),
                Err(error) => {
                    self.stream = None;
                    let recoverable = matches!(
                        &error,
                        Error::Io(_)
                            | Error::Disconnected
                            | Error::Timeout
                            | Error::Helper(_)
                            | Error::Closed
                    );
                    if !recoverable || attempt == self.retries {
                        return Err(error);
                    }
                    tokio::time::sleep(Duration::from_millis(500 * (1u64 << attempt).min(16)))
                        .await;
                }
            }
        }
        Err(Error::Closed)
    }
}
