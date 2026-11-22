use crate::*;
use serde_json::Value;
use std::collections::VecDeque;

#[derive(Clone, Copy, Debug)]
pub struct EventLimits {
    pub max_events: usize,
    pub max_retained_bytes: usize,
    pub max_event_bytes: usize,
}

impl Default for EventLimits {
    fn default() -> Self {
        Self {
            max_events: 512,
            max_retained_bytes: 2 * 1024 * 1024,
            max_event_bytes: 64 * 1024,
        }
    }
}

struct Stored {
    sequence: u64,
    encoded: Vec<u8>,
}

/// An optional in-memory journal for applications without an existing bounded
/// event source. Hosts that already own one should project that source directly.
/// Dropping this value releases the journal; no files or previous sessions load.
pub struct EventBuffer {
    limits: EventLimits,
    next: u64,
    bytes: usize,
    events: VecDeque<Stored>,
}

impl EventBuffer {
    pub fn new(limits: EventLimits) -> Result<Self, BridgeError> {
        if limits.max_events == 0
            || limits.max_events > 4096
            || limits.max_retained_bytes == 0
            || limits.max_retained_bytes > 2 * 1024 * 1024
            || limits.max_event_bytes < 128
            || limits.max_event_bytes > MAX_PAGE_BYTES - 2048
            || limits.max_event_bytes > limits.max_retained_bytes
        {
            return Err(BridgeError::invalid("invalid event retention limits"));
        }
        Ok(Self {
            limits,
            next: 0,
            bytes: 0,
            events: VecDeque::new(),
        })
    }

    pub fn retained_bytes(&self) -> usize {
        self.bytes
    }

    pub fn live_cursor(&self) -> Counter {
        Counter(self.next)
    }

    pub fn push(&mut self, topic: Id, value: Value) -> Result<Counter, BridgeError> {
        let next = self.next.checked_add(1).ok_or_else(|| {
            BridgeError::new(
                ErrorCode::Closed,
                "event sequence exhausted; create a new generation",
            )
        })?;
        let event = Event {
            sequence: Counter(self.next),
            topic,
            value,
        };
        let bytes = encoded_len(&event, self.limits.max_event_bytes)?;
        let mut encoded = Vec::with_capacity(bytes);
        serde_json::to_writer(&mut encoded, &event)
            .map_err(|_| BridgeError::new(ErrorCode::Internal, "cannot encode host event"))?;
        while self.events.len() >= self.limits.max_events
            || self.bytes + bytes > self.limits.max_retained_bytes
        {
            let Some(previous) = self.events.pop_front() else {
                break;
            };
            self.bytes -= previous.encoded.len();
        }
        self.bytes += bytes;
        self.events.push_back(Stored {
            sequence: self.next,
            encoded,
        });
        self.next = next;
        Ok(event.sequence)
    }

    pub fn read(&self, cursor: Option<Counter>, limit: u16) -> Result<EventPage, BridgeError> {
        if limit == 0 || usize::from(limit) > MAX_EVENTS {
            return Err(BridgeError::invalid("invalid event page limit"));
        }
        let requested = cursor.map_or(self.next, |value| value.0);
        if requested > self.next {
            return Err(BridgeError::new(
                ErrorCode::InvalidCursor,
                "event cursor is ahead of the live journal",
            ));
        }
        let start = self
            .events
            .front()
            .map_or(self.next, |event| event.sequence);
        let mut next = requested.max(start);
        let mut events = Vec::new();
        let mut bytes = 512;
        for stored in &self.events {
            if stored.sequence < next {
                continue;
            }
            if events.len() >= usize::from(limit) || bytes + stored.encoded.len() > MAX_PAGE_BYTES {
                break;
            }
            let event = serde_json::from_slice(&stored.encoded).map_err(|_| {
                BridgeError::new(ErrorCode::Internal, "cannot decode retained host event")
            })?;
            bytes += stored.encoded.len();
            next = stored.sequence + 1;
            events.push(event);
        }
        Ok(EventPage {
            events,
            start_cursor: Counter(start),
            next_cursor: Counter(next),
            live_cursor: Counter(self.next),
            retention_gap: requested < start,
            has_more: next < self.next,
        })
    }
}
