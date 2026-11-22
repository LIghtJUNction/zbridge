//! Encode a complete protocol exchange using an in-memory example capability.
//! Applications obtain the generation and grants from their actual host.
use serde_json::json;
use zbridge::{
    decode_request, decode_response, encode_request, encode_response, Capabilities, Command,
    Counter, Id, Mode, Operation, Request, Resource, Response, ResponseBody, VERSION,
};

fn id(value: &str) -> Id {
    Id::new(value).expect("example identifier")
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let capabilities = Request {
        version: VERSION,
        id: id("capabilities-1"),
        operation: Operation::Capabilities {},
    };
    let encoded = encode_request(&capabilities)?;
    assert_eq!(decode_request(&encoded)?.id, capabilities.id);
    println!("{}", String::from_utf8(encoded)?);

    let reply = Response {
        version: VERSION,
        id: capabilities.id.clone(),
        generation: Some(id("example-host-1")),
        body: ResponseBody::Capabilities(Capabilities {
            application: id("example"),
            mode: Mode::Control,
            resources: vec![Resource {
                id: id("status"),
                schema_version: 1,
                description: "Current example state".into(),
            }],
            commands: vec![Command {
                id: id("value.set"),
                description: "Explicitly set the example value".into(),
                input_schema: json!({"type":"object","properties":{"value":{"type":"integer"}},"required":["value"],"additionalProperties":false}),
            }],
            events: true,
            max_frame_bytes: zbridge::MAX_FRAME_BYTES as u32,
            max_event_page_bytes: zbridge::MAX_PAGE_BYTES as u32,
        }),
    };
    let reply = decode_response(&encode_response(&reply)?)?;
    reply.validate_for(&capabilities)?;
    let generation = reply.generation.ok_or("missing example generation")?;
    let requests = [
        Request {
            version: VERSION,
            id: id("state-1"),
            operation: Operation::State {
                generation: generation.clone(),
                resource: id("status"),
                query: json!({}),
            },
        },
        Request {
            version: VERSION,
            id: id("events-1"),
            operation: Operation::Events {
                generation: generation.clone(),
                cursor: None,
                limit: 64,
                wait_ms: 0,
            },
        },
        Request {
            version: VERSION,
            id: id("command-1"),
            operation: Operation::Command {
                generation,
                command: id("value.set"),
                arguments: json!({"value":7}),
            },
        },
    ];
    for request in requests {
        println!("{}", String::from_utf8(encode_request(&request)?)?);
    }

    let cursor = Counter(9_007_199_254_740_993);
    let encoded = serde_json::to_string(&cursor)?;
    assert_eq!(encoded, "\"9007199254740993\"");
    assert_eq!(serde_json::from_str::<Counter>(&encoded)?, cursor);
    Ok(())
}
