use std::fmt;

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop};

/// A string that is wiped from memory on drop and never printed by `Debug`.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }
    /// The plaintext. Named so that every use is easy to find in review.
    pub fn expose(&self) -> &str {
        &self.0
    }
    /// Mutable access for text-edit widgets.
    pub fn expose_mut(&mut self) -> &mut String {
        &mut self.0
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// A random password. Letters and digits that look alike are left out.
pub fn generate(length: usize, symbols: bool) -> Secret {
    const PLAIN: &[u8] = b"abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    const ALL: &[u8] = b"abcdefghijkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789!#$%&*+-=?@_";
    let set = if symbols { ALL } else { PLAIN };
    // Values past the last full round would make some characters more likely.
    let limit = 256 / set.len() * set.len();
    let mut out = String::with_capacity(length);
    while out.len() < length {
        let mut b = zeroize::Zeroizing::new([0u8; 64]);
        getrandom::fill(&mut *b).expect("operating system random generator");
        out.extend(b.iter().map(|b| usize::from(*b)).filter(|b| *b < limit).take(length - out.len()).map(|b| set[b % set.len()] as char));
    }
    Secret(out)
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_empty() { "Secret(empty)" } else { "Secret(***)" })
    }
}

#[cfg(test)]
mod generator {
    use super::generate;

    #[test]
    fn passwords_have_the_length_and_letters_asked_for() {
        let (a, b) = (generate(40, false), generate(40, true));
        assert!(a.expose().len() == 40 && a.expose().chars().all(|c| c.is_ascii_alphanumeric()));
        assert!(b.expose().len() == 40 && a != generate(40, false));
        let many = generate(4000, true);
        assert!(many.expose().contains('@') && many.expose().contains('9') && !many.expose().contains(['0', 'O', 'l', '1']));
    }
}
