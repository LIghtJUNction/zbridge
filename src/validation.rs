use crate::*;

impl Response {
    pub(crate) fn validate_shape(&self) -> Result<(), BridgeError> {
        if self.version != VERSION {
            return Err(BridgeError::new(
                ErrorCode::UnsupportedVersion,
                "unsupported zbridge response version",
            ));
        }
        encoded_len(self, MAX_FRAME_BYTES)?;
        match &self.body {
            ResponseBody::Capabilities(value) => crate::host::validate_capabilities(value)?,
            ResponseBody::Events(value) => crate::host::validate_page(value, MAX_EVENTS as u16)?,
            ResponseBody::State(value) if value.schema_version == 0 => {
                return Err(BridgeError::invalid("invalid response state schema"));
            }
            ResponseBody::Error(value) if value.message.len() > 1024 => {
                return Err(BridgeError::invalid("invalid response error message"));
            }
            _ => {}
        }
        if !matches!(&self.body, ResponseBody::Error(_)) && self.generation.is_none() {
            return Err(BridgeError::invalid(
                "successful response has no generation",
            ));
        }
        Ok(())
    }

    /// Validate before updating a frontend model. A late response stays tied to
    /// its original request and generation, even when the user switched targets.
    /// A validation failure after sending a command leaves its effect unknown.
    pub fn validate_for(&self, request: &Request) -> Result<(), BridgeError> {
        self.validate_shape()?;
        if self.id != request.id {
            return Err(BridgeError::invalid(
                "response belongs to a different request",
            ));
        }
        if let ResponseBody::Error(error) = &self.body {
            if error.effect == Effect::MayHaveOccurred && !request.operation.is_command() {
                return Err(BridgeError::invalid(
                    "read-only response claimed command effects",
                ));
            }
            return Ok(());
        }
        if request
            .operation
            .generation()
            .is_some_and(|expected| self.generation.as_ref() != Some(expected))
        {
            return Err(BridgeError::new(
                ErrorCode::StaleGeneration,
                "response belongs to a different backend generation",
            ));
        }
        match (&request.operation, &self.body) {
            (Operation::Capabilities {}, ResponseBody::Capabilities(_)) => {}
            (Operation::State { resource, .. }, ResponseBody::State(state))
                if resource == &state.resource => {}
            (Operation::Command { command, .. }, ResponseBody::Command(result))
                if command == &result.command => {}
            (Operation::Events { cursor, limit, .. }, ResponseBody::Events(page)) => {
                crate::host::validate_page(page, *limit)?;
                crate::host::validate_cursor(page, *cursor)?;
            }
            _ => {
                return Err(BridgeError::invalid(
                    "response kind or resource does not match the request",
                ))
            }
        }
        Ok(())
    }
}
