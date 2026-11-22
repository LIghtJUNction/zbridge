use crate::*;
use serde_json::{json, Value};
use std::{
    future::Future,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    task::{Context, Poll, Wake, Waker},
};

fn id(text: &str) -> Id {
    Id::new(text).unwrap()
}

fn ready<T>(future: impl Future<Output = T>) -> T {
    struct Noop;
    impl Wake for Noop {
        fn wake(self: Arc<Self>) {}
    }
    let waker = Waker::from(Arc::new(Noop));
    let mut context = Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    match future.as_mut().poll(&mut context) {
        Poll::Ready(value) => value,
        Poll::Pending => panic!("fixture unexpectedly waited"),
    }
}

struct Fixture {
    live: AtomicBool,
    generation: AtomicU64,
    writes: AtomicU64,
    rotate_after_write: bool,
    revoke_after_read: bool,
    control: bool,
}

impl Fixture {
    fn new(control: bool) -> Self {
        Self {
            live: AtomicBool::new(true),
            generation: AtomicU64::new(1),
            writes: AtomicU64::new(0),
            rotate_after_write: false,
            revoke_after_read: false,
            control,
        }
    }
}

impl Host for Fixture {
    fn authorize(&self, access: Access) -> Result<(), BridgeError> {
        if !self.live.load(Ordering::Acquire) || (access == Access::Control && !self.control) {
            return Err(BridgeError::new(
                ErrorCode::Denied,
                "fixture grant is unavailable",
            ));
        }
        Ok(())
    }

    fn generation(&self) -> Result<Id, BridgeError> {
        Id::new(format!(
            "generation-{}",
            self.generation.load(Ordering::Acquire)
        ))
    }

    fn capabilities(&self) -> Result<Capabilities, BridgeError> {
        Ok(Capabilities {
            application: id("fixture"),
            mode: if self.control {
                Mode::Control
            } else {
                Mode::Observe
            },
            resources: vec![Resource {
                id: id("status"),
                schema_version: 1,
                description: "Actual fixture state".into(),
            }],
            commands: if self.control {
                vec![Command {
                    id: id("resize"),
                    description: "Resize the fixture".into(),
                    input_schema: json!({"type":"object"}),
                }]
            } else {
                vec![]
            },
            events: true,
            max_frame_bytes: MAX_FRAME_BYTES as u32,
            max_event_page_bytes: MAX_PAGE_BYTES as u32,
        })
    }

    fn state(&self, resource: Id, _query: Value) -> HostFuture<'_, State> {
        Box::pin(async move {
            if self.revoke_after_read {
                self.live.store(false, Ordering::Release);
            }
            Ok(State {
                resource,
                schema_version: 1,
                revision: None,
                value: json!({"native":"private state"}),
            })
        })
    }

    fn events(
        &self,
        _cursor: Option<Counter>,
        _limit: u16,
        _wait_ms: u16,
    ) -> HostFuture<'_, EventPage> {
        Box::pin(async {
            Ok(EventPage {
                events: vec![],
                start_cursor: Counter(0),
                next_cursor: Counter(0),
                live_cursor: Counter(0),
                retention_gap: false,
                has_more: false,
            })
        })
    }

    fn command(&self, command: Id, _arguments: Value) -> HostFuture<'_, CommandResult> {
        Box::pin(async move {
            self.authorize(Access::Control)?;
            self.writes.fetch_add(1, Ordering::AcqRel);
            if self.rotate_after_write {
                self.generation.fetch_add(1, Ordering::AcqRel);
            }
            Ok(CommandResult {
                command,
                value: json!({"resize_pending":true,"isError":false}),
            })
        })
    }
}

fn request(operation: Operation) -> Request {
    Request {
        version: VERSION,
        id: id("request-1"),
        operation,
    }
}

fn resize(generation: &str) -> Request {
    request(Operation::Command {
        generation: id(generation),
        command: id("resize"),
        arguments: json!({"total":2}),
    })
}

fn error(response: Response) -> BridgeError {
    match response.body {
        ResponseBody::Error(error) => error,
        other => panic!("expected error, got {other:?}"),
    }
}

#[test]
fn counters_round_trip_above_javascript_integer_precision() {
    for value in [0, 1, (1u64 << 53) + 1, u64::MAX] {
        let encoded = serde_json::to_string(&Counter(value)).unwrap();
        assert_eq!(encoded, format!("\"{value}\""));
        assert_eq!(
            serde_json::from_str::<Counter>(&encoded).unwrap(),
            Counter(value)
        );
    }
    for invalid in [
        "1",
        "\"01\"",
        "\"-1\"",
        "\"+1\"",
        "\"18446744073709551616\"",
    ] {
        assert!(serde_json::from_str::<Counter>(invalid).is_err());
    }
}

