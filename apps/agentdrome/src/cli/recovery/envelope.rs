//! Fixed-size key, random archive salt and a new bound ring key per archive.
//! Every record has an authenticated purpose and a sequential nonce. The
//! archive reader separately requires a sealed end record followed by EOF.
use anyhow::{Result, anyhow, ensure};
use ring::{
    aead::{self, Aad, BoundKey, Nonce, NonceSequence, OpeningKey, SealingKey},
    error::Unspecified,
    hkdf,
    rand::{SecureRandom, SystemRandom},
};
use std::io::{Read, Write};
use zeroize::Zeroizing;

const MAGIC: &[u8] = b"ADNODE\x01\x00";
const TAG: usize = 16;
pub(super) const CHUNK: usize = 1024 * 1024;
pub(super) type Secret = Zeroizing<[u8; 32]>;
pub(super) const INVALID: &str = "无法认证备份，请核对密钥、格式和文件完整性";

fn random(bytes: &mut [u8]) -> Result<()> {
    SystemRandom::new()
        .fill(bytes)
        .map_err(|_| anyhow!("无法取得系统随机数"))
}

pub(super) fn generate() -> Result<Secret> {
    let mut secret = Secret::default();
    random(secret.as_mut())?;
    Ok(secret)
}

fn derive(secret: &Secret, salt: &[u8; 32]) -> Result<aead::UnboundKey> {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(secret.as_ref());
    let okm = prk
        .expand(&[MAGIC], &aead::AES_256_GCM)
        .map_err(|_| anyhow!(INVALID))?;
    Ok(okm.into())
}

#[derive(Default)]
struct Sequence(u32);

impl NonceSequence for Sequence {
    fn advance(&mut self) -> Result<Nonce, Unspecified> {
        self.0 = self.0.checked_add(1).ok_or(Unspecified)?;
        let mut value = [0; aead::NONCE_LEN];
        value[8..].copy_from_slice(&self.0.to_be_bytes());
        Ok(Nonce::assume_unique_for_key(value))
    }
}

pub(super) struct Writer<'a> {
    key: SealingKey<Sequence>,
    output: &'a mut dyn Write,
}

impl<'a> Writer<'a> {
    pub fn new(output: &'a mut dyn Write, secret: &Secret) -> Result<Self> {
        let mut salt = [0; 32];
        random(&mut salt)?;
        output.write_all(MAGIC)?;
        output.write_all(&salt)?;
        let key = SealingKey::new(derive(secret, &salt)?, Sequence::default());
        Ok(Self { key, output })
    }
    pub fn record(&mut self, purpose: u8, buf: &mut [u8]) -> Result<()> {
        ensure!((1..=CHUNK).contains(&buf.len()), "备份记录超出限制");
        let tag = self
            .key
            .seal_in_place_separate_tag(Aad::from([purpose]), buf)
            .map_err(|_| anyhow!("无法加密备份记录"))?;
        self.output.write_all(&(buf.len() as u32).to_be_bytes())?;
        self.output.write_all(buf)?;
        self.output.write_all(tag.as_ref())?;
        Ok(())
    }
}

pub(super) struct Reader<'a> {
    key: OpeningKey<Sequence>,
    input: &'a mut dyn Read,
    buf: Zeroizing<Vec<u8>>,
}

impl<'a> Reader<'a> {
    pub fn new(input: &'a mut dyn Read, secret: &Secret) -> Result<Self> {
        let mut magic = [0; MAGIC.len()];
        input.read_exact(&mut magic)?;
        ensure!(magic == MAGIC, INVALID);
        let mut salt = [0; 32];
        input.read_exact(&mut salt)?;
        let key = OpeningKey::new(derive(secret, &salt)?, Sequence::default());
        Ok(Self {
            key,
            input,
            buf: Zeroizing::new(vec![0; CHUNK + TAG]),
        })
    }
    pub fn record(&mut self, purpose: u8) -> Result<&[u8]> {
        let mut len = [0; 4];
        self.input.read_exact(&mut len)?;
        let size = u32::from_be_bytes(len) as usize;
        ensure!((1..=CHUNK).contains(&size), INVALID);
        let buf = &mut self.buf[..size + TAG];
        self.input.read_exact(buf)?;
        let plain = self
            .key
            .open_in_place(Aad::from([purpose]), buf)
            .map_err(|_| anyhow!(INVALID))?;
        Ok(plain)
    }
    pub fn finish(self) -> Result<()> {
        ensure!(self.input.read(&mut [0])? == 0, INVALID);
        Ok(())
    }
}
