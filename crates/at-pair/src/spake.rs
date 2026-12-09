use crate::PairError;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use spake2::{Ed25519Group, Identity, Password, Spake2};

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spake2Role {
    Initiator,
    Responder,
}

pub struct Spake2Session {
    state: Spake2<Ed25519Group>,
    outbound_msg: Vec<u8>,
}

impl Spake2Session {
    pub fn start(
        role: Spake2Role,
        pin: &str,
        initiator_id: &str,
        responder_id: &str,
    ) -> Self {
        let password = Password::new(pin.as_bytes());
        let id_a = Identity::new(initiator_id.as_bytes());
        let id_b = Identity::new(responder_id.as_bytes());
        let (state, outbound_msg) = match role {
            Spake2Role::Initiator => Spake2::<Ed25519Group>::start_a(&password, &id_a, &id_b),
            Spake2Role::Responder => Spake2::<Ed25519Group>::start_b(&password, &id_a, &id_b),
        };
        Self {
            state,
            outbound_msg,
        }
    }

    pub fn outbound_message(&self) -> &[u8] {
        &self.outbound_msg
    }

    pub fn finish(self, peer_msg: &[u8]) -> Result<[u8; 32], PairError> {
        let raw_key = self
            .state
            .finish(peer_msg)
            .map_err(|e| PairError::Spake2(format!("{e:?}")))?;
        let digest = Sha256::digest(&raw_key);
        let mut out = [0u8; 32];
        out.copy_from_slice(&digest);
        Ok(out)
    }
}

pub fn confirm_mac(shared_key: &[u8; 32], role_label: &str, context: &[u8]) -> [u8; 32] {
    let mut mac = <HmacSha256 as Mac>::new_from_slice(shared_key).expect("HMAC accepts 32-byte key");
    mac.update(b"at-pair-confirm-v1:");
    mac.update(role_label.as_bytes());
    mac.update(b":");
    mac.update(context);
    let result = mac.finalize().into_bytes();
    let mut out = [0u8; 32];
    out.copy_from_slice(&result);
    out
}

pub fn verify_confirm_mac(
    shared_key: &[u8; 32],
    role_label: &str,
    context: &[u8],
    candidate: &[u8],
) -> Result<(), PairError> {
    if candidate.len() != 32 {
        return Err(PairError::ConfirmationFailed);
    }
    let expected = confirm_mac(shared_key, role_label, context);
    // Constant-time comparison
    let mut diff = 0u8;
    for (a, b) in expected.iter().zip(candidate.iter()) {
        diff |= a ^ b;
    }
    if diff == 0 {
        Ok(())
    } else {
        Err(PairError::ConfirmationFailed)
    }
}
