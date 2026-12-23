//! Just enough protobuf reading for Apple Notes. Malformed input gives `None`.

pub enum Value<'a> {
    Int(u64),
    Bytes(&'a [u8]),
}

#[derive(Clone, Copy, Default)]
pub struct Message<'a>(&'a [u8]);

fn varint(data: &mut &[u8]) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = data.split_first()?;
        *data = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

impl<'a> Message<'a> {
    /// Checks the whole message is well formed, so later lookups can't stop early.
    pub fn parse(data: &'a [u8]) -> Option<Self> {
        let mut rest = data;
        while !rest.is_empty() {
            Self::field(&mut rest)?;
        }
        Some(Self(data))
    }

    fn field(data: &mut &'a [u8]) -> Option<(u64, Value<'a>)> {
        let tag = varint(data)?;
        let mut take = |n: usize| {
            let (head, tail) = data.split_at_checked(n)?;
            *data = tail;
            Some(head)
        };
        let value = match tag & 7 {
            0 => Value::Int(varint(data)?),
            1 => Value::Bytes(take(8)?),
            5 => Value::Bytes(take(4)?),
            2 => {
                let len = usize::try_from(varint(data)?).ok()?;
                let (head, tail) = data.split_at_checked(len)?;
                *data = tail;
                Value::Bytes(head)
            }
            _ => return None,
        };
        Some((tag >> 3, value))
    }

    fn all(self, number: u64) -> impl Iterator<Item = Value<'a>> {
        let mut rest = self.0;
        std::iter::from_fn(move || {
            while !rest.is_empty() {
                let (n, value) = Self::field(&mut rest)?;
                if n == number {
                    return Some(value);
                }
            }
            None
        })
    }

    pub fn bytes_all(self, number: u64) -> impl Iterator<Item = &'a [u8]> {
        self.all(number).filter_map(|v| match v {
            Value::Bytes(b) => Some(b),
            Value::Int(_) => None,
        })
    }

    pub fn messages(self, number: u64) -> impl Iterator<Item = Message<'a>> {
        self.bytes_all(number).filter_map(Message::parse)
    }

    pub fn bytes(self, number: u64) -> Option<&'a [u8]> {
        self.bytes_all(number).last()
    }

    pub fn message(self, number: u64) -> Option<Message<'a>> {
        self.bytes(number).and_then(Message::parse)
    }

    pub fn text(self, number: u64) -> Option<&'a str> {
        self.bytes(number).and_then(|b| std::str::from_utf8(b).ok())
    }

    pub fn int(self, number: u64) -> Option<u64> {
        self.all(number)
            .filter_map(|v| match v {
                Value::Int(n) => Some(n),
                Value::Bytes(_) => None,
            })
            .last()
    }
}
