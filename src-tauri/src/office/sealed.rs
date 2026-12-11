//! LibreOffice documents under a password. LibreOffice locks each part of the package on its own
//! and lists how in `META-INF/manifest.xml`; since 24.2 it can also lock the whole package as one
//! part, `encrypted-package`. Three locks are read: AES-GCM with Argon2id (LibreOffice 24.2 and
//! later), AES-CBC with PBKDF2 (3.4 to 7.6) and Blowfish-CFB (OpenOffice). Perli only reads: it
//! never locks anything.

use std::collections::HashMap;
use std::io::{Read as _, Seek};
use std::sync::{Arc, Mutex};

use aes_gcm::aead::Aead as _;
use aes_gcm::{Aes256Gcm, KeyInit as _};
use blowfish::cipher::BlockCipherEncrypt as _;
use hmac::SimpleHmacReset;
use sha1::Sha1;
use sha2::{Digest, Sha256};

use super::locked::Cipher;
use super::{attribute, walk, Node};

/// The part LibreOffice 24.2 locks the whole package into.
pub(super) const WHOLE: &str = "encrypted-package";
/// LibreOffice uses 100,000; a file asking for far more would keep Perli busy for nothing.
const MOST_ROUNDS: u32 = 10_000_000;
/// Argon2's memory, in KiB: LibreOffice asks for 64 MiB, and a file asking for more than 1 GiB is
/// refused.
const MOST_MEMORY: u32 = 1024 * 1024;
const MOST_PASSES: u32 = 64;
const MOST_LANES: u32 = 64;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Algorithm {
    AesCbc,
    AesGcm,
    BlowfishCfb,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Derivation {
    Pbkdf2 { rounds: u32 },
    Argon2 { passes: u32, memory: u32, lanes: u32 },
}

/// How one part is locked, as the manifest says.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Lock {
    algorithm: Algorithm,
    start: Vec<u8>,
    salt: Vec<u8>,
    derivation: Derivation,
    key_size: usize,
    /// The start key is SHA-256 of the password, or SHA-1 in OpenOffice's lock.
    sha256: bool,
    /// The part's size once open, which a wrong password almost never gives.
    size: Option<usize>,
}

