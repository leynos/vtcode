//! Measure compact JSON without retaining a second copy of the payload.
use std::io::{self, Write};

pub(super) fn serialized_size_at_most(value: &impl serde::Serialize, max_bytes: usize) -> Option<usize> {
    let mut writer = BoundedSizeWriter { bytes_written: 0, max_bytes };
    serde_json::to_writer(&mut writer, value).ok()?;
    Some(writer.bytes_written)
}

pub(super) struct BoundedSizeWriter {
    pub(super) bytes_written: usize,
    pub(super) max_bytes: usize,
}

impl Write for BoundedSizeWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let Some(new_size) = self.bytes_written.checked_add(bytes.len()) else {
            return Err(io::Error::other("serialized ACP value size overflowed"));
        };
        if new_size > self.max_bytes {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "serialized ACP value exceeded its size limit"));
        }
        self.bytes_written = new_size;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
