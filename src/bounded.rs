use crate::{BridgeError, ErrorCode, Request, Response, MAX_FRAME_BYTES};
use serde::Serialize;
use std::io::{self, Write};

struct Counter {
    bytes: usize,
    limit: usize,
}

impl Write for Counter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit.saturating_sub(self.bytes) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "bridge value exceeds its byte limit",
            ));
        }
        self.bytes += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Checks the serialized size without allocating a second copy of the value.
pub fn encoded_len<T: Serialize + ?Sized>(value: &T, limit: usize) -> Result<usize, BridgeError> {
    let mut counter = Counter { bytes: 0, limit };
    serde_json::to_writer(&mut counter, value).map_err(|_| {
        BridgeError::new(ErrorCode::TooLarge, "bridge value exceeds its byte limit")
    })?;
    Ok(counter.bytes)
}

pub fn decode_request(bytes: &[u8]) -> Result<Request, BridgeError> {
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(BridgeError::new(
            ErrorCode::TooLarge,
            "bridge request frame is too large",
        ));
    }
    let request: Request = serde_json::from_slice(bytes)
        .map_err(|_| BridgeError::invalid("invalid bridge request"))?;
    request.validate()?;
    Ok(request)
}

pub fn encode_request(request: &Request) -> Result<Vec<u8>, BridgeError> {
    request.validate()?;
    let bytes = encoded_len(request, MAX_FRAME_BYTES)?;
    let mut output = Vec::with_capacity(bytes);
    serde_json::to_writer(&mut output, request)
        .map_err(|_| BridgeError::new(ErrorCode::Internal, "cannot encode bridge request"))?;
    Ok(output)
}

pub fn encode_response(response: &Response) -> Result<Vec<u8>, BridgeError> {
    let bytes = encoded_len(response, MAX_FRAME_BYTES)?;
    let mut output = Vec::with_capacity(bytes);
    serde_json::to_writer(&mut output, response)
        .map_err(|_| BridgeError::new(ErrorCode::Internal, "cannot encode bridge response"))?;
    Ok(output)
}

pub fn decode_response(bytes: &[u8]) -> Result<Response, BridgeError> {
    if bytes.len() > MAX_FRAME_BYTES {
        return Err(BridgeError::new(
            ErrorCode::TooLarge,
            "bridge response frame is too large",
        ));
    }
    let response: Response = serde_json::from_slice(bytes)
        .map_err(|_| BridgeError::invalid("invalid bridge response"))?;
    response.validate_shape()?;
    Ok(response)
}