/// The locked parts a manifest lists, by name. `Err` when one is locked in a way Perli doesn't
/// know.
pub(super) fn locks(manifest: &str) -> Result<HashMap<String, Lock>, String> {
    let mut found = HashMap::new();
    let mut unknown = None;
    // The part being read, and its lock as far as read.
    let mut part: Option<(String, Option<usize>)> = None;
    let mut lock: Option<Lock> = None;
    walk(manifest, |node| match node {
        Node::Open("file-entry", start) => {
            part = attribute(start, "full-path").map(|name| (name, attribute(start, "size").and_then(|size| size.parse().ok())));
            lock = None;
        }
        Node::Open("encryption-data", _) => {
            lock = Some(Lock {
                algorithm: Algorithm::BlowfishCfb,
                start: Vec::new(),
                salt: Vec::new(),
                derivation: Derivation::Pbkdf2 { rounds: 1024 },
                key_size: 16,
                sha256: false,
                size: part.as_ref().and_then(|(_, size)| *size),
            });
        }
        Node::Open("algorithm", start) => {
            let Some(lock) = lock.as_mut() else { return };
            let name = attribute(start, "algorithm-name").unwrap_or_default();
            lock.algorithm = if name.ends_with("aes256-gcm") {
                Algorithm::AesGcm
            } else if name.ends_with("aes256-cbc") || name.ends_with("aes192-cbc") || name.ends_with("aes128-cbc") {
                Algorithm::AesCbc
            } else if name == "Blowfish CFB" {
                Algorithm::BlowfishCfb
            } else {
                unknown = Some(name);
                return;
            };
            lock.start = base64(&attribute(start, "initialisation-vector").unwrap_or_default());
        }
        Node::Open("start-key-generation", start) => {
            let Some(lock) = lock.as_mut() else { return };
            let name = attribute(start, "start-key-generation-name").unwrap_or_default().to_ascii_lowercase();
            lock.sha256 = name.ends_with("sha256");
            if !lock.sha256 && !name.ends_with("sha1") {
                unknown = Some(name);
            }
        }
        Node::Open("key-derivation", start) => {
            let Some(lock) = lock.as_mut() else { return };
            let name = attribute(start, "key-derivation-name").unwrap_or_default();
            let number = |name: &str| attribute(start, name).and_then(|value| value.parse::<u32>().ok());
            lock.salt = base64(&attribute(start, "salt").unwrap_or_default());
            lock.key_size = attribute(start, "key-size").and_then(|size| size.parse().ok()).unwrap_or(if lock.algorithm == Algorithm::BlowfishCfb { 16 } else { 32 });
            lock.derivation = if name == "PBKDF2" {
                Derivation::Pbkdf2 { rounds: number("iteration-count").unwrap_or(1024) }
            } else if name.to_ascii_lowercase().ends_with("argon2id") {
                Derivation::Argon2 { passes: number("argon2-iterations").unwrap_or(3), memory: number("argon2-memory").unwrap_or(65_536), lanes: number("argon2-lanes").unwrap_or(4) }
            } else {
                unknown = Some(name);
                return;
            };
        }
        Node::Close("file-entry") => {
            if let (Some((name, _)), Some(lock)) = (part.take(), lock.take()) {
                found.insert(name, lock);
            }
        }
        _ => {}
    });
    match unknown {
        Some(_) => Err("It is locked in a way Perli doesn't know. LibreOffice opens it".into()),
        None => Ok(found),
    }
}

fn base64(text: &str) -> Vec<u8> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(text.trim()).unwrap_or_default()
}

/// A LibreOffice document opened with its password: each part opens the first time it is read.
pub(crate) struct Unlocked {
    sha1: [u8; 20],
    sha256: [u8; 32],
    locks: HashMap<String, Lock>,
    opened: Mutex<HashMap<String, Arc<Vec<u8>>>>,
}

impl Unlocked {
    pub(super) fn new(password: &str, locks: HashMap<String, Lock>) -> Unlocked {
        Unlocked { sha1: Sha1::digest(password.as_bytes()).into(), sha256: Sha256::digest(password.as_bytes()).into(), locks, opened: Mutex::new(HashMap::new()) }
    }

    pub(super) fn has(&self, name: &str) -> bool {
        self.locks.contains_key(name)
    }

    /// The part named, opened. `None` when the password doesn't open it, or it is bigger than
    /// `most`.
    pub(super) fn part<R: std::io::Read + Seek>(&self, zip: &mut zip::ZipArchive<R>, name: &str, most: u64) -> Option<Arc<Vec<u8>>> {
        if let Some(opened) = self.opened.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(name) {
            return Some(opened.clone());
        }
        let lock = self.locks.get(name)?;
        let entry = zip.by_name_raw(name.as_bytes()).ok()?;
        if entry.compressed_size() > most || lock.size.is_some_and(|size| size as u64 > most) {
            return None;
        }
        let mut sealed = Vec::with_capacity(entry.compressed_size() as usize);
        entry.take(most).read_to_end(&mut sealed).ok()?;
        let opened = Arc::new(self.open(lock, &sealed, most)?);
        self.opened.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(name.to_string(), opened.clone());
        Some(opened)
    }

