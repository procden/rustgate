//! The messages RouterOS programs send each other, as far as a terminal needs them.

/// Field ids shared by all messages.
const TO: u32 = 0xFF_0001;
const REPLY: u32 = 0xFF_0005;
const REQUEST: u32 = 0xFF_0006;
const COMMAND: u32 = 0xFF_0007;
const ERROR: u32 = 0xFF_0008;
const ERROR_TEXT: u32 = 0xFF_0009;
const OBJECT: u32 = 0xFE_0001;
/// Terminal output and input.
const DATA: u32 = 2;

pub struct Message(Vec<u8>);

impl Message {
    pub fn new(to: &[u32], command: u32) -> Self {
        let mut m = Self(b"M2".to_vec());
        m.head(0x88, TO);
        m.0.extend((to.len() as u16).to_le_bytes());
        to.iter().for_each(|v| m.0.extend(v.to_le_bytes()));
        m.number(COMMAND, command)
    }

    fn head(&mut self, kind: u8, id: u32) { self.0.extend((id | u32::from(kind) << 24).to_le_bytes()) }

    pub fn number(mut self, id: u32, v: u32) -> Self {
        self.head(0x08, id);
        self.0.extend(v.to_le_bytes());
        self
    }

    fn bytes(mut self, kind: u8, id: u32, v: &[u8]) -> Self {
        let v = &v[..v.len().min(60_000)];
        self.head(kind, id);
        self.0.extend((v.len() as u16).to_le_bytes());
        self.0.extend(v);
        self
    }

    pub fn text(self, id: u32, v: &str) -> Self { self.bytes(0x20, id, v.as_bytes()) }
    pub fn data(self, v: &[u8]) -> Self { self.bytes(0x30, DATA, v) }
    pub fn object(self, id: u32) -> Self { self.number(OBJECT, id) }

    /// Asks for an answer carrying `request`.
    pub fn expect_reply(mut self, request: u32) -> Self {
        self.head(0x01, REPLY);
        self.number(REQUEST, request)
    }

    pub fn finish(self) -> Vec<u8> { self.0 }
}

/// The fields of a received message that matter here.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Incoming {
    pub request: Option<u32>,
    pub command: Option<u32>,
    pub object: Option<u32>,
    pub error: Option<u32>,
    pub error_text: String,
    pub data: Vec<u8>,
    pub to: Vec<u32>,
    /// Plain numbers and texts with small ids, whose meaning depends on the command.
    pub numbers: Vec<(u32, u32)>,
    pub texts: Vec<(u32, String)>,
}

impl Incoming {
    /// `None` if the message is malformed.
    pub fn parse(m: &[u8]) -> Option<Self> {
        let mut r = m.strip_prefix(b"M2")?;
        let mut out = Self::default();
        while !r.is_empty() {
            let head = u32::from_le_bytes(take(&mut r)?);
            let (kind, id) = (head >> 24, head & 0xFF_FFFF);
            match kind {
                0x00 | 0x01 => {}
                0x08 => { let v = u32::from_le_bytes(take(&mut r)?); out.number(id, v) }
                0x09 => { let [v] = take(&mut r)?; out.number(id, v.into()) }
                0x10 => { take::<8>(&mut r)?; }
                0x18 => { take::<16>(&mut r)?; }
                0x20 | 0x21 | 0x28 | 0x29 | 0x30 | 0x31 => {
                    let n = if kind & 1 == 1 { let [n] = take(&mut r)?; n.into() } else { u16::from_le_bytes(take(&mut r)?).into() };
                    let v = slice(&mut r, n)?;
                    match (kind & 0xF8, id) {
                        (0x30, DATA) => out.data = v.to_vec(),
                        (0x20, ERROR_TEXT) => out.error_text = String::from_utf8_lossy(v).into_owned(),
                        (0x20, _) => out.texts.push((id, String::from_utf8_lossy(v).into_owned())),
                        _ => {}
                    }
                }
                0x80 | 0x88 | 0x90 | 0x98 => {
                    let n = usize::from(u16::from_le_bytes(take(&mut r)?));
                    let v = slice(&mut r, n * match kind { 0x80 => 1, 0x88 => 4, 0x90 => 8, _ => 16 })?;
                    if (kind, id) == (0x88, TO) { out.to = v.as_chunks::<4>().0.iter().map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect() }
                }
                0xA0 | 0xA8 | 0xB0 => for _ in 0..u16::from_le_bytes(take(&mut r)?) {
                    let n = u16::from_le_bytes(take(&mut r)?);
                    slice(&mut r, n.into())?;
                },
                _ => return None,
            }
        }
        Some(out)
    }

    fn number(&mut self, id: u32, v: u32) {
        match id {
            REQUEST => self.request = Some(v),
            COMMAND => self.command = Some(v),
            OBJECT => self.object = Some(v),
            ERROR => self.error = Some(v),
            _ => self.numbers.push((id, v)),
        }
    }
}

fn slice<'a>(r: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (a, b) = r.split_at_checked(n)?;
    *r = b;
    Some(a)
}

fn take<const N: usize>(r: &mut &[u8]) -> Option<[u8; N]> { slice(r, N)?.try_into().ok() }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip_and_damage_is_refused() {
        let m = Message::new(&[76], 0xA_0065).text(7, "vt102").number(5, 200).object(3).data(b"x\0y").expect_reply(9).finish();
        let i = Incoming::parse(&m).unwrap();
        assert_eq!((i.to.as_slice(), i.command, i.object, i.request, i.data.as_slice()), (&[76][..], Some(0xA_0065), Some(3), Some(9), &b"x\0y"[..]));
        assert_eq!((i.numbers, i.texts), (vec![(5, 200)], vec![(7, "vt102".to_owned())]));
        // Any cut either ends exactly between two fields or is an error; none may panic.
        for n in 0..m.len() { let _ = Incoming::parse(&m[..n]); }
        for (n, bad) in [(0, "empty"), (3, "half a field")] { assert_eq!(Incoming::parse(&m[..n]), None, "{bad}"); }
        assert_eq!(Incoming::parse(b"M2\x01\0\0\x77"), None);
    }
}
