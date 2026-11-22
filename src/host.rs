use crate::*;
use serde_json::Value;
use std::{collections::BTreeSet, future::Future, pin::Pin};

pub type HostFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, BridgeError>> + Send + 'a>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Access {
    Observe,
    Control,
}

/// Implemented by the application for one already authorized connection.
///
/// The implementation retains its host-issued authority outside request JSON.
/// `authorize` must check its current lifetime/revocation state on every call;
/// neither a request ID, a generation nor a capability description is authority.
pub trait Host: Send + Sync {
    fn authorize(&self, access: Access) -> Result<(), BridgeError>;
    fn generation(&self) -> Result<Id, BridgeError>;
    fn capabilities(&self) -> Result<Capabilities, BridgeError>;
    fn state(&self, resource: Id, query: Value) -> HostFuture<'_, State>;
    fn events(
        &self,
        cursor: Option<Counter>,
        limit: u16,
        wait_ms: u16,
    ) -> HostFuture<'_, EventPage>;
    fn command(&self, command: Id, arguments: Value) -> HostFuture<'_, CommandResult>;
}

pub(crate) fn validate_capabilities(value: &Capabilities) -> Result<(), BridgeError> {
    if value.resources.len() + value.commands.len() > MAX_CAPABILITIES
        || value.max_frame_bytes as usize > MAX_FRAME_BYTES
        || value.max_event_page_bytes as usize > MAX_PAGE_BYTES
        || value.max_frame_bytes == 0
        || value.max_event_page_bytes == 0
        || (value.mode == Mode::Observe && !value.commands.is_empty())
    {
        return Err(BridgeError::new(
            ErrorCode::Internal,
            "invalid host capabilities",
        ));
    }
    let mut resources = BTreeSet::new();
    for resource in &value.resources {
        if !resources.insert(&resource.id)
            || resource.schema_version == 0
            || resource.description.len() > 1024
        {
            return Err(BridgeError::new(
                ErrorCode::Internal,
                "invalid resource capability",
            ));
        }
    }
    let mut commands = BTreeSet::new();
    for command in &value.commands {
        if !commands.insert(&command.id)
            || command.description.len() > 1024
            || !command.input_schema.is_object()
        {
            return Err(BridgeError::new(
                ErrorCode::Internal,
                "invalid command capability",
            ));
        }
        encoded_len(&command.input_schema, MAX_ARGUMENT_BYTES)?;
    }
    Ok(())
}

pub(crate) fn validate_page(page: &EventPage, limit: u16) -> Result<(), BridgeError> {
    if page.events.len() > usize::from(limit)
        || page.start_cursor > page.next_cursor
        || page.next_cursor > page.live_cursor
        || page.has_more != (page.next_cursor < page.live_cursor)
    {
        return Err(BridgeError::new(
            ErrorCode::Internal,
            "invalid host event cursors",
        ));
    }
    let mut previous = None;
    for event in &page.events {
        if event.sequence < page.start_cursor
            || event.sequence >= page.next_cursor
            || previous.is_some_and(|value| event.sequence <= value)
        {
            return Err(BridgeError::new(
                ErrorCode::Internal,
                "invalid host event ordering",
            ));
        }
        previous = Some(event.sequence);
    }
    encoded_len(page, MAX_PAGE_BYTES)?;
    Ok(())
}

pub(crate) fn validate_cursor(
    page: &EventPage,
    cursor: Option<Counter>,
) -> Result<(), BridgeError> {
    if let Some(cursor) = cursor {
        if page.next_cursor < cursor
            || page.retention_gap != (cursor < page.start_cursor)
            || page.events.iter().any(|event| event.sequence < cursor)
        {
            return Err(BridgeError::invalid(
                "response event cursor does not match the request",
            ));
        }
    }
    Ok(())
}

/// Dispatches a bounded request and checks authority and generation again after
/// asynchronous work. It never retries, acknowledges user messages or invents an
/// authenticated caller. The transport must bound its own in-flight requests.
pub async fn dispatch<H: Host + ?Sized>(host: &H, request: Request) -> Response {
    let access = if request.operation.is_command() {
        Access::Control
    } else {
        Access::Observe
    };
    let mut generation = None;
    let mut command_attempted = false;
    let result: Result<ResponseBody, BridgeError> = async {
        request.validate()?;
        host.authorize(access)?;
        let current = host.generation()?;
        generation = Some(current.clone());
        if request
            .operation
            .generation()
            .is_some_and(|expected| expected != &current)
        {
            return Err(BridgeError::new(
                ErrorCode::StaleGeneration,
                "backend generation changed; refresh capabilities before another request",
            ));
        }
        let capabilities = host.capabilities()?;
        validate_capabilities(&capabilities)?;
        let outcome = match &request.operation {
            Operation::Capabilities {} => Ok(ResponseBody::Capabilities(capabilities)),
            Operation::State {
                resource, query, ..
            } => {
                if !capabilities
                    .resources
                    .iter()
                    .any(|item| item.id == *resource)
                {
                    return Err(BridgeError::new(
                        ErrorCode::Unavailable,
                        "state resource is not available",
                    ));
                }
                host.state(resource.clone(), query.clone())
                    .await
                    .and_then(|state| {
                        if state.resource != *resource || state.schema_version == 0 {
                            return Err(BridgeError::new(
                                ErrorCode::Internal,
                                "host returned a different state resource",
                            ));
                        }
                        Ok(ResponseBody::State(state))
                    })
            }
            Operation::Events {
                cursor,
                limit,
                wait_ms,
                ..
            } => {
                if !capabilities.events {
                    return Err(BridgeError::new(
                        ErrorCode::Unavailable,
                        "events are not available",
                    ));
                }
                host.events(*cursor, *limit, *wait_ms)
                    .await
                    .and_then(|page| {
                        validate_page(&page, *limit)?;
                        validate_cursor(&page, *cursor)?;
                        Ok(ResponseBody::Events(page))
                    })
            }
            Operation::Command {
                command, arguments, ..
            } => {
                if capabilities.mode != Mode::Control
                    || !capabilities.commands.iter().any(|item| item.id == *command)
                {
                    return Err(BridgeError::new(
                        ErrorCode::Denied,
                        "command is not granted to this connection",
                    ));
                }
                // A connection can be revoked while its capabilities are being
                // collected. The host must also check immediately at mutation.
                host.authorize(Access::Control)?;
                command_attempted = true;
                host.command(command.clone(), arguments.clone())
                    .await
                    .and_then(|result| {
                        if result.command != *command {
                            return Err(BridgeError::new(
                                ErrorCode::Internal,
                                "host returned a different command receipt",
                            )
                            .uncertain());
                        }
                        Ok(ResponseBody::Command(result))
                    })
            }
        };
        let still_authorized = host.authorize(access).and_then(|()| {
            if host.generation()? != current {
                return Err(BridgeError::new(
                    ErrorCode::StaleGeneration,
                    "backend changed while the request was running; its result was not rebound",
                ));
            }
            Ok(())
        });
        if let Err(error) = still_authorized {
            return Err(if command_attempted {
                error.uncertain()
            } else {
                error
            });
        }
        outcome
    }
    .await;
    let body = match result {
        Ok(body) => body,
        Err(error) => ResponseBody::Error(error),
    };
    let mut response = Response {
        version: VERSION,
        id: request.id,
        generation,
        body,
    };
    if let Err(error) = encoded_len(&response, MAX_FRAME_BYTES) {
        response.body = ResponseBody::Error(if command_attempted {
            error.uncertain()
        } else {
            error
        });
    }
    response
}