    fn open(&self, lock: &Lock, sealed: &[u8], most: u64) -> Option<Vec<u8>> {
        let start: &[u8] = if lock.sha256 { &self.sha256 } else { &self.sha1 };
        let key = key(lock, start)?;
        let plain = match lock.algorithm {
            Algorithm::AesCbc => {
                if sealed.is_empty() || !sealed.len().is_multiple_of(16) {
                    return None;
                }
                let mut plain = Cipher::new(&key).ok()?.chained(sealed, &lock.start);
                // ISO 10126: the last byte says how many bytes of filling end it.
                let filling = usize::from(*plain.last()?);
                if filling == 0 || filling > 16 || filling > plain.len() {
                    return None;
                }
                plain.truncate(plain.len() - filling);
                plain
            }
            Algorithm::AesGcm => {
                let cipher = Aes256Gcm::new_from_slice(&key).ok()?;
                let nonce = aes_gcm::Nonce::<aes_gcm::aead::consts::U12>::try_from(lock.start.as_slice()).ok()?;
                cipher.decrypt(&nonce, sealed).ok()?
            }
            Algorithm::BlowfishCfb => blowfish_cfb(&key, &lock.start, sealed)?,
        };
        // A part is squeezed before it is locked, unless it was a picture already squeezed.
        let mut inflated = Vec::new();
        let squeezed = flate2::read::DeflateDecoder::new(plain.as_slice()).take(most).read_to_end(&mut inflated).is_ok();
        let fits = |bytes: &[u8]| lock.size.is_none_or(|size| bytes.len() == size);
        if squeezed && !inflated.is_empty() && fits(&inflated) {
            Some(inflated)
        } else if lock.size.is_some() && fits(&plain) {
            Some(plain)
        } else {
            None
        }
    }
}

/// The key a part is locked with, from the password's start key.
fn key(lock: &Lock, start: &[u8]) -> Option<Vec<u8>> {
    if !(16..=32).contains(&lock.key_size) {
        return None;
    }
    let mut key = vec![0u8; lock.key_size];
    match lock.derivation {
        Derivation::Pbkdf2 { rounds } => {
            if rounds == 0 || rounds > MOST_ROUNDS {
                return None;
            }
            pbkdf2::pbkdf2::<SimpleHmacReset<Sha1>>(start, &lock.salt, rounds, &mut key).ok()?;
        }
        Derivation::Argon2 { passes, memory, lanes } => {
            if passes > MOST_PASSES || memory > MOST_MEMORY || lanes > MOST_LANES {
                return None;
            }
            let params = argon2::Params::new(memory, passes, lanes, Some(lock.key_size)).ok()?;
            argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params).hash_password_into(start, &lock.salt, &mut key).ok()?;
        }
    }
    Some(key)
}