#[test]
fn request_json_cannot_supply_an_owner_or_authentication_context() {
    let original = json!({"version":1,"id":"r","operation":{"op":"capabilities"}});
    assert!(decode_request(original.to_string().as_bytes()).is_ok());
    for key in [
        "owner",
        "caller",
        "account",
        "attribution",
        "trusted",
        "local_human",
    ] {
        let mut envelope = original.clone();
        envelope[key] = json!("fake");
        assert!(
            decode_request(envelope.to_string().as_bytes()).is_err(),
            "{key}"
        );
        let mut operation = original.clone();
        operation["operation"][key] = json!("fake");
        assert!(
            decode_request(operation.to_string().as_bytes()).is_err(),
            "nested {key}"
        );
    }
    let mut version = original;
    version["version"] = json!(2);
    assert_eq!(
        decode_request(version.to_string().as_bytes())
            .unwrap_err()
            .code,
        ErrorCode::UnsupportedVersion
    );
}

#[test]
fn observer_and_stale_generation_never_execute_commands() {
    let observer = Fixture::new(false);
    assert_eq!(
        error(ready(dispatch(&observer, resize("generation-1")))).code,
        ErrorCode::Denied
    );
    assert_eq!(observer.writes.load(Ordering::Acquire), 0);
    let writer = Fixture::new(true);
    assert_eq!(
        error(ready(dispatch(&writer, resize("generation-0")))).code,
        ErrorCode::StaleGeneration
    );
    let unknown = request(Operation::Command {
        generation: id("generation-1"),
        command: id("arbitrary.native.tool"),
        arguments: json!({}),
    });
    assert_eq!(
        error(ready(dispatch(&writer, unknown))).code,
        ErrorCode::Denied
    );
    assert_eq!(writer.writes.load(Ordering::Acquire), 0);
}

#[test]
fn delivery_rechecks_authority_and_preserves_uncertain_command_effects() {
    let mut writer = Fixture::new(true);
    writer.rotate_after_write = true;
    let failed = error(ready(dispatch(&writer, resize("generation-1"))));
    assert_eq!(failed.code, ErrorCode::StaleGeneration);
    assert_eq!(failed.effect, Effect::MayHaveOccurred);
    assert_eq!(writer.writes.load(Ordering::Acquire), 1);
    let mut observer = Fixture::new(false);
    observer.revoke_after_read = true;
    let response = ready(dispatch(
        &observer,
        request(Operation::State {
            generation: id("generation-1"),
            resource: id("status"),
            query: json!({}),
        }),
    ));
    assert!(!String::from_utf8(encode_response(&response).unwrap())
        .unwrap()
        .contains("private state"));
    assert_eq!(error(response).code, ErrorCode::Denied);
}

#[test]
fn successful_native_receipt_is_preserved_without_claiming_completion() {
    let writer = Fixture::new(true);
    let response = ready(dispatch(&writer, resize("generation-1")));
    let ResponseBody::Command(receipt) = response.body else {
        panic!("missing command receipt")
    };
    assert_eq!(
        receipt.value,
        json!({"resize_pending":true,"isError":false})
    );
    assert_eq!(writer.writes.load(Ordering::Acquire), 1);
}

#[test]
fn event_retention_is_bounded_and_a_missing_cursor_starts_live() {
    let mut buffer = EventBuffer::new(EventLimits {
        max_events: 2,
        max_retained_bytes: 1024,
        max_event_bytes: 512,
    })
    .unwrap();
    for index in 0..5 {
        buffer.push(id("command"), json!({"index":index})).unwrap();
    }
    assert!(buffer.retained_bytes() <= 1024);
    let live = buffer.read(None, 64).unwrap();
    assert!(live.events.is_empty());
    assert_eq!(live.next_cursor, Counter(5));
    let first = buffer.read(Some(Counter(0)), 1).unwrap();
    assert!(first.retention_gap);
    assert_eq!(first.start_cursor, Counter(3));
    assert_eq!(first.events[0].value["index"], 3);
    assert!(first.has_more);
    let next = buffer.read(Some(first.next_cursor), 64).unwrap();
    assert_eq!(next.events[0].value["index"], 4);
    assert!(!next.retention_gap);
    assert!(!next.has_more);
    assert_eq!(
        buffer.read(Some(Counter(6)), 64).unwrap_err().code,
        ErrorCode::InvalidCursor
    );
}

