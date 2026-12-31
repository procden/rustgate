//! Sign-in and encryption of the WinBox service.
//!
//! MikroTik does not document either. This follows the analysis published by Margin Research: a
//! password-authenticated key exchange (EC-SRP on Curve25519 in Weierstrass form, with SHA-256),
//! then AES-128-CBC and HMAC-SHA1 with one key pair for each direction. The password itself is not
//! sent, and a server that does not know it cannot complete the exchange.

use aes::Aes128;
use cbc::cipher::{BlockModeDecrypt as _, BlockModeEncrypt as _, KeyIvInit as _, block_padding::NoPadding};
use curve25519_dalek::{EdwardsPoint, Scalar, edwards::CompressedEdwardsY, traits::IsIdentity as _};
use fiat_crypto::curve25519_64::*;
use hmac::{Hmac, KeyInit as _, Mac as _};
use sha1::Sha1;
use sha2::{Digest as _, Sha256};
use subtle::ConstantTimeEq as _;

const SEND: &[u8] = b"On the client side, this is the send key; on the server side, it is the receive key.";
const RECEIVE: &[u8] = b"On the client side, this is the receive key; on the server side, it is the send key.";

/// An element of the field modulo 2^255 - 19.
#[derive(Clone, Copy)]
struct Fe(fiat_25519_tight_field_element);

impl Fe {
    fn small(n: u8) -> Self {
        let mut b = [0; 32];
        b[31] = n;
        Self::from_be(b)
    }

    /// Any 256-bit big-endian number, reduced.
    fn from_be(mut b: [u8; 32]) -> Self {
        b.reverse();
        let top = b[31] >> 7;
        let low = Self::from_le(b);
        // 2^255 is 19 modulo the prime.
        if top == 1 { low.add(Self::small(19)) } else { low }
    }

    /// Ignores the highest bit.
    fn from_le(mut b: [u8; 32]) -> Self {
        b[31] &= 0x7F;
        let mut out = fiat_25519_tight_field_element([0; 5]);
        fiat_25519_from_bytes(&mut out, &b);
        Self(out)
    }

    fn to_le(self) -> [u8; 32] {
        let mut b = [0; 32];
        fiat_25519_to_bytes(&mut b, &self.0);
        b
    }

    fn to_be(self) -> [u8; 32] {
        let mut b = self.to_le();
        b.reverse();
        b
    }

    fn odd(self) -> bool { self.to_le()[0] & 1 == 1 }
    fn is_zero(self) -> bool { self.to_le() == [0; 32] }

    fn loose(self) -> fiat_25519_loose_field_element {
        let mut out = fiat_25519_loose_field_element([0; 5]);
        fiat_25519_relax(&mut out, &self.0);
        out
    }

    fn carry(l: fiat_25519_loose_field_element) -> Self {
        let mut out = fiat_25519_tight_field_element([0; 5]);
        fiat_25519_carry(&mut out, &l);
        Self(out)
    }

    fn add(self, o: Self) -> Self {
        let mut l = fiat_25519_loose_field_element([0; 5]);
        fiat_25519_add(&mut l, &self.0, &o.0);
        Self::carry(l)
    }

    fn sub(self, o: Self) -> Self {
        let mut l = fiat_25519_loose_field_element([0; 5]);
        fiat_25519_sub(&mut l, &self.0, &o.0);
        Self::carry(l)
    }

    fn mul(self, o: Self) -> Self {
        let mut out = fiat_25519_tight_field_element([0; 5]);
        fiat_25519_carry_mul(&mut out, &self.loose(), &o.loose());
        Self(out)
    }

    fn neg(self) -> Self { Self::small(0).sub(self) }

    /// `self ^ (2^bits - minus)`, for the fixed public exponents below.
    fn pow(self, bits: usize, minus: u8) -> Self {
        // 2^bits - minus, little-endian.
        let mut e = [0xFF_u8; 32];
        e[0] = 0u8.wrapping_sub(minus);
        (0..bits).rev().fold(Self::small(1), |r, i| {
            let r = r.mul(r);
            if e[i / 8] >> (i % 8) & 1 == 1 { r.mul(self) } else { r }
        })
    }

    /// `self ^ (p - 2)`; zero stays zero.
    fn invert(self) -> Self { self.pow(255, 21) }

    fn sqrt(self) -> Option<Self> {
        // The exponents are (p + 3) / 8 and (p - 1) / 4.
        let r = self.pow(252, 2);
        let r = if r.mul(r).sub(self).is_zero() { r } else { r.mul(Self::small(2).pow(253, 5)) };
        r.mul(r).sub(self).is_zero().then_some(r)
    }
}