/// Blowfish in 64-bit CFB, as OpenOffice locked a part: no filling, so any length.
fn blowfish_cfb(key: &[u8], start: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
    let cipher = <blowfish::Blowfish as blowfish::cipher::KeyInit>::new_from_slice(key).ok()?;
    let mut before: [u8; 8] = start.get(..8)?.try_into().ok()?;
    let mut plain = Vec::with_capacity(sealed.len());
    for chunk in sealed.chunks(8) {
        let mut mask: blowfish::cipher::Block<blowfish::Blowfish> = before.into();
        cipher.encrypt_block(&mut mask);
        plain.extend(chunk.iter().zip(mask.iter()).map(|(byte, mask)| byte ^ mask));
        if chunk.len() == 8 {
            before.copy_from_slice(chunk);
        }
    }
    Some(plain)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn squeezed(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    /// AES-CBC with ISO 10126 filling, the other way from `Cipher::chained`.
    fn locked_cbc(key: &[u8], start: &[u8; 16], plain: &[u8]) -> Vec<u8> {
        use aes::cipher::{BlockCipherEncrypt, KeyInit};
        let cipher = aes::Aes256::new_from_slice(key).unwrap();
        let filling = 16 - plain.len() % 16;
        let mut data = plain.to_vec();
        data.extend(std::iter::repeat_n(0xAB, filling - 1));
        data.push(filling as u8);
        let mut before = *start;
        for block in data.as_chunks_mut::<16>().0 {
            for (byte, mask) in block.iter_mut().zip(before) {
                *byte ^= mask;
            }
            let mut one = aes::Block::from(*block);
            cipher.encrypt_block(&mut one);
            block.copy_from_slice(&one);
            before = *block;
        }
        data
    }

    fn manifest(entries: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><manifest:manifest xmlns:manifest="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0" xmlns:loext="urn:org:documentfoundation:names:experimental:office:xmlns:loext:1.0" manifest:version="1.3"><manifest:file-entry manifest:full-path="/" manifest:media-type="application/vnd.oasis.opendocument.text"/>{entries}</manifest:manifest>"#
        )
    }

    #[test]
    fn a_manifest_says_how_each_part_is_locked() {
        let xml = manifest(
            r#"<manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml" manifest:size="1234"><manifest:encryption-data manifest:checksum-type="urn:oasis:names:tc:opendocument:xmlns:manifest:1.0#sha256-1k" manifest:checksum="AAAA"><manifest:algorithm manifest:algorithm-name="http://www.w3.org/2001/04/xmlenc#aes256-cbc" manifest:initialisation-vector="AAECAwQFBgcICQoLDA0ODw=="/><manifest:start-key-generation manifest:start-key-generation-name="http://www.w3.org/2000/09/xmldsig#sha256" manifest:key-size="32"/><manifest:key-derivation manifest:key-derivation-name="PBKDF2" manifest:key-size="32" manifest:iteration-count="100000" manifest:salt="AQID"/></manifest:encryption-data></manifest:file-entry>
            <manifest:file-entry manifest:full-path="encrypted-package" manifest:media-type="" manifest:size="99"><manifest:encryption-data><manifest:algorithm manifest:algorithm-name="http://www.w3.org/2009/xmlenc11#aes256-gcm" manifest:initialisation-vector="AAECAwQFBgcICQoL"/><manifest:start-key-generation manifest:start-key-generation-name="http://www.w3.org/2000/09/xmldsig#sha256" manifest:key-size="32"/><manifest:key-derivation manifest:key-derivation-name="urn:org:documentfoundation:names:experimental:office:manifest:argon2id" manifest:key-size="32" manifest:salt="BAUG" loext:argon2-iterations="3" loext:argon2-memory="65536" loext:argon2-lanes="4"/></manifest:encryption-data></manifest:file-entry>
            <manifest:file-entry manifest:full-path="Thumbnails/thumbnail.png" manifest:media-type="image/png"/>"#,
        );
        let found = locks(&xml).unwrap();
        assert_eq!(found.len(), 2, "the thumbnail isn't locked");
        let content = &found["content.xml"];
        assert_eq!(content.algorithm, Algorithm::AesCbc);
        assert_eq!(content.derivation, Derivation::Pbkdf2 { rounds: 100_000 });
        assert_eq!((content.start.len(), content.salt.as_slice(), content.size, content.sha256), (16, &[1u8, 2, 3][..], Some(1234), true));
        let whole = &found[WHOLE];
        assert_eq!(whole.algorithm, Algorithm::AesGcm);
        assert_eq!(whole.derivation, Derivation::Argon2 { passes: 3, memory: 65_536, lanes: 4 });
        let strange = manifest(r#"<manifest:file-entry manifest:full-path="content.xml"><manifest:encryption-data><manifest:algorithm manifest:algorithm-name="urn:rot13"/></manifest:encryption-data></manifest:file-entry>"#);
        assert!(locks(&strange).is_err());
    }

    #[test]
    fn the_right_password_opens_a_part_and_a_wrong_one_doesnt() {
        let content = br#"<?xml version="1.0"?><office:document-content><office:body><office:text><text:p>Secret</text:p></office:text></office:body></office:document-content>"#;
        let start = [7u8; 16];
        let salt = [9u8; 16];
        let lock = Lock { algorithm: Algorithm::AesCbc, start: start.to_vec(), salt: salt.to_vec(), derivation: Derivation::Pbkdf2 { rounds: 1000 }, key_size: 32, sha256: true, size: Some(content.len()) };
        let mut key = [0u8; 32];
        pbkdf2::pbkdf2::<SimpleHmacReset<Sha1>>(&Sha256::digest(b"tulip"), &salt, 1000, &mut key).unwrap();
        let sealed = locked_cbc(&key, &start, &squeezed(content));

        let folder = std::env::temp_dir().join(format!("perli-sealed-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("locked.odt");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        zip.start_file("content.xml", zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)).unwrap();
        zip.write_all(&sealed).unwrap();
        zip.finish().unwrap();

        let mut zip = zip::ZipArchive::new(std::fs::File::open(&path).unwrap()).unwrap();
        let locks = HashMap::from([("content.xml".to_string(), lock.clone())]);
        assert!(Unlocked::new("tulips", locks.clone()).part(&mut zip, "content.xml", 1 << 20).is_none());
        let unlocked = Unlocked::new("tulip", locks);
        assert_eq!(unlocked.part(&mut zip, "content.xml", 1 << 20).unwrap().as_slice(), content);
        assert!(unlocked.part(&mut zip, "styles.xml", 1 << 20).is_none(), "only listed parts are locked");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn gcm_and_blowfish_open_too() {
        let plain = b"<office:document-content>Hello</office:document-content>";
        let nonce = [5u8; 12];
        let gcm = Lock { algorithm: Algorithm::AesGcm, start: nonce.to_vec(), salt: vec![6; 16], derivation: Derivation::Pbkdf2 { rounds: 10 }, key_size: 32, sha256: true, size: Some(plain.len()) };
        let key = key(&gcm, &Sha256::digest(b"daisy")).unwrap();
        let sealed = Aes256Gcm::new_from_slice(&key).unwrap().encrypt(&aes_gcm::Nonce::<aes_gcm::aead::consts::U12>::from(nonce), squeezed(plain).as_slice()).unwrap();
        assert_eq!(Unlocked::new("daisy", HashMap::new()).open(&gcm, &sealed, 1 << 20).unwrap(), plain);
        assert!(Unlocked::new("daisies", HashMap::new()).open(&gcm, &sealed, 1 << 20).is_none(), "another password fails the tag");

        // CFB undoes itself: locking is the same as opening with the bytes swapped.
        let start = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let cipher = <blowfish::Blowfish as blowfish::cipher::KeyInit>::new_from_slice(&[4u8; 16]).unwrap();
        let mut sealed = Vec::new();
        let mut before = start;
        for chunk in plain.chunks(8) {
            let mut mask: blowfish::cipher::Block<blowfish::Blowfish> = before.into();
            cipher.encrypt_block(&mut mask);
            let out: Vec<u8> = chunk.iter().zip(mask.iter()).map(|(byte, mask)| byte ^ mask).collect();
            if out.len() == 8 {
                before.copy_from_slice(&out);
            }
            sealed.extend(out);
        }
        assert_eq!(blowfish_cfb(&[4u8; 16], &start, &sealed).unwrap(), plain);
    }

    #[test]
    fn argon2_and_pbkdf2_keys_are_bounded() {
        let mut lock = Lock { algorithm: Algorithm::AesGcm, start: Vec::new(), salt: vec![0; 16], derivation: Derivation::Argon2 { passes: 1, memory: 64, lanes: 1 }, key_size: 32, sha256: true, size: None };
        assert_eq!(key(&lock, b"start").unwrap().len(), 32);
        lock.derivation = Derivation::Argon2 { passes: 3, memory: MOST_MEMORY + 1, lanes: 4 };
        assert!(key(&lock, b"start").is_none(), "a file can't ask for more than 1 GiB");
        lock.derivation = Derivation::Pbkdf2 { rounds: MOST_ROUNDS + 1 };
        assert!(key(&lock, b"start").is_none());
    }
}
