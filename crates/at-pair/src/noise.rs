use crate::PairError;
use sha2::{Digest, Sha256};
use snow::{Builder, HandshakeState, TransportState};

const MAX_MESSAGE: usize = u16::MAX as usize;
const TAG_LEN: usize = 16;
const NOISE_PATTERN: &str = "Noise_XX_25519_ChaChaPoly_BLAKE2s";

#[derive(Clone, PartialEq, Eq)]
pub struct NoiseKeypair {
    pub private_key: [u8; 32],
    pub public_key: [u8; 32],
}

impl std::fmt::Debug for NoiseKeypair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NoiseKeypair")
            .field("public_key", &self.public_key)
            .finish_non_exhaustive()
    }
}

impl NoiseKeypair {
    pub fn generate() -> Result<Self, PairError> {
        let builder = Builder::new(NOISE_PATTERN.parse()?);
        let kp = builder.generate_keypair()?;
        let mut private_key = [0u8; 32];
        let mut public_key = [0u8; 32];
        if kp.private.len() != 32 || kp.public.len() != 32 {
            return Err(PairError::InvalidLength);
        }
        private_key.copy_from_slice(&kp.private);
        public_key.copy_from_slice(&kp.public);
        Ok(Self {
            private_key,
            public_key,
        })
    }

    pub fn fingerprint(&self) -> String {
        public_key_fingerprint(&self.public_key)
    }
}

pub fn public_key_fingerprint(public_key: &[u8]) -> String {
    let hash = Sha256::digest(public_key);
    hex::encode(&hash[..8])
}

pub struct NoiseSession {
    state: HandshakeState,
}

impl NoiseSession {
    pub fn new_initiator(local_keypair: &NoiseKeypair) -> Result<Self, PairError> {
        let builder = Builder::new(NOISE_PATTERN.parse()?);
        let state = builder
            .local_private_key(&local_keypair.private_key)
            .build_initiator()?;
        Ok(Self { state })
    }

    pub fn new_responder(local_keypair: &NoiseKeypair) -> Result<Self, PairError> {
        let builder = Builder::new(NOISE_PATTERN.parse()?);
        let state = builder
            .local_private_key(&local_keypair.private_key)
            .build_responder()?;
        Ok(Self { state })
    }

    pub fn write_message(&mut self, payload: &[u8]) -> Result<Vec<u8>, PairError> {
        if payload.len() > MAX_MESSAGE {
            return Err(PairError::InvalidLength);
        }
        let mut buf = vec![0u8; payload.len() + 256];
        let len = self.state.write_message(payload, &mut buf)?;
        buf.truncate(len);
        Ok(buf)
    }

    pub fn read_message(&mut self, message: &[u8]) -> Result<Vec<u8>, PairError> {
        if message.len() > MAX_MESSAGE {
            return Err(PairError::InvalidLength);
        }
        let mut buf = vec![0u8; message.len() + 256];
        let len = self.state.read_message(message, &mut buf)?;
        buf.truncate(len);
        Ok(buf)
    }

    pub fn is_handshake_finished(&self) -> bool {
        self.state.is_handshake_finished()
    }

    pub fn into_transport(self) -> Result<NoiseTransport, PairError> {
        let transport = self.state.into_transport_mode()?;
        Ok(NoiseTransport { state: transport })
    }
}

pub struct NoiseTransport {
    state: TransportState,
}

impl NoiseTransport {
    pub fn remote_static_key(&self) -> Option<[u8; 32]> {
        let rs = self.state.get_remote_static()?;
        if rs.len() == 32 {
            let mut out = [0u8; 32];
            out.copy_from_slice(rs);
            Some(out)
        } else {
            None
        }
    }

    pub fn encrypt(&mut self, plaintext: &[u8]) -> Result<Vec<u8>, PairError> {
        if plaintext.len() > MAX_MESSAGE - TAG_LEN {
            return Err(PairError::InvalidLength);
        }
        let mut buf = vec![0u8; plaintext.len() + 64];
        let len = self.state.write_message(plaintext, &mut buf)?;
        buf.truncate(len);
        Ok(buf)
    }

    pub fn decrypt(&mut self, ciphertext: &[u8]) -> Result<Vec<u8>, PairError> {
        if ciphertext.len() > MAX_MESSAGE || ciphertext.len() < TAG_LEN {
            return Err(PairError::InvalidLength);
        }
        let mut buf = vec![0u8; ciphertext.len() + 64];
        let len = self.state.read_message(ciphertext, &mut buf)?;
        buf.truncate(len);
        Ok(buf)
    }
}
