//! Independent frames keep expansion and recovery bounded to one chunk.
use std::io::{self, ErrorKind};

pub fn compress(bytes: &[u8], level: i32) -> io::Result<Vec<u8>> {
    zstd::bulk::compress(bytes, level)
}

pub fn decompress(bytes: &[u8], expected: usize) -> io::Result<Vec<u8>> {
    let result = zstd::bulk::decompress(bytes, expected)?;
    if result.len() != expected {
        return Err(io::Error::new(
            ErrorKind::InvalidData,
            "compressed chunk length mismatch",
        ));
    }
    Ok(result)
}
