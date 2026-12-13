use at_proto::ConnectTrack;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpId {
    pub lamport: u64,
    pub peer_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum QueueOp {
    Insert {
        #[serde(rename = "opId")]
        op_id: OpId,
        #[serde(rename = "itemId")]
        item_id: String,
        #[serde(rename = "afterItemId")]
        after_item_id: Option<String>,
        track: ConnectTrack,
    },
    Move {
        #[serde(rename = "opId")]
        op_id: OpId,
        #[serde(rename = "itemId")]
        item_id: String,
        #[serde(rename = "afterItemId")]
        after_item_id: Option<String>,
    },
    Remove {
        #[serde(rename = "opId")]
        op_id: OpId,
        #[serde(rename = "itemId")]
        item_id: String,
    },
}

impl QueueOp {
    pub fn op_id(&self) -> &OpId {
        match self {
            QueueOp::Insert { op_id, .. }
            | QueueOp::Move { op_id, .. }
            | QueueOp::Remove { op_id, .. } => op_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueItem {
    pub item_id: String,
    pub track: ConnectTrack,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueCrdt {
    peer_id: String,
    lamport: u64,
    #[serde(with = "snapshot_ops")]
    ops: BTreeMap<OpId, QueueOp>,
}

// JSON object keys cannot represent OpId. Each operation already carries its ID.
mod snapshot_ops {
    use super::{BTreeMap, OpId, QueueOp};
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(
        ops: &BTreeMap<OpId, QueueOp>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(ops.values())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<BTreeMap<OpId, QueueOp>, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Snapshot {
            List(Vec<QueueOp>),
            Legacy(BTreeMap<OpId, QueueOp>),
        }
        match Snapshot::deserialize(deserializer)? {
            Snapshot::List(ops) => Ok(ops.into_iter().map(|op| (op.op_id().clone(), op)).collect()),
            Snapshot::Legacy(map) => Ok(map),
        }
    }
}

impl QueueCrdt {
    pub fn new(peer_id: impl Into<String>) -> Self {
        Self {
            peer_id: peer_id.into(),
            lamport: 0,
            ops: BTreeMap::new(),
        }
    }

    pub fn peer_id(&self) -> &str {
        &self.peer_id
    }

    pub fn lamport(&self) -> u64 {
        self.lamport
    }

    pub fn op_count(&self) -> usize {
        self.ops.len()
    }

    pub fn all_ops(&self) -> Vec<QueueOp> {
        self.ops.values().cloned().collect()
    }

    fn next_op_id(&mut self) -> OpId {
        self.lamport += 1;
        OpId {
            lamport: self.lamport,
            peer_id: self.peer_id.clone(),
        }
    }

    pub fn local_insert(
        &mut self,
        item_id: impl Into<String>,
        after_item_id: Option<String>,
        track: ConnectTrack,
    ) -> QueueOp {
        let op = QueueOp::Insert {
            op_id: self.next_op_id(),
            item_id: item_id.into(),
            after_item_id,
            track,
        };
        self.apply(op.clone());
        op
    }

    pub fn local_move(
        &mut self,
        item_id: impl Into<String>,
        after_item_id: Option<String>,
    ) -> QueueOp {
        let op = QueueOp::Move {
            op_id: self.next_op_id(),
            item_id: item_id.into(),
            after_item_id,
        };
        self.apply(op.clone());
        op
    }

    pub fn local_remove(&mut self, item_id: impl Into<String>) -> QueueOp {
        let op = QueueOp::Remove {
            op_id: self.next_op_id(),
            item_id: item_id.into(),
        };
        self.apply(op.clone());
        op
    }

    /// Idempotently applies an operation. Returns `true` if the operation was accepted and new.
    pub fn apply(&mut self, op: QueueOp) -> bool {
        let op_id = op.op_id().clone();
        if op_id.lamport > self.lamport {
            // Reserve the upper half of the counter for local ticks so a peer
            // cannot exhaust the clock by sending a value at or near u64::MAX.
            if op_id.lamport > u64::MAX / 2 {
                return false;
            }
            self.lamport = op_id.lamport;
        }
        if self.ops.contains_key(&op_id) {
            return false;
        }
        self.ops.insert(op_id, op);
        true
    }

    pub fn merge(&mut self, ops: &[QueueOp]) -> usize {
        let mut added = 0;
        for op in ops {
            if self.apply(op.clone()) {
                added += 1;
            }
        }
        added
    }

    /// Materializes the current queue deterministically in total `OpId` order.
    pub fn materialize(&self) -> Vec<QueueItem> {
        let mut order: Vec<String> = Vec::new();
        let mut tracks: HashMap<String, ConnectTrack> = HashMap::new();
        let mut removed: HashSet<String> = HashSet::new();

        for op in self.ops.values() {
            match op {
                QueueOp::Insert {
                    item_id,
                    after_item_id,
                    track,
                    ..
                } => {
                    tracks.insert(item_id.clone(), track.clone());
                    removed.remove(item_id);
                    order.retain(|id| id != item_id);
                    insert_after(&mut order, item_id.clone(), after_item_id.as_deref());
                }
                QueueOp::Move {
                    item_id,
                    after_item_id,
                    ..
                } => {
                    if after_item_id.as_ref() == Some(item_id) {
                        continue;
                    }
                    if tracks.contains_key(item_id) && !removed.contains(item_id) {
                        order.retain(|id| id != item_id);
                        insert_after(&mut order, item_id.clone(), after_item_id.as_deref());
                    }
                }
                QueueOp::Remove { item_id, .. } => {
                    removed.insert(item_id.clone());
                    order.retain(|id| id != item_id);
                }
            }
        }

        order
            .into_iter()
            .filter_map(|id| {
                tracks
                    .remove(&id)
                    .map(|track| QueueItem { item_id: id, track })
            })
            .collect()
    }
}

fn insert_after(order: &mut Vec<String>, item_id: String, after_item_id: Option<&str>) {
    match after_item_id {
        None => order.insert(0, item_id),
        Some(anchor) => {
            if let Some(pos) = order.iter().position(|id| id == anchor) {
                order.insert(pos + 1, item_id);
            } else {
                order.push(item_id);
            }
        }
    }
}
