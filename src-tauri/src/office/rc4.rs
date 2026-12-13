//! The RC4 passwords of Office 97 to 2003 (.doc and .xls), in both kinds: the first, keyed with
//! MD5, and the later "CryptoAPI" one, keyed with SHA-1. Each block of a stream has a key of its
//! own, made from the password, the file's salt and the block's number.

use sha1::{Digest as _, Sha1};

/// MD5 of some bytes, as the first kind of lock keys with it.
fn md5_of(parts: &[&[u8]]) -> [u8; 16] {
    let mut hash = md5::Context::new();
    for part in parts {
        hash.consume(part);
    }
    hash.finalize().0
}

/// The cipher itself: a key schedule, then a stream of bytes to XOR with.
struct Rc4 {
    state: [u8; 256],
    i: u8,
    j: u8,
}

impl Rc4 {
    fn new(key: &[u8]) -> Self {
        let mut state = [0u8; 256];
        for (at, slot) in state.iter_mut().enumerate() {
            *slot = at as u8;
        }
        let mut j = 0u8;
        for i in 0..256 {
            j = j.wrapping_add(state[i]).wrapping_add(key[i % key.len()]);
            state.swap(i, usize::from(j));
        }
        Self { state, i: 0, j: 0 }
    }

    fn apply(&mut self, bytes: &mut [u8]) {
        for byte in bytes {
            self.i = self.i.wrapping_add(1);
            self.j = self.j.wrapping_add(self.state[usize::from(self.i)]);
            self.state.swap(usize::from(self.i), usize::from(self.j));
            let at = self.state[usize::from(self.i)].wrapping_add(self.state[usize::from(self.j)]);
            *byte ^= self.state[usize::from(at)];
        }
    }
}

/// Which kind of RC4 lock, and what of it the file keeps.
#[derive(Debug, PartialEq)]
enum Kind {
    /// Office 97: MD5, a 40-bit hash stretched over the salt.
    Plain,
    /// Office XP and 2003: SHA-1, with a key `bits` long.
    CryptoApi { bits: u32 },
}

/// What a file's encryption header says: enough to check a password and make block keys.
#[derive(Debug)]
pub(super) struct Lock {
    kind: Kind,
    salt: Vec<u8>,
    verifier: Vec<u8>,
    verifier_hash: Vec<u8>,
    /// How many bytes the header took, which stay as they are.
    pub(super) length: usize,
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// Reads an RC4 encryption header, from its version on. `None` for any other kind of lock.
pub(super) fn lock_of(bytes: &[u8]) -> Option<Lock> {
    let (major, minor) = (u16_at(bytes, 0)?, u16_at(bytes, 2)?);
    if (major, minor) == (1, 1) {
        return Some(Lock {
            kind: Kind::Plain,
            salt: bytes.get(4..20)?.to_vec(),
            verifier: bytes.get(20..36)?.to_vec(),
            verifier_hash: bytes.get(36..52)?.to_vec(),
            length: 52,
        });
    }
    if !(2..=4).contains(&major) || minor != 2 {
        return None;
    }
    // Flags, then the header's size and the header: its algorithm must be RC4 (0x6801).
    let header_size = u32_at(bytes, 8)? as usize;
    let header = bytes.get(12..12 + header_size)?;
    let algorithm = u32_at(header, 8)?;
    if algorithm != 0 && algorithm != 0x6801 {
        return None;
    }
    let bits = match u32_at(header, 16)? {
        0 => 40,
        bits if (40..=128).contains(&bits) && bits % 8 == 0 => bits,
        _ => return None,
    };
    let verifier_at = 12 + header_size;
    let salt_size = u32_at(bytes, verifier_at)? as usize;
    if salt_size != 16 {
        return None;
    }
    let salt = bytes.get(verifier_at + 4..verifier_at + 20)?.to_vec();
    let verifier = bytes.get(verifier_at + 20..verifier_at + 36)?.to_vec();
    let hash_size = u32_at(bytes, verifier_at + 36)? as usize;
    let verifier_hash = bytes.get(verifier_at + 40..verifier_at + 40 + 20)?.to_vec();
    if hash_size != 20 {
        return None;
    }
    Some(Lock { kind: Kind::CryptoApi { bits }, salt, verifier, verifier_hash, length: verifier_at + 60 })
}

/// A password that opened a lock: makes the key of each block.
pub(super) struct Key {
    kind: Kind,
    /// What every block's key is made from: the stretched MD5, or the salted SHA-1.
    base: Vec<u8>,
}

impl Key {
    /// The key for one block, as its number makes it.
    fn of_block(&self, block: u32) -> Vec<u8> {
        let number = block.to_le_bytes();
        match self.kind {
            Kind::Plain => md5_of(&[&self.base, &number]).to_vec(),
            Kind::CryptoApi { bits } => {
                let hash = Sha1::new().chain_update(&self.base).chain_update(number).finalize();
                if bits == 40 {
                    // A 40-bit key goes in as 128 bits, the rest of them zero.
                    let mut key = hash[..5].to_vec();
                    key.resize(16, 0);
                    key
                } else {
                    hash[..(bits / 8) as usize].to_vec()
                }
            }
        }
    }

