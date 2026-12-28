use crate::PairError;
use at_proto::DevicePlatform;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustedDevice {
    pub device_id: String,
    pub device_name: String,
    pub platform: DevicePlatform,
    pub public_key_hex: String,
    pub paired_at_ms: u64,
    pub last_seen_at_ms: u64,
    pub revoked: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceRegistry {
    #[serde(deserialize_with = "deserialize_devices")]
    devices: HashMap<String, TrustedDevice>,
}

fn deserialize_devices<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<HashMap<String, TrustedDevice>, D::Error> {
    let devices = HashMap::<String, TrustedDevice>::deserialize(deserializer)?;
    for (id, device) in &devices {
        if *id != device.device_id
            || hex::decode_to_slice(&device.public_key_hex, &mut [0; 32]).is_err()
        {
            return Err(serde::de::Error::custom(
                "invalid trusted device identity or key",
            ));
        }
    }
    Ok(devices)
}

fn hex_matches_key(hex_str: &str, key: &[u8; 32]) -> bool {
    let mut decoded = [0u8; 32];
    if hex::decode_to_slice(hex_str, &mut decoded).is_err() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in decoded.iter().zip(key.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

impl DeviceRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_device(
        &mut self,
        device_id: impl Into<String>,
        device_name: impl Into<String>,
        platform: DevicePlatform,
        public_key: &[u8; 32],
        now_ms: u64,
    ) -> TrustedDevice {
        let device_id = device_id.into();
        let record = TrustedDevice {
            device_id: device_id.clone(),
            device_name: device_name.into(),
            platform,
            public_key_hex: hex::encode(public_key),
            paired_at_ms: now_ms,
            last_seen_at_ms: now_ms,
            revoked: false,
        };
        self.devices.insert(device_id, record.clone());
        record
    }

    pub fn verify_key(
        &mut self,
        device_id: &str,
        public_key: &[u8; 32],
        now_ms: u64,
    ) -> Result<(), PairError> {
        let Some(rec) = self.devices.get_mut(device_id) else {
            return Err(PairError::UntrustedDevice(device_id.to_string()));
        };
        if rec.revoked || !hex_matches_key(&rec.public_key_hex, public_key) {
            return Err(PairError::UntrustedDevice(device_id.to_string()));
        }
        rec.last_seen_at_ms = rec.last_seen_at_ms.max(now_ms);
        Ok(())
    }

    pub fn verify_by_public_key(&self, public_key: &[u8; 32]) -> Option<&TrustedDevice> {
        self.devices
            .values()
            .find(|d| !d.revoked && hex_matches_key(&d.public_key_hex, public_key))
    }

    pub fn revoke_device(&mut self, device_id: &str) -> bool {
        if let Some(rec) = self.devices.get_mut(device_id) {
            rec.revoked = true;
            true
        } else {
            false
        }
    }

    pub fn list_active(&self) -> Vec<&TrustedDevice> {
        self.devices.values().filter(|d| !d.revoked).collect()
    }

    pub fn to_json(&self) -> Result<String, PairError> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    pub fn from_json(json: &str) -> Result<Self, PairError> {
        Ok(serde_json::from_str(json)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_persisted_uppercase_hex_keys_and_rejects_mismatched_or_revoked() {
        let key = [0xABu8; 32];
        let other = [0xCDu8; 32];
        let mut reg = DeviceRegistry::new();
        reg.register_device("dev-1", "Phone", DevicePlatform::Android, &key, 100);
        let upper_json = reg
            .to_json()
            .unwrap()
            .replace(&hex::encode(key), &hex::encode_upper(key));
        let mut loaded = DeviceRegistry::from_json(&upper_json).unwrap();

        assert!(loaded.verify_key("dev-1", &key, 200).is_ok());
        assert!(loaded.verify_by_public_key(&key).is_some());
        assert!(loaded.verify_key("dev-1", &other, 300).is_err());
        assert!(loaded.verify_by_public_key(&other).is_none());

        assert!(loaded.revoke_device("dev-1"));
        assert!(loaded.verify_key("dev-1", &key, 400).is_err());
        assert!(loaded.verify_by_public_key(&key).is_none());
    }
}
