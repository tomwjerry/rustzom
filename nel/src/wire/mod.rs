// SPDX-License-Identifier: AGPL-3.0-or-later

//! The NeL buffered TCP transport, CMessage envelope, and binary IStream fields.

mod binary;
mod frame;
mod message;
pub(crate) mod naming;
pub use self::naming::{Address, Service};
mod peer;
mod text;

pub(crate) use frame::{decode_length, encode_length};

pub use binary::{BinaryReader, BinaryWriter};
pub use frame::{DEFAULT_FRAME_LIMIT, FrameCodec};
pub use message::{Message, MessageKind, StreamFormat};
pub use peer::PeerIdentification;
pub use text::TextReader;
