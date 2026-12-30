//! Один кадр stdio: четырёхбайтовая длина u32 LE и точные байты JSON.
//! Потеря границ кадра завершает сеанс, восстановление синхронизации не ищем.

use std::io::{self, Read, Write};

use super::*;

fn protocol_io(error: ProtocolError) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

pub fn read_frame(mut input: impl Read, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let mut length = [0; 4];
    loop {
        match input.read(&mut length[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    input.read_exact(&mut length[1..])?;
    let length = u32::from_le_bytes(length) as usize;
    if length == 0 || length > limit {
        return Err(protocol_io(ProtocolError::ResourceLimit));
    }

    let mut payload = vec![0; length];
    input.read_exact(&mut payload)?;
    Ok(Some(payload))
}

fn write_json(mut output: impl Write, payload: &impl Serialize, limit: usize) -> io::Result<()> {
    struct BoundedBuffer {
        data: Vec<u8>,
        limit: usize,
    }

    impl Write for BoundedBuffer {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            if data.len() > self.limit.saturating_sub(self.data.len()) {
                return Err(protocol_io(ProtocolError::ResourceLimit));
            }
            self.data.extend_from_slice(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let mut buffer = BoundedBuffer {
        data: Vec::new(),
        limit,
    };
    serde_json::to_writer(&mut buffer, payload)?;
    let len =
        u32::try_from(buffer.data.len()).map_err(|_| protocol_io(ProtocolError::ResourceLimit))?;
    output.write_all(&len.to_le_bytes())?;
    output.write_all(&buffer.data)?;
    output.flush()
}

impl Request {
    pub fn read_frame(input: impl Read) -> io::Result<Option<Self>> {
        read_frame(input, MAX_REQUEST_BYTES)?
            .map(|payload| Self::decode(&payload).map_err(protocol_io))
            .transpose()
    }

    pub fn write_frame(&self, output: impl Write) -> io::Result<()> {
        self.validate().map_err(protocol_io)?;
        write_json(output, self, MAX_REQUEST_BYTES)
    }
}

impl Response {
    pub fn read_frame(input: impl Read, request: &Request) -> io::Result<Option<Self>> {
        read_frame(input, MAX_RESPONSE_BYTES)?
            .map(|payload| Self::decode(&payload, request).map_err(protocol_io))
            .transpose()
    }

    pub fn write_frame(&self, output: impl Write, request: &Request) -> io::Result<()> {
        self.validate(request).map_err(protocol_io)?;
        write_json(output, self, MAX_RESPONSE_BYTES)
    }
}