    /// Undoes the cipher over `bytes`, which start `from` bytes into their stream, in blocks of
    /// `block` bytes counted from the stream's start.
    pub(super) fn decrypt(&self, bytes: &mut [u8], from: usize, block: usize) {
        let mut done = 0;
        while done < bytes.len() {
            let at = from + done;
            let number = (at / block) as u32;
            let into = at % block;
            let take = (block - into).min(bytes.len() - done);
            let mut cipher = Rc4::new(&self.of_block(number));
            let mut skipped = vec![0u8; into];
            cipher.apply(&mut skipped);
            cipher.apply(&mut bytes[done..done + take]);
            done += take;
        }
    }
}

/// The key `password` makes for `lock`, when it is the right one.
pub(super) fn unlock(lock: &Lock, password: &str) -> Option<Key> {
    let typed: Vec<u8> = password.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let key = match lock.kind {
        Kind::Plain => {
            let first = md5_of(&[&typed]);
            let mut stretched = Vec::with_capacity(16 * 21);
            for _ in 0..16 {
                stretched.extend_from_slice(&first[..5]);
                stretched.extend_from_slice(&lock.salt);
            }
            Key { kind: Kind::Plain, base: md5_of(&[&stretched])[..5].to_vec() }
        }
        Kind::CryptoApi { bits } => Key { kind: Kind::CryptoApi { bits }, base: Sha1::new().chain_update(&lock.salt).chain_update(&typed).finalize().to_vec() },
    };
    // The verifier and its hash run on one cipher, the hash right after the verifier.
    let mut cipher = Rc4::new(&key.of_block(0));
    let mut verifier = lock.verifier.clone();
    let mut hash = lock.verifier_hash.clone();
    cipher.apply(&mut verifier);
    cipher.apply(&mut hash);
    let right = match key.kind {
        Kind::Plain => md5_of(&[&verifier]) == hash.as_slice(),
        Kind::CryptoApi { .. } => Sha1::digest(&verifier).as_slice() == hash.as_slice(),
    };
    right.then_some(key)
}

/// A header of the first kind for `password`, as Office 97 writes one, for other tests to lock with.
#[cfg(test)]
pub(super) fn plain_header(password: &str) -> Vec<u8> {
    let (lock, _) = tests::locked(Kind::Plain, password);
    [&[1u8, 0, 1, 0][..], &lock.salt, &lock.verifier, &lock.verifier_hash].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rc4_matches_its_published_test_vectors() {
        // From RFC 6229's first key, and the classic "Key"/"Plaintext" pair.
        let mut bytes = *b"Plaintext";
        Rc4::new(b"Key").apply(&mut bytes);
        assert_eq!(bytes, [0xBB, 0xF3, 0x16, 0xE8, 0xD9, 0x40, 0xAF, 0x0A, 0xD3]);
        let mut zeros = [0u8; 8];
        Rc4::new(&[1, 2, 3, 4, 5]).apply(&mut zeros);
        assert_eq!(zeros, [0xB2, 0x39, 0x63, 0x05, 0xF0, 0x3D, 0xC0, 0x27]);
    }

    /// A lock of either kind, made with `password`, as Office writes one.
    pub(super) fn locked(kind: Kind, password: &str) -> (Lock, Key) {
        let salt: Vec<u8> = (1..=16).collect();
        let lock = Lock { kind, salt, verifier: Vec::new(), verifier_hash: Vec::new(), length: 0 };
        let typed: Vec<u8> = password.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let key = match lock.kind {
            Kind::Plain => {
                let first = md5_of(&[&typed]);
                let stretched: Vec<u8> = (0..16).flat_map(|_| first[..5].iter().chain(&lock.salt).copied().collect::<Vec<_>>()).collect();
                Key { kind: Kind::Plain, base: md5_of(&[&stretched])[..5].to_vec() }
            }
            Kind::CryptoApi { bits } => Key { kind: Kind::CryptoApi { bits }, base: Sha1::new().chain_update(&lock.salt).chain_update(&typed).finalize().to_vec() },
        };
        let verifier: Vec<u8> = (100..116).collect();
        let mut hash = match key.kind {
            Kind::Plain => md5_of(&[&verifier]).to_vec(),
            Kind::CryptoApi { .. } => Sha1::digest(&verifier).to_vec(),
        };
        let mut sealed = verifier.clone();
        let mut cipher = Rc4::new(&key.of_block(0));
        cipher.apply(&mut sealed);
        cipher.apply(&mut hash);
        (Lock { verifier: sealed, verifier_hash: hash, ..lock }, key)
    }

    #[test]
    fn the_right_password_opens_either_kind_and_a_wrong_one_doesnt() {
        for kind in [Kind::Plain, Kind::CryptoApi { bits: 40 }, Kind::CryptoApi { bits: 128 }] {
            let (lock, _) = locked(kind, "kiwi");
            assert!(unlock(&lock, "kiwi").is_some());
            assert!(unlock(&lock, "Kiwi").is_none());
        }
    }

    #[test]
    fn decrypting_in_pieces_is_decrypting_at_once() {
        let (lock, key) = locked(Kind::Plain, "kiwi");
        let opened = unlock(&lock, "kiwi").unwrap();
        let plain: Vec<u8> = (0..3000u32).map(|at| (at % 251) as u8).collect();
        // Seal block by block as Office does, then open it in uneven pieces.
        let mut sealed = plain.clone();
        for (number, chunk) in sealed.chunks_mut(512).enumerate() {
            Rc4::new(&key.of_block(number as u32)).apply(chunk);
        }
        let mut whole = sealed.clone();
        opened.decrypt(&mut whole, 0, 512);
        assert_eq!(whole, plain);
        let mut part = sealed[700..1900].to_vec();
        opened.decrypt(&mut part, 700, 512);
        assert_eq!(part, plain[700..1900]);
    }

    #[test]
    fn a_written_header_reads_back_and_opens() {
        let lock = lock_of(&plain_header("kiwi")).unwrap();
        assert_eq!(lock.length, 52);
        assert!(unlock(&lock, "kiwi").is_some());
    }

    #[test]
    fn reads_both_kinds_of_header() {
        let mut plain = vec![1, 0, 1, 0];
        plain.extend([7u8; 48]);
        let lock = lock_of(&plain).unwrap();
        assert_eq!((lock.kind, lock.length, lock.salt.len()), (Kind::Plain, 52, 16));

        let mut header = vec![0u8; 32];
        header[8..12].copy_from_slice(&0x6801u32.to_le_bytes());
        header[16..20].copy_from_slice(&128u32.to_le_bytes());
        let mut api = vec![2, 0, 2, 0, 0, 0, 0, 0];
        api.extend((header.len() as u32).to_le_bytes());
        api.extend(&header);
        api.extend(16u32.to_le_bytes());
        api.extend([3u8; 32]);
        api.extend(20u32.to_le_bytes());
        api.extend([4u8; 20]);
        let lock = lock_of(&api).unwrap();
        assert_eq!((lock.kind, lock.length), (Kind::CryptoApi { bits: 128 }, api.len()));
        assert!(lock_of(&[4, 0, 4, 0]).is_none(), "an AES lock isn't RC4");
    }
}