#[test]
fn oversized_event_does_not_advance_the_cursor_or_evict_retained_events() {
    let mut buffer = EventBuffer::new(EventLimits {
        max_events: 2,
        max_retained_bytes: 512,
        max_event_bytes: 256,
    })
    .unwrap();
    buffer.push(id("one"), json!({"ok":true})).unwrap();
    let before = buffer.retained_bytes();
    assert_eq!(
        buffer
            .push(id("large"), json!("x".repeat(1000)))
            .unwrap_err()
            .code,
        ErrorCode::TooLarge
    );
    assert_eq!(buffer.live_cursor(), Counter(1));
    assert_eq!(buffer.retained_bytes(), before);
    assert_eq!(buffer.read(Some(Counter(0)), 2).unwrap().events.len(), 1);
}

#[test]
fn request_arguments_and_raw_frames_are_bounded() {
    let mut large = resize("generation-1");
    if let Operation::Command { arguments, .. } = &mut large.operation {
        arguments["data"] = json!("x".repeat(MAX_ARGUMENT_BYTES));
    }
    assert_eq!(large.validate().unwrap_err().code, ErrorCode::TooLarge);
    assert_eq!(
        decode_request(&vec![b' '; MAX_FRAME_BYTES + 1])
            .unwrap_err()
            .code,
        ErrorCode::TooLarge
    );
    assert!(request(Operation::Events {
        generation: id("g"),
        cursor: None,
        limit: 129,
        wait_ms: 0
    })
    .validate()
    .is_err());
}

#[test]
fn response_validation_rejects_late_or_mismatched_results_and_bad_pages() {
    let fixture = Fixture::new(true);
    let original = resize("generation-1");
    let response = ready(dispatch(&fixture, original.clone()));
    let decoded = decode_response(&encode_response(&response).unwrap()).unwrap();
    decoded.validate_for(&original).unwrap();
    let encoded = encode_request(&original).unwrap();
    assert_eq!(decode_request(&encoded).unwrap().id, original.id);
    let mut wrong_id = response.clone();
    wrong_id.id = id("another-request");
    assert!(wrong_id.validate_for(&original).is_err());
    let mut wrong_backend = response.clone();
    wrong_backend.generation = Some(id("generation-2"));
    assert_eq!(
        wrong_backend.validate_for(&original).unwrap_err().code,
        ErrorCode::StaleGeneration
    );
    let mut wrong_command = response;
    if let ResponseBody::Command(result) = &mut wrong_command.body {
        result.command = id("other-command");
    }
    assert!(wrong_command.validate_for(&original).is_err());
    let events = request(Operation::Events {
        generation: id("generation-1"),
        cursor: Some(Counter(5)),
        limit: 2,
        wait_ms: 0,
    });
    let mut page = Response {
        version: VERSION,
        id: events.id.clone(),
        generation: Some(id("generation-1")),
        body: ResponseBody::Events(EventPage {
            events: vec![],
            start_cursor: Counter(0),
            next_cursor: Counter(0),
            live_cursor: Counter(0),
            retention_gap: false,
            has_more: false,
        }),
    };
    // An empty page at zero cannot answer a request for cursor five.
    assert!(page.validate_for(&events).is_err());
    page.body = ResponseBody::Events(EventPage {
        events: vec![],
        start_cursor: Counter(8),
        next_cursor: Counter(8),
        live_cursor: Counter(8),
        retention_gap: true,
        has_more: false,
    });
    page.validate_for(&events).unwrap();
    if let ResponseBody::Events(page) = &mut page.body {
        page.retention_gap = false;
    }
    assert!(page.validate_for(&events).is_err());
    page.body = ResponseBody::Events(EventPage {
        events: vec![Event {
            sequence: Counter(1),
            topic: id("old"),
            value: json!({}),
        }],
        start_cursor: Counter(0),
        next_cursor: Counter(6),
        live_cursor: Counter(6),
        retention_gap: false,
        has_more: false,
    });
    assert!(
        page.validate_for(&events).is_err(),
        "old events must not be replayed before the requested cursor"
    );
    let live = request(Operation::Events {
        generation: id("generation-1"),
        cursor: None,
        limit: 2,
        wait_ms: 1000,
    });
    page.body = ResponseBody::Events(EventPage {
        events: vec![Event {
            sequence: Counter(8),
            topic: id("new"),
            value: json!({}),
        }],
        start_cursor: Counter(8),
        next_cursor: Counter(9),
        live_cursor: Counter(9),
        retention_gap: true,
        has_more: false,
    });
    page.validate_for(&live).unwrap();
}