fn a() -> Fe {
    let mut b = [0; 32];
    b[28..].copy_from_slice(&486_662_u32.to_be_bytes());
    Fe::from_be(b)
}

/// One root of v^2 = u^3 + A u^2 + u.
fn root(u: Fe) -> Option<Fe> {
    u.mul(u.mul(u.add(a())).add(Fe::small(1))).sqrt().filter(|v| !v.is_zero())
}

/// The factor between the Montgomery and Edwards forms: a root of -(A + 2). Which one does not
/// matter as long as both directions use the same.
fn factor() -> Fe { a().add(Fe::small(2)).neg().sqrt().expect("known to be a square") }

/// The curve point with this `u` whose `v` is odd or even.
fn lift(u: Fe, odd: bool) -> Option<EdwardsPoint> {
    let v = root(u)?;
    let v = if v.odd() == odd { v } else { v.neg() };
    let below = u.add(Fe::small(1));
    if below.is_zero() { return None }
    let x = factor().mul(u).mul(v.invert());
    let mut y = u.sub(Fe::small(1)).mul(below.invert()).to_le();
    y[31] |= u8::from(x.odd()) << 7;
    CompressedEdwardsY(y).decompress()
}

/// `u`, big-endian, and whether `v` is odd.
fn coordinates(p: &EdwardsPoint) -> Option<([u8; 32], bool)> {
    let y = p.compress().0;
    let (x_odd, y, one) = (y[31] >> 7 == 1, Fe::from_le(y), Fe::small(1));
    let u = one.add(y).mul(one.sub(y).invert());
    let v = root(u)?;
    let v = if factor().mul(u).mul(v.invert()).odd() == x_odd { v } else { v.neg() };
    Some((u.to_be(), v.odd()))
}

/// Turns a hash into a point nobody knows the logarithm of.
fn hash_to_point(x: &[u8; 32]) -> EdwardsPoint {
    let mut x = sha(&[x]);
    loop {
        if let Some(p) = lift(Fe::from_be(sha(&[&x])), true) { return p }
        for b in x.iter_mut().rev() {
            *b = b.wrapping_add(1);
            if *b != 0 { break }
        }
    }
}

fn generator() -> EdwardsPoint { lift(Fe::small(9), false).expect("the standard base point") }

fn sha(parts: &[&[u8]]) -> [u8; 32] {
    parts.iter().fold(Sha256::new(), |h, p| h.chain_update(p)).finalize().into()
}

fn scalar(mut be: [u8; 32]) -> Scalar {
    be.reverse();
    Scalar::from_bytes_mod_order(be)
}

/// What only the password can produce: the secret multiplier and the point derived from it.
fn verifier(user: &str, password: &str, salt: &[u8]) -> Option<(Scalar, EdwardsPoint, EdwardsPoint)> {
    let i = scalar(sha(&[salt, &sha(&[user.as_bytes(), b":", password.as_bytes()])]));
    let public = generator() * i;
    Some((i, public, hash_to_point(&coordinates(&public)?.0)))
}

pub fn random<const N: usize>() -> anyhow::Result<[u8; N]> {
    let mut b = [0; N];
    getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("no secure random numbers: {e}"))?;
    Ok(b)
}

/// A public key as sent: `u` and the parity of `v`.
fn public_bytes(p: &EdwardsPoint) -> Option<[u8; 33]> {
    let (u, odd) = coordinates(p)?;
    let mut out = [u8::from(odd); 33];
    out[..32].copy_from_slice(&u);
    Some(out)
}

pub struct Login { secret: Scalar, pub public: [u8; 33] }

/// Both proofs that the password is known, and the keys that follow from it.
pub struct Agreed { pub client: [u8; 32], pub server: [u8; 32], secret: [u8; 32] }

impl Login {
    pub fn new(secret: [u8; 32]) -> Option<Self> {
        let secret = scalar(secret);
        Some(Self { secret, public: public_bytes(&(generator() * secret))? })
    }

    /// `reply` is the server's public key and salt. `None` if the key is not usable.
    pub fn agree(&self, reply: &[u8; 49], user: &str, password: &str) -> Option<Agreed> {
        let (i, _, mask) = verifier(user, password, &reply[33..])?;
        let theirs = lift(Fe::from_be(reply[..32].try_into().ok()?), reply[32] & 1 == 1)? + mask;
        let j = sha(&[&self.public[..32], &reply[..32]]);
        let shared = theirs * (i * scalar(j) + self.secret);
        if theirs.is_small_order() || shared.is_identity() { return None }
        Some(Agreed::new(&j, &coordinates(&shared)?.0))
    }
}

