//! Packets with their length in front, from `pkt-line.c`.
//!
//! Only what filters need, for blocking streams.

use std::io::{self, Read, Write};

/// The most data in a packet (`LARGE_PACKET_DATA_MAX`).
pub(crate) const MAX_DATA: usize = 65520 - 4;

/// `packet_write_gently`. Longer data must be split.
pub(crate) fn write_packet(out: &mut impl Write, data: &[u8]) -> io::Result<()> {
    debug_assert!(data.len() <= MAX_DATA);
    write!(out, "{:04x}", data.len() + 4)?;
    out.write_all(data)
}

/// `packet_flush_gently`: the end of a list or of contents.
pub(crate) fn write_flush(out: &mut impl Write) -> io::Result<()> {
    out.write_all(b"0000")?;
    out.flush()
}

/// `write_packetized_from_buf_no_flush`: contents of any length.
pub(crate) fn write_contents(out: &mut impl Write, data: &[u8]) -> io::Result<()> {
    data.chunks(MAX_DATA)
        .try_for_each(|chunk| write_packet(out, chunk))
}

/// `packet_read`: the data of a packet, or `None` for a flush packet. Like
/// git here, this takes other packets without data for a flush packet.
pub(crate) fn read_packet(input: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut header = [0; 4];
    input.read_exact(&mut header)?;
    let len = header.iter().try_fold(0, |len, &digit| {
        Some(len << 4 | char::from(digit).to_digit(16)? as usize)
    });
    match len {
        Some(0..=2 | 4) => Ok(None),
        Some(len) if len > 4 && len - 4 <= MAX_DATA => {
            let mut data = vec![0; len - 4];
            input.read_exact(&mut data)?;
            Ok(Some(data))
        }
        _ => {
            let header = header.escape_ascii();
            let message = format!("protocol error: bad line length '{header}'");
            Err(io::Error::new(io::ErrorKind::InvalidData, message))
        }
    }
}

/// `packet_read_line_gently`: a packet without the line break at its end.
pub(crate) fn read_line(input: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let line = read_packet(input)?;
    Ok(line.map(|mut line| {
        line.pop_if(|last| *last == b'\n');
        line
    }))
}

/// `read_packetized_to_strbuf`: contents up to the flush packet.
pub(crate) fn read_contents(input: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    while let Some(packet) = read_packet(input)? {
        data.extend(packet);
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_are_read_back() {
        let long = vec![b'x'; MAX_DATA * 2 + 1];
        for data in [&b""[..], b"0000", b"a\n", &long[..MAX_DATA], &long] {
            let mut stream = Vec::new();
            write_contents(&mut stream, data).unwrap();
            write_flush(&mut stream).unwrap();
            assert_eq!(read_contents(&mut &stream[..]).unwrap(), data);
        }
        assert_eq!(read_line(&mut &b"0006a\n"[..]).unwrap().unwrap(), b"a");
    }

    #[test]
    fn bad_packets_are_errors() {
        for stream in ["", "000", "0003", "zzzz", "+005a", "0006a", "fff5", "ffff"] {
            assert!(read_packet(&mut stream.as_bytes()).is_err(), "{stream}");
        }
    }
}
