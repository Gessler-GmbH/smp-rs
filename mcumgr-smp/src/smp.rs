// Author: Sascha Zenglein <zenglein@gessler.de>
// Copyright (c) 2023 Gessler GmbH.

use thiserror::Error;

#[derive(Error, Debug)]
pub enum SmpError {
    #[error("payload decoding error: {0}")]
    PayloadDecodingError(#[from] Box<dyn std::error::Error>),
    #[error("smp frame decoding error")]
    InvalidFrame,
    #[error("unknown opcode: {0}")]
    UnknownOpCode(u8),
    #[error("unexpected sequence number")]
    UnexpectedSeq,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpCode {
    ReadRequest = 0,
    ReadResponse = 1,
    WriteRequest = 2,
    WriteResponse = 3,
}

impl TryFrom<u8> for OpCode {
    type Error = SmpError;

    fn try_from(num: u8) -> Result<Self, Self::Error> {
        match num {
            0 => Ok(OpCode::ReadRequest),
            1 => Ok(OpCode::ReadResponse),
            2 => Ok(OpCode::WriteRequest),
            3 => Ok(OpCode::WriteResponse),
            _ => Err(SmpError::UnknownOpCode(num)),
        }
    }
}

impl From<OpCode> for u8 {
    fn from(op: OpCode) -> Self {
        match op {
            OpCode::ReadRequest => 0,
            OpCode::ReadResponse => 1,
            OpCode::WriteRequest => 2,
            OpCode::WriteResponse => 3,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Group {
    Default,
    ApplicationManagement,
    Statistics,
    FileManagement,
    ShellManagement,
    ZephyrCommand,
    Custom(u16),
}

impl From<u16> for Group {
    fn from(num: u16) -> Self {
        match num {
            0 => Self::Default,
            1 => Self::ApplicationManagement,
            2 => Self::Statistics,
            8 => Self::FileManagement,
            9 => Self::ShellManagement,
            63 => Self::ZephyrCommand,
            num => Self::Custom(num),
        }
    }
}

impl From<Group> for u16 {
    fn from(g: Group) -> Self {
        match g {
            Group::Default => 0,
            Group::ApplicationManagement => 1,
            Group::Statistics => 2,
            Group::FileManagement => 8,
            Group::ShellManagement => 9,
            Group::ZephyrCommand => 63,
            Group::Custom(num) => num,
        }
    }
}

pub enum ReturnCode {
    Ok = 0,
    Unknown = 1,
    OutOfMemory = 2,
    // ...
    UserDefined = 256,
}

/// Definitition of a single SMP message.  
/// SMP Requests and Responses always have this format.
#[derive(Debug, Clone)]
pub struct SmpFrame<T> {
    pub operation: OpCode,
    pub flags: u8,
    pub group: Group,
    pub sequence: u8,
    pub command: u8,
    pub data: T,
}

impl<T> SmpFrame<T> {
    ///  Create new with default flags
    pub fn new(operation: OpCode, sequence: u8, group: Group, command: u8, payload: T) -> Self {
        Self {
            operation,
            flags: 0,
            group,
            sequence,
            command,
            data: payload,
        }
    }
}

impl<T> SmpFrame<T> {
    /// Encode the frame to bytes using the given encode_payload handler.  
    /// For the common CBOR serialisation, see [SmpFrame::encode_with_cbor]
    pub fn encode<E, R: AsRef<[u8]>>(
        &self,
        encode_payload: impl FnOnce(&T) -> Result<R, E>,
    ) -> Result<Vec<u8>, E> {
        let mut buf: Vec<u8> = Vec::with_capacity(12);

        let encoded = encode_payload(&self.data)?;
        let data: &[u8] = encoded.as_ref();

        buf.push(self.operation.into());
        buf.push(self.flags);
        buf.extend_from_slice(&(data.len() as u16).to_be_bytes());
        let group: u16 = self.group.into();
        buf.extend_from_slice(&group.to_be_bytes());
        buf.push(self.sequence);
        buf.push(self.command);

        buf.extend(data.iter());

        Ok(buf)
    }

    /// Decode the frame from bytes using the given decode_payload handler.  
    /// For the common CBOR serialisation, see [SmpFrame::decode_with_cbor]
    pub fn decode(
        buf: &[u8],
        decode_payload: impl FnOnce(&[u8]) -> Result<T, Box<dyn std::error::Error>>,
    ) -> Result<SmpFrame<T>, SmpError> {
        if buf.len() < 8 {
            return Err(SmpError::InvalidFrame);
        }

        let operation = OpCode::try_from(buf[0] & 0x07)?;
        let group = Group::from(u16::from_be_bytes([buf[4], buf[5]]));
        let data_len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
        let _flags = buf[1];
        let sequence = buf[6];
        let command = buf[7];

        // The header's length must describe exactly the bytes that follow it.
        // Computed in usize: `8 + data_len` overflows a u16 for lengths above 65527.
        if buf.len() != 8 + data_len {
            return Err(SmpError::InvalidFrame);
        }

        let data_buf = &buf[8..];
        let data = decode_payload(data_buf)?;

        Ok(SmpFrame::new(operation, sequence, group, command, data))
    }
}

#[cfg(feature = "payload-cbor")]
impl<T: serde::Serialize> SmpFrame<T> {
    /// Encode the frame to bytes using CBOR serialization.  
    /// This method requires Serde
    pub fn encode_with_cbor(&self) -> Vec<u8> {
        // buf cannot run out of space because it can allocate
        self.encode(|data| {
            let mut buf = Vec::new();
            match ciborium::ser::into_writer(data, &mut buf) {
                Ok(_) => Ok(buf),
                Err(e) => Err(e),
            }
        })
        .unwrap()
    }
}

#[cfg(feature = "payload-cbor")]
impl<T: serde::de::DeserializeOwned> SmpFrame<T> {
    /// Decode the frame to bytes using CBOR deserialization.  
    /// This method requires Serde
    pub fn decode_with_cbor(buf: &[u8]) -> Result<SmpFrame<T>, SmpError> {
        Self::decode(buf, |buf| {
            let x: T = ciborium::de::from_reader(buf)?;
            Ok(x)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_frame(op: u8, len: u16, body: &[u8]) -> Vec<u8> {
        let mut buf = vec![op, 0];
        buf.extend_from_slice(&len.to_be_bytes());
        buf.extend_from_slice(&[0, 1, 42, 7]);
        buf.extend_from_slice(body);
        buf
    }

    fn raw_payload(buf: &[u8]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        Ok(buf.to_vec())
    }

    #[test]
    fn opcode_try_from_every_three_bit_value() {
        assert_eq!(OpCode::try_from(0).unwrap(), OpCode::ReadRequest);
        assert_eq!(OpCode::try_from(1).unwrap(), OpCode::ReadResponse);
        assert_eq!(OpCode::try_from(2).unwrap(), OpCode::WriteRequest);
        assert_eq!(OpCode::try_from(3).unwrap(), OpCode::WriteResponse);
        for op in 4..=7 {
            assert!(matches!(
                OpCode::try_from(op),
                Err(SmpError::UnknownOpCode(n)) if n == op
            ));
        }
    }

    #[test]
    fn decode_every_opcode() {
        for op in 0..=7u8 {
            let result = SmpFrame::decode(&raw_frame(op, 2, &[0xaa, 0xbb]), raw_payload);
            match op {
                0..=3 => {
                    let frame = result.unwrap();
                    assert_eq!(frame.operation, OpCode::try_from(op).unwrap());
                    assert_eq!(frame.sequence, 42);
                    assert_eq!(frame.command, 7);
                    assert_eq!(frame.data, vec![0xaa, 0xbb]);
                }
                _ => assert!(matches!(result, Err(SmpError::UnknownOpCode(n)) if n == op)),
            }
        }
    }

    #[test]
    fn decode_ignores_version_bits_in_op_byte() {
        // Bits 3-4 of the first byte carry the SMP version, not the opcode.
        let frame = SmpFrame::decode(&raw_frame(0b0000_1001, 0, &[]), raw_payload).unwrap();
        assert_eq!(frame.operation, OpCode::ReadResponse);
    }

    #[test]
    fn decode_truncated_header() {
        let full = raw_frame(1, 0, &[]);
        for len in 0..8 {
            assert!(matches!(
                SmpFrame::decode(&full[..len], raw_payload),
                Err(SmpError::InvalidFrame)
            ));
        }
    }

    #[test]
    fn decode_body_shorter_than_length() {
        let buf = raw_frame(1, 4, &[1, 2, 3]);
        assert!(matches!(
            SmpFrame::decode(&buf, raw_payload),
            Err(SmpError::InvalidFrame)
        ));
    }

    #[test]
    fn decode_body_longer_than_length() {
        let buf = raw_frame(1, 2, &[1, 2, 3]);
        assert!(matches!(
            SmpFrame::decode(&buf, raw_payload),
            Err(SmpError::InvalidFrame)
        ));
    }

    #[test]
    fn decode_length_near_u16_max_does_not_overflow() {
        for len in [65528u16, u16::MAX] {
            let buf = raw_frame(1, len, &[0; 4]);
            assert!(matches!(
                SmpFrame::decode(&buf, raw_payload),
                Err(SmpError::InvalidFrame)
            ));
        }
    }

    #[test]
    fn decode_payload_error_is_returned() {
        let buf = raw_frame(1, 1, &[0]);
        let result: Result<SmpFrame<()>, _> = SmpFrame::decode(&buf, |_| Err("bad payload".into()));
        assert!(matches!(result, Err(SmpError::PayloadDecodingError(_))));
    }

    #[test]
    fn encode_decode_round_trip() {
        let frame = SmpFrame::new(OpCode::WriteRequest, 9, Group::Custom(300), 5, vec![1, 2]);
        let bytes = frame.encode(|d| Ok::<_, ()>(d.clone())).unwrap();
        let decoded = SmpFrame::decode(&bytes, raw_payload).unwrap();
        assert_eq!(decoded.operation, OpCode::WriteRequest);
        assert_eq!(u16::from(decoded.group), 300);
        assert_eq!(decoded.sequence, 9);
        assert_eq!(decoded.command, 5);
        assert_eq!(decoded.data, vec![1, 2]);
    }

    #[cfg(feature = "payload-cbor")]
    #[test]
    fn decode_with_cbor_rejects_malformed_payload() {
        // 0xff is a CBOR "break" with no indefinite-length item open.
        let buf = raw_frame(1, 1, &[0xff]);
        let result = SmpFrame::<std::collections::BTreeMap<String, u32>>::decode_with_cbor(&buf);
        assert!(matches!(result, Err(SmpError::PayloadDecodingError(_))));
    }

    #[cfg(feature = "payload-cbor")]
    #[test]
    fn decode_with_cbor_rejects_unknown_opcode() {
        let buf = raw_frame(5, 1, &[0xa0]);
        let result = SmpFrame::<std::collections::BTreeMap<String, u32>>::decode_with_cbor(&buf);
        assert!(matches!(result, Err(SmpError::UnknownOpCode(5))));
    }
}