/// The router's side of the exchange, for tests without a router.
#[doc(hidden)]
pub struct Host { secret: Scalar, pub reply: [u8; 49], verifier: EdwardsPoint }

impl Host {
    pub fn new(secret: [u8; 32], salt: [u8; 16], user: &str, password: &str) -> Option<Self> {
        let (_, public, mask) = verifier(user, password, &salt)?;
        let secret = scalar(secret);
        let mut reply = [0; 49];
        reply[..33].copy_from_slice(&public_bytes(&(generator() * secret - mask))?);
        reply[33..].copy_from_slice(&salt);
        Some(Self { secret, reply, verifier: public })
    }

    pub fn agree(&self, public: &[u8; 33]) -> Option<Agreed> {
        let j = sha(&[&public[..32], &self.reply[..32]]);
        let theirs = lift(Fe::from_be(public[..32].try_into().ok()?), public[32] & 1 == 1)?;
        Some(Agreed::new(&j, &coordinates(&((theirs + self.verifier * scalar(j)) * self.secret))?.0))
    }
}

impl Agreed {
    fn new(j: &[u8; 32], z: &[u8; 32]) -> Self {
        let client = sha(&[j, z]);
        Self { client, server: sha(&[j, &client, z]), secret: sha(&[z]) }
    }

    pub fn accepts_server(&self, proof: &[u8]) -> bool { self.server.ct_eq(proof).into() }

    /// Keys for sending and for receiving.
    pub fn client_keys(&self) -> (Keys, Keys) { (Keys::new(&self.secret, SEND), Keys::new(&self.secret, RECEIVE)) }
    #[doc(hidden)]
    pub fn host_keys(&self) -> (Keys, Keys) { let (a, b) = self.client_keys(); (b, a) }
}

fn mac(key: &[u8], parts: &[&[u8]]) -> [u8; 20] {
    let mut m = Hmac::<Sha1>::new_from_slice(key).expect("any length works");
    parts.iter().for_each(|p| m.update(p));
    m.finalize().into_bytes().into()
}

/// Encrypts and authenticates one direction.
pub struct Keys { cipher: [u8; 16], mac: [u8; 20] }

impl Keys {
    fn new(secret: &[u8; 32], direction: &[u8]) -> Self {
        let seed = Sha1::new().chain_update(secret).chain_update([0; 40]).chain_update(direction).chain_update([0xF2; 40]).finalize();
        let extracted = mac(&[0; 64], &[&seed[..16]]);
        let first = mac(&extracted, &[&[1]]);
        let second = mac(&extracted, &[&first, &[2]]);
        let all = [first, second].concat();
        Self { cipher: all[..16].try_into().expect("16 bytes"), mac: all[16..36].try_into().expect("20 bytes") }
    }

    /// Returns the initialisation vector followed by the ciphertext.
    pub fn seal(&self, message: &[u8], iv: [u8; 16]) -> Vec<u8> {
        let mut b = [message, &mac(&self.mac, &[message])].concat();
        let pad = 15 - b.len() % 16;
        b.resize(b.len() + pad + 1, pad as u8);
        let n = b.len();
        cbc::Encryptor::<Aes128>::new(&self.cipher.into(), &iv.into()).encrypt_padded::<NoPadding>(&mut b, n).expect("whole blocks");
        [&iv[..], &b].concat()
    }

