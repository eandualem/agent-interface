//! The header fields of a message, without those that zbus doesn't know.
//!
//! This module isn't part of the release: `PATCH.md` says what it is for.

use zvariant::{
    Endian, Signature,
    serialized::{Data, Format},
};

use super::{FieldCode, Fields, header::MIN_MESSAGE_SIZE};
use crate::{Error, Result, utils::padding_for_n_bytes};

/// How many containers a value can be in, at most.
const MAX_DEPTH: u8 = 64;

/// How many header fields zbus knows. Their codes start at 1.
const KNOWN: usize = FieldCode::UnixFDs as usize;

/// The bytes of each header field that zbus knows.
pub(crate) struct KnownFields<'bytes, 'fds>([Option<Data<'bytes, 'fds>>; KNOWN]);

impl<'bytes, 'fds> KnownFields<'bytes, 'fds> {
    /// Find them in `message`, whose header fields end at `end`.
    ///
    /// The specification asks for all others to be ignored. Their values are only gone past, by
    /// their types and lengths: reading one fails if it names a file descriptor that didn't come
    /// along. A known field that comes twice is an error, as it is to the buses.
    pub(crate) fn find(message: &Data<'bytes, 'fds>, end: usize) -> Result<Self> {
        let mut input = Input {
            bytes: message.bytes().get(..end).ok_or(Error::InvalidField)?,
            endian: message.context().endian(),
            pos: MIN_MESSAGE_SIZE,
        };
        let mut known = [const { None }; KNOWN];
        while input.pos < end {
            input.skip_padding(8)?;
            let start = input.pos;
            let code = usize::from(input.byte()?);
            // The variant is in the array of the fields, and in the structure of its field.
            input.skip_variant(2)?;
            let index = code.checked_sub(1).ok_or(Error::InvalidField)?;
            if let Some(field) = known.get_mut(index)
                && field.replace(message.slice(start..input.pos)).is_some()
            {
                return Err(Error::InvalidField);
            }
        }

        Ok(Self(known))
    }

    /// Read their values.
    pub(crate) fn read(&self) -> Result<Fields<'_>> {
        let mut fields = Fields::new();
        for field in self.0.iter().flatten() {
            let ((code, value), _) = field.deserialize()?;
            fields.set::<zvariant::Error>(code, value)?;
        }

        Ok(fields)
    }
}

/// The header of a message, read up to `pos`.
struct Input<'m> {
    bytes: &'m [u8],
    endian: Endian,
    pos: usize,
}

impl<'m> Input<'m> {
    fn take(&mut self, len: usize) -> Result<&'m [u8]> {
        let taken = self.bytes[self.pos..]
            .get(..len)
            .ok_or(Error::InvalidField)?;
        self.pos += len;

        Ok(taken)
    }

    fn byte(&mut self) -> Result<u8> {
        self.take(1).map(|byte| byte[0])
    }

    fn length(&mut self) -> Result<usize> {
        let endian = self.endian;

        self.take(4).map(|bytes| endian.read_u32(bytes) as usize)
    }

    /// Skip the padding up to the next multiple of `alignment`, all of whose bytes must be 0.
    fn skip_padding(&mut self, alignment: usize) -> Result<()> {
        let padding = self.take(padding_for_n_bytes(self.pos, alignment))?;
        if padding.iter().any(|byte| *byte != 0) {
            return Err(Error::InvalidField);
        }

        Ok(())
    }

    /// Skip a variant in `depth` containers: the signature of its value, then the value.
    fn skip_variant(&mut self, depth: u8) -> Result<()> {
        let len = self.byte()?;
        let signature =
            Signature::from_bytes(self.take(len.into())?).map_err(|_| Error::InvalidField)?;
        // Several types in a row are parsed as a structure of them, which is longer by its
        // parentheses. D-Bus has no maybe type, which zvariant can be built with.
        if len == 0
            || signature.string_len() != usize::from(len)
            || signature.contains_maybe()
            || self.byte()? != 0
        {
            return Err(Error::InvalidField);
        }

        self.skip_value(&signature, depth + 1)
    }

    /// Skip a value of the type of `signature`, in `depth` containers.
    fn skip_value(&mut self, signature: &Signature, depth: u8) -> Result<()> {
        // This also keeps the recursion bounded.
        if depth > MAX_DEPTH {
            return Err(Error::InvalidField);
        }
        let alignment = signature.alignment(Format::DBus);
        self.skip_padding(alignment)?;

        match signature {
            // The length of a string, or of a signature, doesn't count the 0 that ends it.
            Signature::Str | Signature::ObjectPath => {
                let len = self.length()?;
                self.take(len)?;
                self.byte()?;
            }
            Signature::Signature => {
                let len = self.byte()?;
                self.take(len.into())?;
                self.byte()?;
            }
            Signature::Variant => self.skip_variant(depth)?,
            // The length of an array doesn't count the padding before its first element.
            Signature::Array(element) => {
                let len = self.length()?;
                self.skip_padding(element.alignment(Format::DBus))?;
                self.take(len)?;
            }
            Signature::Dict { .. } => {
                let len = self.length()?;
                self.skip_padding(8)?;
                self.take(len)?;
            }
            Signature::Structure(fields) => {
                for field in fields.iter() {
                    self.skip_value(field, depth + 1)?;
                }
            }
            // The values of any other type are of a fixed size, which is their alignment.
            _ => {
                self.take(alignment)?;
            }
        }

        Ok(())
    }
}
