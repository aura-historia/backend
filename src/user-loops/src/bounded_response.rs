//! Loops response bodies are read up to a fixed size, so a misbehaving endpoint cannot make a
//! caller buffer an unbounded body.

pub(crate) const MAX_RESPONSE_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BoundedReadError {
    /// The body is larger than [`MAX_RESPONSE_BYTES`].
    TooLarge,
    /// The connection failed while the body was read.
    Interrupted,
}

pub(crate) async fn read_bounded(
    mut response: reqwest::Response,
) -> Result<Vec<u8>, BoundedReadError> {
    if response
        .content_length()
        .is_some_and(|size| size > MAX_RESPONSE_BYTES as u64)
    {
        return Err(BoundedReadError::TooLarge);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| BoundedReadError::Interrupted)?
    {
        if chunk.len() > MAX_RESPONSE_BYTES - body.len() {
            return Err(BoundedReadError::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