    /// `None` if the message was changed on the way. The caller must then end the connection.
    pub fn open(&self, sealed: &[u8]) -> Option<Vec<u8>> {
        let (iv, body) = sealed.split_first_chunk::<16>()?;
        let mut b = body.to_vec();
        cbc::Decryptor::<Aes128>::new(&self.cipher.into(), &(*iv).into()).decrypt_padded::<NoPadding>(&mut b).ok()?;
        let pad = *b.last()?;
        let filler = b.split_off(b.len().checked_sub(usize::from(pad) + 1)?);
        if pad > 15 || filler.iter().any(|f| *f != pad) { return None }
        let (message, tag) = b.split_last_chunk::<20>()?;
        bool::from(mac(&self.mac, &[message]).ct_eq(tag)).then(|| message.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> { (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect() }

    /// Values from an independent implementation that signs in to RouterOS 6.49 and 7.25.
    #[test]
    fn matches_reference_values() {
        let count = |from: u8| std::array::from_fn(|i| from + i as u8);
        let (user, password) = ("admin", "p@ss wörd");
        let login = Login::new(count(1)).unwrap();
        assert_eq!(login.public.to_vec(), hex("718f0034ba92aade2eb5495170db6aa13f5d8c29f2c575942eb2d6390788a50a01"));
        let host = Host::new(count(101), std::array::from_fn(|i| i as u8), user, password).unwrap();
        assert_eq!(host.reply.to_vec(), hex("6cab8c4eb1f5bf21a2d7e0add8e088c090cf7ba792c0bfbecf711b83b615809700000102030405060708090a0b0c0d0e0f"));
        let agreed = login.agree(&host.reply, user, password).unwrap();
        assert_eq!(agreed.client.to_vec(), hex("7b69c9cb26348f0a9f422b70022191cb99645bbcec39efcbf7a67715a6c7f24b"));
        assert!(agreed.accepts_server(&hex("ad1456e3ea76a3f178c6e84658785714852d4d9706a763652dfa5eeb66b9f0e1")));
        let (send, receive) = agreed.client_keys();
        assert_eq!(send.seal(b"M2 hello", [0; 16]), hex("00000000000000000000000000000000036fe42d894403ec50cb310217869bc32ae0e37b11b406805cb128c8ac91a02b"));
        assert_eq!(receive.cipher.to_vec(), hex("685aff73227523c67ce8da6925eed988"));
        assert_eq!(host.agree(&login.public).unwrap().client, agreed.client);
        for (x, u) in [(&b""[..], "39726ebcb32952f1e4b1fd47e35bbad96b11ab337d52eae5b79e7de5641676d8"), (b"a", "6f9535773ef1409ae22d51dd63972ca3a4d8228b6a248a38ba6deb5ee97f6a41"),
            (b"b", "06684bb1afab5ab43470b3a7831a85fd1962c8645bc976be0ea18bfed44ff7c6"), (b"c", "3d9df49840c0efd3e1fec49401a8d6fb1786bfb11111a6763ae87f3ef8280228")] {
            let mut b = [0; 32];
            b[..x.len()].copy_from_slice(x);
            assert_eq!(coordinates(&hash_to_point(&b)).unwrap(), (hex(u).try_into().unwrap(), true));
        }
    }

    #[test]
    fn both_sides_agree_only_with_the_same_password() {
        for _ in 0..40 {
            let (login, host) = (Login::new(random().unwrap()).unwrap(), Host::new(random().unwrap(), random().unwrap(), "u", "right").unwrap());
            let theirs = host.agree(&login.public).unwrap();
            let good = login.agree(&host.reply, "u", "right").unwrap();
            assert!(good.accepts_server(&theirs.server) && good.client == theirs.client);
            for (user, password) in [("u", "wrong"), ("v", "right"), ("u", "")] {
                assert!(!login.agree(&host.reply, user, password).unwrap().accepts_server(&theirs.server));
            }
        }
        // A key that is not on the curve, and one of tiny order.
        let login = Login::new(random().unwrap()).unwrap();
        let mut bad = [0; 49];
        assert!(login.agree(&bad, "u", "p").is_none());
        bad[31] = 2;
        assert!((0..20).any(|i| { bad[31] = i; login.agree(&bad, "u", "p").is_none() }));
    }

    #[test]
    fn field_arithmetic() {
        let mut x = [0xFF; 32];
        assert_eq!(Fe::from_be(x).to_be()[31], 37, "2^256 - 1 is 37 modulo the prime");
        x[31] = 7;
        let f = Fe::from_be(x);
        assert_eq!(f.mul(f.invert()).to_be(), Fe::small(1).to_be());
        assert!(f.sub(f).is_zero() && f.add(f.neg()).is_zero());
        assert_eq!(f.mul(f).sqrt().map(|r| r.mul(r).to_be()), Some(f.mul(f).to_be()));
        assert!(Fe::small(2).sqrt().is_none());
    }

    #[test]
    fn changed_messages_are_refused() {
        let (login, host) = (Login::new(random().unwrap()).unwrap(), Host::new(random().unwrap(), [1; 16], "u", "p").unwrap());
        let ((send, receive), (host_send, host_receive)) = (login.agree(&host.reply, "u", "p").unwrap().client_keys(), host.agree(&login.public).unwrap().host_keys());
        for n in [0, 1, 11, 12, 13, 27, 28, 1000] {
            let m = vec![9; n];
            let sealed = send.seal(&m, random().unwrap());
            assert_eq!(host_receive.open(&sealed).as_ref(), Some(&m));
            assert_eq!(receive.open(&host_send.seal(&m, [3; 16])), Some(m));
            for i in 0..sealed.len().min(80) { let mut s = sealed.clone(); s[i] ^= 1; assert_eq!(host_receive.open(&s), None, "{n} {i}"); }
            assert!(receive.open(&sealed).is_none(), "accepted the wrong direction");
        }
        for short in [&[][..], &[0; 16], &[0; 17], &[0; 32]] { assert!(receive.open(short).is_none()); }
    }
}
